// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The avatar proxy (SPEC section 26.12 "Avatar", section 30 D15; stage 7
//! round x5). The server fetches the Gravatar image of a forum author and
//! serves it itself at `GET <ui_path>avatar/{user_id}` (operation
//! `forum.avatar.get`). The SHA-256 of the author's email and the reader's
//! address never reach the client: the JSON, the server-rendered pages and
//! the feeds name only this local route. Fetches run through one bounded
//! fetcher (`gravatar_fetches_concurrent`, timeout `gravatar_timeout_seconds`,
//! one in-flight fetch per user) and land in a RAM cache bounded by
//! `gravatar_cache_entries` and `gravatar_cache_bytes`, a "no Gravatar"
//! answer included, for `gravatar_cache_minutes`. The route never redirects.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;

use axum::extract::
  {
  Path,
  State,
  };
use axum::http::header;
use axum::response::
  {
  IntoResponse,
  Response,
  };
use axum::routing::get;
use axum::Router;
use hashlink::LruCache;

use ovms_http::not_found;

use crate::api_forum::
  {
  problem_response,
  ForumDeps,
  };
use crate::support::TicketMail;

/// The image is requested at its display size, the size the old
/// `gravatar_url` asked for (SPEC section 26.12).
const AVATAR_SIZE: u64 = 96;

/// The production fetch base. Tests point the fetcher at a local mock
/// server instead (`set_test_base_url`); the base is not a config key
/// (SPEC section 26.12).
pub(crate) const GRAVATAR_BASE: &str = "https://gravatar.com/avatar/";

/// The only content types an avatar may have (SPEC section 26.12, D15);
/// anything else is treated as no avatar.
const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// The hex SHA-256 of the trimmed, lower-cased email (SPEC section 26.12).
/// It leaves the server only inside the fetch URL, never to a client.
pub(crate) fn email_hash(email: &str) -> String
  {
  use sha2::Digest;
  let email = email.trim().to_ascii_lowercase();
  format!("{:x}", sha2::Sha256::digest(email.as_bytes()))
  }

/// Test-only fetch bases, keyed by `<server.data_dir>`: a test points the
/// fetcher of its server at a local mock server. Several servers share one
/// test process, so the key is the data directory, not the process.
fn test_base_urls() -> &'static Mutex<HashMap<String, String>>
  {
  static BASES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
  BASES.get_or_init(|| Mutex::new(HashMap::new()))
  }

/// Point the fetcher of the server whose data directory is `data_dir` at
/// `base_url`. Tests only; call before the server starts.
pub fn set_test_base_url(data_dir: &str, base_url: &str)
  {
  test_base_urls().lock().expect("test base urls").insert(data_dir.to_string(), base_url.to_string());
  }

/// The fetch base of the server with this data directory: the test base
/// when one is set, Gravatar itself otherwise (SPEC section 26.12).
pub fn base_url(data_dir: &str) -> String
  {
  test_base_urls().lock().expect("test base urls").get(data_dir).cloned().unwrap_or_else(|| GRAVATAR_BASE.to_string())
  }

/// One cached answer: the image with its content type, or no image for a
/// cached "no Gravatar" (SPEC section 26.12: a 404 is cached too).
#[derive(Clone)]
struct Entry
  {
  image: Option<(Vec<u8>, &'static str)>,
  /// Unix milliseconds; `0` marks an answer that is not cached.
  expires_at: i64,
  }

impl Entry
  {
  /// The charge against `gravatar_cache_bytes`: the body plus the row's
  /// own weight; a "no Gravatar" is a small constant.
  fn size(&self) -> usize
    {
    match &self.image
      {
      Some((bytes, _)) => bytes.len() + 64,
      None => 16,
      }
    }
  }

/// The RAM cache of one server: at most `gravatar_cache_entries` answers
/// (the LRU holds them) and at most `gravatar_cache_bytes` in total, both
/// read once at startup (SPEC section 12); each entry lives for
/// `gravatar_cache_minutes`, read live on every use.
struct Cache
  {
  lru: LruCache<i64, Entry>,
  bytes: usize,
  }

/// The avatar cache and the bounded fetcher of one server (SPEC section
/// 26.12, D15). Shared by the route and held in [`ForumDeps`].
pub struct AvatarState
  {  cache: Mutex<Cache>,
  bytes_cap: usize,
  /// The fetcher's permits (`gravatar_fetches_concurrent`, read once at
  /// startup, SPEC section 12).
  permits: Arc<tokio::sync::Semaphore>,
  /// One in-flight fetch per user: concurrent requests for the same user
  /// wait for the first one's answer (SPEC section 26.12). Bounded by the
  /// number of accounts.
  locks: Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>,
  /// A client that never follows a redirect (SPEC section 26.12: the route
  /// never redirects, so a Gravatar redirect is not the image).
  client: reqwest::Client,
  base: String,
  /// `gravatar_cache_minutes`, read on each use so a reload applies
  /// (SPEC section 12).
  ttl_minutes: Arc<dyn Fn() -> u64 + Send + Sync>,
  /// `gravatar_timeout_seconds`, read for each fetch so a reload applies
  /// to the next one (SPEC section 12).
  timeout_seconds: Arc<dyn Fn() -> u64 + Send + Sync>,
  }

impl AvatarState
  {
  /// The bounds and the closures come from the running config: the three
  /// startup keys are read at mount, the two hot ones live here.
  pub fn new(base: String, entries: u64, bytes: u64, concurrent: u64, ttl_minutes: Arc<dyn Fn() -> u64 + Send + Sync>, timeout_seconds: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self
    {
    Self
      {
      cache: Mutex::new(Cache
        {
        lru: LruCache::new(entries.max(1) as usize),
        bytes: 0,
        }),
      bytes_cap: bytes.max(1) as usize,
      permits: Arc::new(tokio::sync::Semaphore::new(concurrent.max(1) as usize)),
      locks: Mutex::new(HashMap::new()),
      client: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().expect("avatar http client"),
      base,
      ttl_minutes,
      timeout_seconds,
      }
    }

  /// The avatar state of the server with this data directory, created once
  /// and shared. The HTTP app is mounted per connection (SPEC section
  /// 26.1), so the state is interned here like the category tree is: one
  /// cache, one fetcher and one set of per-user locks per server, not per
  /// connection. The bounds are the values the server started with
  /// (SPEC section 12: read once at startup).
  pub fn state(data_dir: &str, entries: u64, bytes: u64, concurrent: u64, ttl_minutes: Arc<dyn Fn() -> u64 + Send + Sync>, timeout_seconds: Arc<dyn Fn() -> u64 + Send + Sync>) -> Arc<Self>
    {
    static STATES: OnceLock<Mutex<HashMap<String, Arc<AvatarState>>>> = OnceLock::new();
    let states = STATES.get_or_init(|| Mutex::new(HashMap::new()));
    states.lock().expect("avatar states").entry(data_dir.to_string()).or_insert_with(||
      Arc::new(AvatarState::new(base_url(data_dir), entries, bytes, concurrent, ttl_minutes, timeout_seconds))).clone()
    }

  /// The cached answer for a user, when fresh; expired entries read as absent.
  fn get(&self, user_id: i64, now: i64) -> Option<Entry>
    {
    let mut cache = self.cache.lock().expect("avatar cache");
    cache.lru.get(&user_id).filter(|entry| entry.expires_at > now).cloned()
    }

  /// Insert an answer, evicting the least recently used ones until the
  /// byte bound holds again (SPEC section 26.12). An entry larger than the
  /// whole cache is served once and not kept.
  fn put(&self, user_id: i64, entry: Entry)
    {
    let size = entry.size();
    if size > self.bytes_cap
      {
      return;
      }
    let mut cache = self.cache.lock().expect("avatar cache");
    if let Some(old) = cache.lru.remove(&user_id)
      {
      cache.bytes = cache.bytes.saturating_sub(old.size());
      }
    cache.bytes += size;
    cache.lru.insert(user_id, entry);
    while cache.bytes > self.bytes_cap
      {
      let Some((_, old)) = cache.lru.remove_lru()
        else
          {
          break;
          };
      cache.bytes = cache.bytes.saturating_sub(old.size());
      }
    }

  /// The cached or freshly fetched answer for one user. Concurrent
  /// requests for the same user wait for the first fetch, and the second
  /// reads the cache (SPEC section 26.12).
  async fn answer(&self, user_id: i64, hash: &str) -> Entry
    {
    if let Some(entry) = self.get(user_id, ovms_store::unix_ms())
      {
      return entry;
      }
    let lock = self.locks.lock().expect("avatar locks").entry(user_id).or_default().clone();
    let _guard = lock.lock().await;
    if let Some(entry) = self.get(user_id, ovms_store::unix_ms())
      {
      return entry;
      }
    let entry = self.fetch(hash).await;
    if entry.expires_at != 0
      {
      self.put(user_id, entry.clone());
      }
    entry
    }

  /// One Gravatar fetch, through the bounded fetcher (SPEC section 26.12,
  /// D15). A Gravatar 404 (`d=404`: no avatar) and a 200 body that is not
  /// one of the four image types are cached as "no avatar"; a transport
  /// error, a redirect, a 5xx or another unexpected status answers 404 but
  /// is not cached, so the next request tries again.
  async fn fetch(&self, hash: &str) -> Entry
    {
    let _permit = self.permits.clone().acquire_owned().await.expect("avatar fetcher closed");
    let url = format!("{}{hash}?d=404&s={AVATAR_SIZE}", self.base);
    let timeout = std::time::Duration::from_secs((self.timeout_seconds)().max(1));
    let response = match self.client.get(&url).timeout(timeout).send().await
      {
      Ok(response) => response,
      Err(err) =>
        {
        tracing::warn!(target: "forum", "the avatar fetch failed: {err}");
        return Entry
          {
          image: None,
          expires_at: 0,
          };
        }
      };
    let status = response.status();
    let content_type = response.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let expires_at = ovms_store::unix_ms() + (self.ttl_minutes)().saturating_mul(60 * 1000) as i64;
    if status == reqwest::StatusCode::OK
      {
      let kind = IMAGE_TYPES.iter().find(|kind| **kind == content_type).copied();
      if let Some(kind) = kind
        && let Some(bytes) = read_capped(response, self.bytes_cap).await
        && !bytes.is_empty()
        {
        return Entry
          {
          image: Some((bytes, kind)),
          expires_at,
          };
        }
      // A body that is not one of the four types (an error page, an empty
      // body) is no avatar, cached (SPEC section 26.12, D15).
      return Entry
        {
        image: None,
        expires_at,
        };
      }
    if status.as_u16() == 404
      {
      return Entry
        {
        image: None,
        expires_at,
        };
      }
    Entry
      {
      image: None,
      expires_at: 0,
      }
    }
  }

/// Read the body up to `cap` bytes; `None` means it is larger, and an
/// answer that large is not cached (SPEC section 26.12:
/// `gravatar_cache_bytes`).
async fn read_capped(mut response: reqwest::Response, cap: usize) -> Option<Vec<u8>>
  {
  let mut out = Vec::new();
  while let Ok(Some(chunk)) = response.chunk().await
    {
    if out.len().saturating_add(chunk.len()) > cap
      {
      return None;
      }
    out.extend_from_slice(&chunk);
    }
  Some(out)
  }

/// `GET <ui_path>avatar/{user_id}` (operation `forum.avatar.get`; SPEC
/// section 26.12, D15). Anonymous; no credential is read, and a user the
/// reader may not see (unknown, deleted, disabled, never a forum author,
/// no email) answers 404 without a fetch, with the same timing as a user
/// with no Gravatar.
pub(crate) async fn avatar_get<M: TicketMail>(State(deps): State<ForumDeps<M>>, Path(user_id): Path<i64>) -> Response
  {
  // `[forum] gravatar = false`: no `author_avatar` anywhere and no fetch.
  if !(deps.gravatar)()
    {
    return problem_response(not_found("No avatar."));
    }
  let store = deps.discuss.store.discuss();
  let user = match deps.discuss.store.get_user(user_id).await
    {
    Ok(user) if !user.disabled => user,
    _ => return problem_response(not_found("No avatar.")),
    };
  match store.forum_post_count(user_id).await
    {
    Ok(count) if count > 0 => {}
    _ => return problem_response(not_found("No avatar.")),
    }
  let Some(email) = user.email.as_deref().map(str::trim).filter(|email| !email.is_empty())
    else
      {
      return problem_response(not_found("No avatar."));
      };
  let entry = deps.avatar.answer(user_id, &email_hash(email)).await;
  match entry.image
    {
    Some((bytes, content_type)) =>
      {
      let max_age = (deps.avatar.ttl_minutes)().saturating_mul(60);
      let mut response = ([(header::CONTENT_TYPE, content_type)], bytes).into_response();
      if let Ok(value) = format!("public, max-age={max_age}").try_into()
        {
        response.headers_mut().insert(header::CACHE_CONTROL, value);
        }
      response
      }
    None => problem_response(not_found("No avatar.")),
    }
  }

/// The avatar route, registered outside `/api/v2` (SPEC section 26.12; the
/// contract shows the path for the default `ui_path` of `/`). The path
/// follows `[http] ui_path` as it stood at start, like the other routes.
pub fn router<M: TicketMail + 'static>(deps: ForumDeps<M>) -> Router
  {
  let path = format!("{}/avatar/{{user_id}}", deps.discuss.ui_path.trim_end_matches('/'));
  Router::new().route(&path, get(avatar_get::<M>)).with_state(deps)
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    email_hash,
    IMAGE_TYPES,
    };

  /// Only the four image types are accepted; a text type, an error page's
  /// type or one with parameters is not one of them (SPEC section 26.12).
  #[test]
  fn only_the_four_image_types_are_accepted()
    {
    assert_eq!(IMAGE_TYPES, ["image/png", "image/jpeg", "image/gif", "image/webp"]);
    assert!(!IMAGE_TYPES.contains(&"image/svg+xml"));
    assert!(!IMAGE_TYPES.contains(&"text/html"));
    }

  /// The hash is the SHA-256 of the trimmed, lower-cased email (the hash
  /// the reference Gravatar URL used, SPEC section 26.12).
  #[test]
  fn email_hash_is_trimmed_and_lower_cased()
    {
    assert_eq!(email_hash("  User@Example.test "), email_hash("user@example.test"));
    assert_eq!(email_hash("user@example.test"), "5d948c5573e1d347ff925914610d481638347f79ef65a44a1ec29b05a24451c3");
    }
  }
