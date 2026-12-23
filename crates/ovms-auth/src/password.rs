// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Argon2id (m = 19 MiB, t = 2, p = 1) and Drupal 7 `$S$` verify.
//!
//! `$S$` matches the prototype `password.rs` `phpass512_matches_the_perl_vector`
//! and Perl `AuthDrupal.pm`. A legacy hash is accepted only when it is already
//! stored; a successful check is rehashed to Argon2id.

use std::sync::
  {
  Arc,
  atomic::
    {
    AtomicU64,
    AtomicUsize,
    Ordering,
    },
  };
use std::time::Duration;

use arc_swap::ArcSwap;
use argon2::
  {
  Algorithm,
  Argon2,
  Block,
  Params,
  PasswordHash,
  PasswordHasher,
  PasswordVerifier,
  Version,
  };
use argon2::password_hash::
  {
  Output,
  Salt,
  SaltString,
  };
use parking_lot::Mutex;
use sha2::
  {
  Digest,
  Sha512,
  };
use tokio::sync::Semaphore;

use crate::error::AuthError;

pub const MEMORY_KIB: u32 = 19 * 1024;
pub const TIME_COST: u32 = 2;
pub const PARALLELISM: u32 = 1;

/// One arena buffer: `m` = 19 MiB of Argon2id working memory (SPEC §9.2).
/// The process retains at most one of these per hashing permit, so tests
/// that measure RSS growth can allow for the pool on top of their scenario.
pub const ARENA_BLOCK_KIB: usize = MEMORY_KIB as usize;

const ITOA64: &[u8] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

#[derive(Debug, Clone, Default)]
pub struct HashLimits
  {
  pub permits: usize,
  pub waiters: usize,
  pub wait: Duration,
  }

#[derive(Debug, Clone)]
pub enum Verdict
  {
  No,
  Yes,
  Rehash(String),
  }

/// The Argon2id working memory, one buffer of `m` blocks per hashing permit
/// (SPEC §9.2). Buffers are allocated on first use and kept, so the 19 MiB
/// per permit is a fixed part of RSS instead of an allocate-and-free dance
/// the allocator holds on to (review 1, R1-3).
///
/// The idle buffers of all arenas together are bounded by the largest
/// permit count any hasher has seen: a process runs one auth service, so
/// that is one buffer per permit. A hasher whose pool would push the
/// process past that bound (a second auth service, as in the test suites)
/// allocates its verify memory per hash and frees it, like before.
struct Arena
  {
  permits: usize,
  blocks: usize,
  free: Mutex<Vec<Box<[Block]>>>,
  /// How many of this arena's buffers sit idle in `free` right now.
  retained: AtomicUsize,
  #[cfg(test)]
  last_leased: AtomicU64,
  }

/// Idle arena buffers retained across the process.
static ARENA_LIVE: AtomicUsize = AtomicUsize::new(0);
/// The bound: the largest permit count any hasher declared.
static ARENA_MAX: AtomicUsize = AtomicUsize::new(0);

/// Record that the hasher was built with `permits` permits: the process-wide
/// bound of retained arena buffers (review 1, R1-3).
fn arena_note_permits(permits: usize)
  {
  ARENA_MAX.fetch_max(permits, Ordering::Relaxed);
  }

impl Drop for Arena
  {
  /// Take the arena's still-retained buffers off the process-wide count.
  fn drop(&mut self)
    {
    ARENA_LIVE.fetch_sub(self.retained.load(Ordering::Relaxed), Ordering::Relaxed);
    }
  }

impl Arena
  {
  /// An arena of `permits` buffers, all to be allocated on first use.
  fn new(permits: usize) -> Self
    {
    arena_note_permits(permits);
    Self
      {
      permits,
      blocks: argon_params().block_count(),
      free: Mutex::new(Vec::new()),
      retained: AtomicUsize::new(0),
      #[cfg(test)]
      last_leased: AtomicU64::new(0),
      }
    }

  /// Take one buffer. A permit is already held, so this never blocks: an
  /// empty free list means the buffer is still to be allocated.
  fn lease(self: &Arc<Self>) -> Lease
    {
    let buffer = match self.free.lock().pop()
      {
      Some(buffer) =>
        {
        self.retained.fetch_sub(1, Ordering::Relaxed);
        ARENA_LIVE.fetch_sub(1, Ordering::Relaxed);
        buffer
        }
      None =>
        {
        let mut blocks = Vec::with_capacity(self.blocks);
        blocks.resize_with(self.blocks, Block::default);
        blocks.into_boxed_slice()
        }
      };
    #[cfg(test)]
    self.last_leased.store(buffer.as_ptr() as *const u8 as usize as u64, Ordering::Relaxed);
    Lease
      {
      arena: self.clone(),
      buffer: Some(buffer),
      }
    }

  /// Hand a buffer back, retaining it for the next lease while the arena
  /// and the process-wide bound have room; otherwise drop it.
  fn release(&self, buffer: Box<[Block]>)
    {
    let mut free = self.free.lock();
    if free.len() < self.permits && ARENA_LIVE.load(Ordering::Relaxed) < ARENA_MAX.load(Ordering::Relaxed)
      {
      free.push(buffer);
      self.retained.fetch_add(1, Ordering::Relaxed);
      ARENA_LIVE.fetch_add(1, Ordering::Relaxed);
      }
    }
  }

/// A leased arena buffer. Returning it puts it back into the same arena, so
/// a wrong password never loses the memory.
struct Lease
  {
  arena: Arc<Arena>,
  buffer: Option<Box<[Block]>>,
  }

impl Lease
  {
  /// The Argon2id working memory of the lease.
  fn blocks(&mut self) -> &mut [Block]
    {
    self.buffer.as_mut().expect("a leased buffer").as_mut()
    }
  }

impl Drop for Lease
  {
  /// Return the buffer to its arena.
  fn drop(&mut self)
    {
    if let Some(buffer) = self.buffer.take()
      {
      self.arena.release(buffer);
      }
    }
  }

#[derive(Clone)]
pub struct Hasher
  {
  inner: Arc<Gate>,
  }

struct Gate
  {
  permits: ArcSwap<Semaphore>,
  permit_count: AtomicUsize,
  waiting: AtomicUsize,
  limits: ArcSwap<HashLimits>,
  hashes: AtomicU64,
  arena: ArcSwap<Arena>,
  }

/// SPEC §9.2, §30 D27: `0` means the number of cores minus 1, at least 1, so
/// one core stays free for the rest of the server. Any other value is used
/// as given, at least 1.
fn resolved_permits(permits: usize) -> usize
  {
  if permits == 0
    {
    std::thread::available_parallelism().map(|cores| cores.get()).unwrap_or(1).saturating_sub(1).max(1)
    }
  else
    {
    permits
    }
  }

impl Hasher
  {
  /// A hasher with the given limits; the arena starts empty.
  pub fn new(limits: HashLimits) -> Self
    {
    let permits = resolved_permits(limits.permits);
    Self
      {
      inner: Arc::new(Gate
        {
        permits: ArcSwap::from_pointee(Semaphore::new(permits)),
        permit_count: AtomicUsize::new(permits),
        waiting: AtomicUsize::new(0),
        limits: ArcSwap::from_pointee(limits),
        hashes: AtomicU64::new(0),
        arena: ArcSwap::from_pointee(Arena::new(permits)),
        }),
      }
    }

  /// Apply new limits on reload. A permit-count change swaps the semaphore
  /// and the arena; buffers still leased on the old arena finish there.
  pub fn set_limits(&self, limits: HashLimits)
    {
    let permits = resolved_permits(limits.permits);
    if self.inner.permit_count.swap(permits, Ordering::Relaxed) != permits
      {
      self.inner.permits.store(Arc::new(Semaphore::new(permits)));
      // One buffer per permit. Buffers still leased on the old arena come
      // back to it and are freed when the last lease ends.
      self.inner.arena.store(Arc::new(Arena::new(permits)));
      }
    self.inner.limits.store(Arc::new(limits));
    }

  /// Hash and verify calls made so far; tests read it.
  pub fn hashes(&self) -> u64
    {
    self.inner.hashes.load(Ordering::Relaxed)
    }

  /// Test hooks for the arena (review 1, R1-3): the pointer of the buffer
  /// the last lease took, and how many buffers sit free right now.
  #[cfg(test)]
  pub(crate) fn arena_last_buffer(&self) -> u64
    {
    self.inner.arena.load().last_leased.load(Ordering::Relaxed)
    }

  /// How many buffers sit free in the arena right now; test hook.
  #[cfg(test)]
  pub(crate) fn arena_buffers(&self) -> usize
    {
    self.inner.arena.load().free.lock().len()
    }

  /// The arena's permit count; test hook.
  #[cfg(test)]
  pub(crate) fn arena_permits(&self) -> usize
    {
    self.inner.arena.load().permits
    }

  /// Hash a password to a fresh Argon2id PHC string (SPEC §9.2), through
  /// the arena memory.
  pub fn hash(&self, password: &str) -> Result<String, AuthError>
    {
    self.inner.hashes.fetch_add(1, Ordering::Relaxed);
    self.hash_arena(password)
    }

  /// Verify a password against a stored hash: `$S$` (Drupal, rehashing to
  /// Argon2id on success), Argon2id, or anything else (no match).
  pub fn verify(&self, password: &str, stored: &str) -> Result<Verdict, AuthError>
    {
    self.inner.hashes.fetch_add(1, Ordering::Relaxed);
    if stored.starts_with("$S$")
      {
      if verify_phpass512(password, stored)
        {
        return Ok(Verdict::Rehash(self.hash_arena(password)?));
        }
      return Ok(Verdict::No);
      }
    if stored.starts_with("$argon2")
      {
      return Ok(if self.verify_argon2id_arena(password, stored)? { Verdict::Yes } else { Verdict::No });
      }
    Ok(Verdict::No)
    }

  /// One hash with the arena memory. Same PHC string the plain path builds.
  fn hash_arena(&self, password: &str) -> Result<String, AuthError>
    {
    let argon = argon()?;
    let mut salt = [0u8; argon2::RECOMMENDED_SALT_LEN];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut salt);
    let params = argon_params();
    let output_len = params.output_len().unwrap_or(Params::DEFAULT_OUTPUT_LEN);
    let mut out = vec![0u8; output_len];
    let mut lease = Arena::lease(&self.inner.arena.load_full());
    argon.hash_password_into_with_memory(password.as_bytes(), &salt, &mut out, lease.blocks()).map_err(|err| AuthError::Invalid(err.to_string()))?;
    let salt_string = SaltString::encode_b64(&salt).map_err(|err| AuthError::Invalid(err.to_string()))?;
    let hash = PasswordHash
      {
      algorithm: Algorithm::Argon2id.ident(),
      version: Some(argon2::password_hash::Decimal::from(Version::V0x13)),
      params: argon2::password_hash::ParamsString::try_from(&params).map_err(|err| AuthError::Invalid(err.to_string()))?,
      salt: Some(Salt::from(&salt_string)),
      hash: Some(Output::new(&out).map_err(|err| AuthError::Invalid(err.to_string()))?),
      };
    Ok(hash.to_string())
    }

  /// One verify with the arena memory. A hash stored with the fixed server
  /// parameters (SPEC §9.2) uses the arena buffer and a constant-time
  /// compare; anything else (an imported hash with other parameters, SPEC
  /// §9.1) falls back to the plain path and its own allocation.
  fn verify_argon2id_arena(&self, password: &str, stored: &str) -> Result<bool, AuthError>
    {
    let parsed = PasswordHash::new(stored).map_err(|err| AuthError::Invalid(err.to_string()))?;
    let params = Params::try_from(&parsed).map_err(|err| AuthError::Invalid(err.to_string()))?;
    // The parsed parameters carry the stored output length; the server
    // hashes are the default 32 bytes, so that one is not a difference.
    let same = params.m_cost() == MEMORY_KIB
      && params.t_cost() == TIME_COST
      && params.p_cost() == PARALLELISM
      && params.keyid().is_empty()
      && params.data().is_empty()
      && params.output_len().map(|len| len == Params::DEFAULT_OUTPUT_LEN).unwrap_or(true);
    if !same || parsed.algorithm != Algorithm::Argon2id.ident() || parsed.version != Some(argon2::password_hash::Decimal::from(Version::V0x13))
      {
      return verify_argon2id(password, stored);
      }
    let Some(expected) = parsed.hash.as_ref()
    else
      {
      return Ok(false);
      };
    let Some(salt) = parsed.salt.as_ref()
    else
      {
      return Ok(false);
      };
    let mut salt_bytes = [0u8; 64];
    let salt_bytes = salt.decode_b64(&mut salt_bytes).map_err(|err| AuthError::Invalid(err.to_string()))?;
    let mut out = vec![0u8; expected.as_bytes().len()];
    let argon = argon()?;
    let mut lease = Arena::lease(&self.inner.arena.load_full());
    argon.hash_password_into_with_memory(password.as_bytes(), salt_bytes, &mut out, lease.blocks()).map_err(|err| AuthError::Invalid(err.to_string()))?;
    Ok(crate::secret::ct_eq(&out, expected.as_bytes()))
    }

  /// Every hash and verify goes through this queue. A full queue or a wait
  /// timeout is [`AuthError::Unavailable`].
  pub async fn run<T, F>(&self, job: F) -> Result<T, AuthError>
  where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
    {
    let _permit = self.acquire().await?;
    match tokio::task::spawn_blocking(job).await
      {
      Ok(value) => Ok(value),
      Err(_) => Err(AuthError::Unavailable),
      }
    }

  /// Take one of the hashing permits, or `Unavailable` when the waiter
  /// queue is full or the wait times out (SPEC §9.2).
  async fn acquire(&self) -> Result<tokio::sync::OwnedSemaphorePermit, AuthError>
    {
    let limits = self.inner.limits.load();
    let semaphore = self.inner.permits.load_full();
    if let Ok(permit) = semaphore.clone().try_acquire_owned()
      {
      return Ok(permit);
      }
    let prev = self.inner.waiting.fetch_add(1, Ordering::Relaxed);
    if prev >= limits.waiters
      {
      self.inner.waiting.fetch_sub(1, Ordering::Relaxed);
      return Err(AuthError::Unavailable);
      }
    let waited = tokio::time::timeout(limits.wait, semaphore.acquire_owned()).await;
    self.inner.waiting.fetch_sub(1, Ordering::Relaxed);
    match waited
      {
      Ok(Ok(permit)) => Ok(permit),
      _ => Err(AuthError::Unavailable),
      }
    }
  }

/// Review S12: the `ovk_` prefix belongs to API keys. A password starting
/// with it could never sign in on the web or v2 interfaces (they read any
/// `ovk_` secret as an API key), so the policy refuses it at every entry
/// point — register, reset-confirm, and `me.password.set` — rather than
/// letting a user set a password they could never type back.
pub fn password_ok(password: &str, username: &str) -> bool
  {
  password.chars().count() >= 10 && !password.eq_ignore_ascii_case(username) && !password.starts_with("ovk_")
  }

/// The fixed server Argon2id parameters (SPEC §9.2): m = 19 MiB, t = 2,
/// p = 1, default output length.
fn argon_params() -> Params
  {
  Params::new(MEMORY_KIB, TIME_COST, PARALLELISM, None).expect("the fixed server parameters")
  }

/// An Argon2id instance with the fixed server parameters.
fn argon() -> Result<Argon2<'static>, AuthError>
  {
  Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, argon_params()))
  }

/// Hash to Argon2id with a fresh random salt and this thread's own memory
/// (the plain path; the arena path is `hash_arena`).
fn hash_argon2id(password: &str) -> Result<String, AuthError>
  {
  let salt = argon2::password_hash::SaltString::generate(&mut argon2::password_hash::rand_core::OsRng);
  let argon = argon()?;
  let hash = argon.hash_password(password.as_bytes(), &salt).map_err(|err| AuthError::Invalid(err.to_string()))?;
  Ok(hash.to_string())
  }

/// Verify with this thread's own allocation: the path for a stored hash
/// whose parameters differ from the server's (an import, SPEC §9.1).
fn verify_argon2id(password: &str, stored: &str) -> Result<bool, AuthError>
  {
  let parsed = argon2::password_hash::PasswordHash::new(stored).map_err(|err| AuthError::Invalid(err.to_string()))?;
  Ok(argon()?.verify_password(password.as_bytes(), &parsed).is_ok())
  }

/// A real Argon2id hash used when the account does not exist, so that lookup
/// miss and a wrong password take the same verify. The input is random at
/// startup: no string a client can send verifies against it.
pub fn dummy_password_hash() -> &'static str
  {
  static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
  HASH.get_or_init(||
    {
    let secret = argon2::password_hash::SaltString::generate(&mut argon2::password_hash::rand_core::OsRng);
    hash_argon2id(secret.as_str()).unwrap_or_default()
    }).as_str()
  }

/// A Drupal 7 `$S$` hash: 55 ASCII characters, count log2 in 7..=20.
pub fn drupal_hash_ok(stored: &str) -> bool
  {
  let bytes = stored.as_bytes();
  if bytes.len() != 55 || !stored.is_ascii() || !bytes.starts_with(b"$S$")
    {
    return false;
    }
  let Some(iter_log2) = ITOA64.iter().position(|byte| *byte == bytes[3])
  else
    {
    return false;
    };
  (7..=20).contains(&iter_log2) && bytes[4..].iter().all(|byte| ITOA64.contains(byte))
  }

/// Drupal SHA-512 phpass. The hash is exactly 55 ASCII bytes. The count
/// character is the log2 of the extra rounds, and only 7..=20 is accepted
/// so a huge count cannot stall a login.
fn verify_phpass512(password: &str, stored: &str) -> bool
  {
  if !drupal_hash_ok(stored)
    {
    return false;
    }
  let stored_bytes = stored.as_bytes();
  let count_char = stored_bytes[3];
  let Some(iter_log2) = ITOA64.iter().position(|byte| *byte == count_char)
  else
    {
    return false;
    };
  if !(7..=20).contains(&iter_log2)
    {
    return false;
    }
  let mut iter_count = 1u32 << iter_log2;
  let salt = &stored_bytes[4..12];
  let mut digest = Sha512::new();
  digest.update(salt);
  digest.update(password.as_bytes());
  let mut hash = digest.finalize().to_vec();
  while iter_count > 0
    {
    let mut next = Sha512::new();
    next.update(&hash);
    next.update(password.as_bytes());
    hash = next.finalize().to_vec();
    iter_count -= 1;
    }
  let mut encoded = String::from(&stored[..12]);
  encoded.push_str(&phpass_base64_encode(&hash));
  if encoded.len() > 55
    {
    encoded.truncate(55);
    }
  crate::secret::ct_eq(encoded.as_bytes(), stored.as_bytes())
  }

/// The phpass base64 (the `ITOA64` alphabet, bit-packed), which differs
/// from standard base64 in bit order.
fn phpass_base64_encode(input: &[u8]) -> String
  {
  let count = input.len();
  let mut output = String::new();
  let mut index = 0usize;
  while index < count
    {
    let mut value = u32::from(input[index]);
    index += 1;
    output.push(char_at(value & 0x3f));
    if index < count
      {
      value |= u32::from(input[index]) << 8;
      output.push(char_at((value >> 6) & 0x3f));
      }
    index += 1;
    if index >= count
      {
      break;
      }
    if index < count
      {
      value |= u32::from(input[index]) << 16;
      output.push(char_at((value >> 12) & 0x3f));
      }
    index += 1;
    if index >= count
      {
      break;
      }
    output.push(char_at((value >> 18) & 0x3f));
    }
  output
  }

/// One character of the `ITOA64` alphabet.
fn char_at(index: u32) -> char
  {
  ITOA64[index as usize] as char
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// The arena tests share the process-wide retained-buffer bound, so they
  /// run one at a time; a parallel test's arena must not take the buffers
  /// this test is about to measure.
  static ARENA_TEST: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

  #[test]
  fn argon2id_uses_the_spec_parameters()
    {
    let hash = hash_argon2id("correct horse").expect("hash");
    let parsed = argon2::password_hash::PasswordHash::new(&hash).expect("phc");
    assert_eq!(parsed.algorithm, argon2::password_hash::Ident::new_unwrap("argon2id"));
    assert_eq!(parsed.params.get("m").expect("m").decimal().expect("m"), MEMORY_KIB);
    assert_eq!(parsed.params.get("t").expect("t").decimal().expect("t"), TIME_COST);
    assert_eq!(parsed.params.get("p").expect("p").decimal().expect("p"), PARALLELISM);
    assert!(verify_argon2id("correct horse", &hash).expect("verify"));
    assert!(!verify_argon2id("wrong horse", &hash).expect("verify"));
    }

  /// The arena path agrees with the plain PHC verify on every verdict: a
  /// right password, a wrong one, and the `$S$` upgrade path (review 1, R1-3).
  #[test]
  fn argon2_arena_result_matches_the_phc_verify()
    {
    let _guard = ARENA_TEST.lock();
    let hasher = Hasher::new(HashLimits
      {
      permits: 1,
      waiters: 1,
      wait: Duration::from_secs(1),
      });
    // The golden hash of the plain path, plus a hash built by the arena
    // itself, must verify the same both ways.
    let golden = hash_argon2id("correct horse").expect("hash");
    let arena = hasher.hash("arena-made").expect("hash");
    let arena_parsed = argon2::password_hash::PasswordHash::new(&arena).expect("phc");
    assert_eq!(arena_parsed.params.get("m").expect("m").decimal().expect("m"), MEMORY_KIB, "the arena hash keeps the spec parameters");
    assert!(verify_argon2id("arena-made", &arena).expect("plain verifies the arena hash"));
    for (password, hash) in [("correct horse", &golden), ("arena-made", &arena)]
      {
      assert!(matches!(hasher.verify(password, hash).expect("arena verdict"), Verdict::Yes));
      assert!(verify_argon2id(password, hash).expect("plain verdict"));
      assert!(matches!(hasher.verify("wrong horse", hash).expect("arena verdict"), Verdict::No));
      assert!(!verify_argon2id("wrong horse", hash).expect("plain verdict"));
      }
    // The `$S$` path is untouched: same verdicts, and the rehash it returns
    // verifies under the plain path.
    let drupal = "$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3";
    match hasher.verify("test-secret-1", drupal).expect("drupal")
      {
      Verdict::Rehash(hash) => assert!(verify_argon2id("test-secret-1", &hash).expect("rehash"), "the rehash verifies"),
      verdict => panic!("expected a rehash, got {verdict:?}"),
      }
    assert!(matches!(hasher.verify("wrong-password", drupal).expect("drupal"), Verdict::No));
    }

  /// One buffer per permit, and the same buffer comes back on the next
  /// verify (review 1, R1-3): no 19 MiB allocate per hash.
  #[test]
  fn argon2_arena_reuses_one_buffer_per_permit()
    {
    let _guard = ARENA_TEST.lock();
    let hasher = Hasher::new(HashLimits
      {
      permits: 2,
      waiters: 4,
      wait: Duration::from_secs(1),
      });
    assert_eq!(hasher.arena_buffers(), 0, "the arena is empty before the first use");
    let hash = hash_argon2id("correct horse").expect("hash");
    assert!(matches!(hasher.verify("correct horse", &hash).expect("verify"), Verdict::Yes));
    let first = hasher.arena_last_buffer();
    assert!(first != 0, "a buffer was leased");
    assert!(matches!(hasher.verify("wrong horse", &hash).expect("verify"), Verdict::No));
    assert_eq!(hasher.arena_last_buffer(), first, "the second verify reuses the buffer");
    assert!(matches!(hasher.verify("correct horse", &hash).expect("verify"), Verdict::Yes));
    assert_eq!(hasher.arena_last_buffer(), first, "the third verify reuses the buffer too");
    }

  /// A wrong password hands the buffer back, so the arena keeps its memory.
  #[test]
  fn argon2_arena_returns_buffer_after_a_wrong_password()
    {
    let _guard = ARENA_TEST.lock();
    let hasher = Hasher::new(HashLimits
      {
      permits: 2,
      waiters: 4,
      wait: Duration::from_secs(1),
      });
    let hash = hash_argon2id("correct horse").expect("hash");
    assert!(matches!(hasher.verify("wrong horse", &hash).expect("verify"), Verdict::No));
    assert_eq!(hasher.arena_buffers(), 1, "the wrong-password verify returned its buffer");
    assert!(matches!(hasher.verify("correct horse", &hash).expect("verify"), Verdict::Yes));
    assert_eq!(hasher.arena_buffers(), 1, "the right-password verify returned it too");
    // A permit-count change resizes the arena (SPEC §9.2, reload).
    hasher.set_limits(HashLimits
      {
      permits: 3,
      waiters: 4,
      wait: Duration::from_secs(1),
      });
    assert_eq!(hasher.arena_permits(), 3, "the arena follows the permit count");
    assert_eq!(hasher.arena_buffers(), 0, "the new arena starts empty");
    assert!(matches!(hasher.verify("correct horse", &hash).expect("verify"), Verdict::Yes));
    assert_eq!(hasher.arena_buffers(), 1, "and allocates on first use");
    }

  /// A stored hash with other parameters (an import, SPEC §9.1) takes the
  /// plain path and still verifies.
  #[test]
  fn argon2_arena_falls_back_for_other_parameters()
    {
    let hasher = Hasher::new(HashLimits
      {
      permits: 1,
      waiters: 1,
      wait: Duration::from_secs(1),
      });
    let params = argon2::Params::new(8 * 1024, 1, 1, None).expect("imported params");
    let salt = argon2::password_hash::SaltString::generate(&mut argon2::password_hash::rand_core::OsRng);
    let hash = Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password(b"small-hash", &salt).expect("hash").to_string();
    assert!(matches!(hasher.verify("small-hash", &hash).expect("verify"), Verdict::Yes));
    assert!(matches!(hasher.verify("wrong", &hash).expect("verify"), Verdict::No));
    }


  #[test]
  fn phpass512_matches_the_perl_vector()
    {
    // Prototype `password.rs` `phpass512_matches_the_perl_vector`, from Perl `AuthDrupal.pm`.
    let hash = "$S$DabcdefghNcmXIjqUUtxFpfbv382OFyFK3N./qSYZy/BeVuEDHc3";
    assert!(drupal_hash_ok(hash));
    assert!(verify_phpass512("test-secret-1", hash));
    assert!(!verify_phpass512("wrong-password", hash));
    assert!(!drupal_hash_ok("short"));
    let mut high = hash.as_bytes().to_vec();
    high[3] = b'z';
    assert!(!drupal_hash_ok(std::str::from_utf8(&high).unwrap()));
    }

  #[test]
  fn policy_rejects_a_short_or_matching_password()
    {
    assert!(password_ok("long-enough", "admin"));
    assert!(!password_ok("short", "admin"));
    assert!(!password_ok("Administrator", "administrator"));
    }

  /// Review S12: the `ovk_` API-key prefix is reserved — a password starting
  /// with it could never sign in, so the policy refuses it. The check is the
  /// prefix the login reads, so only a leading `ovk_` is refused.
  #[test]
  fn policy_rejects_the_api_key_prefix()
    {
    assert!(!password_ok("ovk_my-own-password", "vera"));
    assert!(!password_ok("ovk_", "vera"));
    assert!(password_ok("my-ovk_password", "vera"), "only a leading prefix is reserved");
    assert!(password_ok("OVK_not-a-key", "vera"), "the login reads the lower-case prefix only");
    }
  }
