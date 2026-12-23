// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 3 round s3: passkeys (WebAuthn) against a temporary SQLite store.
//! The ceremonies are driven by a small simulator: a fixed P-256 key stands
//! in for the authenticator, "none" attestation for registration, and DER
//! ECDSA signatures for assertions, all through the crate's real API. No
//! sleeps; every named test asserts the normal path before the refusal.
//!
//! The simulator's key and credential ids are test fixtures only; they are
//! never production material and are never printed.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use ecdsa::signature::Signer;
use ovms_auth::
  {
  Auth,
  AuthError,
  AuthLimits,
  HashLimits,
  LoginLimits,
  sha256,
  WEBAUTHN_HANDLE_LEN,
  };
use ovms_core::{Core, CoreLimits};
use ovms_store::
  {
  unix_ms,
  CoreStore,
  Engine,
  HistoryStore,
  NewUser,
  User,
  };
use p256::NistP256;
use serde_cbor_2::Value;
use serde_json::
  {
  json,
  Value as Json,
  };

/// The lab's relying party: `https://ovms.test`, the rp_id `ovms.test`.
const ORIGIN: &str = "https://ovms.test";

/// The limits the suite runs with: a small hashing queue, generous login
/// budgets, so the passkey paths are what is measured.
fn limits() -> AuthLimits
  {
  AuthLimits
    {
    hash: HashLimits
      {
      permits: 2,
      waiters: 4,
      wait: Duration::from_secs(5),
      },
    login: LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 100,
      ..Default::default()
      },
    ..Default::default()
    }
  }

struct Lab
  {
  auth: Auth,
  core: Core,
  store: CoreStore,
  dir: PathBuf,
  }

impl Drop for Lab
  {
  /// Remove the temp directory (the store files with it).
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.dir);
    }
  }

/// Bring up a `Lab` with the relying party wired from the test origin.
async fn lab() -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-auth-passkey-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let core = Core::open(store.clone(), HistoryStore::none(), CoreLimits::default()).await.expect("core");
  let auth = Auth::open(store.clone(), core.clone(), &dir.join("data.key"), &dir.join("jwt.key"), &dir.join("initial-admin-password"), limits()).await.expect("auth");
  // The wiring under test: the relying party from the public URL and name.
  auth.configure_passkeys(ORIGIN, "OVMS Test");
  assert!(auth.passkeys_enabled(), "passkeys must be enabled with a public URL");
  Lab
    {
    auth,
    core,
    store,
    dir,
    }
  }

/// A plain account with no password: SPEC §9.2 — a passkey can be the only
/// credential an account has.
async fn account(core: &Core, username: &str) -> User
  {
  core.registry().create_user(&NewUser
    {
    username: username.to_string(),
    email: None,
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    })
    .await
    .expect("user")
  }

/// Base64url without padding, as the WebAuthn wire format encodes ids.
fn b64url(bytes: &[u8]) -> String
  {
  base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The simulator's authenticator key: a fixed P-256 key, test-only.
fn signing_key() -> ecdsa::SigningKey<NistP256>
  {
  ecdsa::SigningKey::from_slice(&[7u8; 32]).expect("fixed test key")
}

/// The public key as the COSE key needs it: the uncompressed SEC1 point's
/// x and y halves.
fn public_xy() -> (Vec<u8>, Vec<u8>)
  {
  let point = signing_key().verifying_key().to_sec1_point(false);
  let bytes = point.as_bytes();
  (bytes[1..33].to_vec(), bytes[33..65].to_vec())
}

/// The ES256 COSE public key: kty EC2, alg -7, curve P-256, x, y.
fn cose_public_key() -> Vec<u8>
  {
  let (x, y) = public_xy();
  let mut map: BTreeMap<i64, Value> = BTreeMap::new();
  map.insert(1, Value::Integer(2));
  map.insert(3, Value::Integer(-7));
  map.insert(-1, Value::Integer(1));
  map.insert(-2, Value::Bytes(x));
  map.insert(-3, Value::Bytes(y));
  serde_cbor_2::to_vec(&map).expect("cose cbor")
}

/// authData for a registration: rpIdHash, flags (UP | UV | attested
/// credential data), counter, then the ACD with the simulator's key.
fn registration_auth_data(cred_id: &[u8]) -> Vec<u8>
  {
  let mut out = Vec::new();
  out.extend_from_slice(&sha256(b"ovms.test"));
  out.push(0x45);
  out.extend_from_slice(&0u32.to_be_bytes());
  out.extend_from_slice(&[0u8; 16]);
  out.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
  out.extend_from_slice(cred_id);
  out.extend_from_slice(&cose_public_key());
  out
  }

/// authData for an assertion: rpIdHash, flags (UP | UV), counter.
fn assertion_auth_data(counter: u32) -> Vec<u8>
  {
  let mut out = Vec::new();
  out.extend_from_slice(&sha256(b"ovms.test"));
  out.push(0x05);
  out.extend_from_slice(&counter.to_be_bytes());
  out
  }

/// The client data JSON the browser would build for a ceremony.
fn client_data(ceremony_type: &str, challenge: &[u8]) -> Vec<u8>
  {
  serde_json::to_vec(&json!(
    {
    "type": ceremony_type,
    "challenge": b64url(challenge),
    "origin": ORIGIN,
    })).expect("client data json")
  }

/// The registration response: a "none" attestation over the simulator's
/// authData, which the crate accepts without a signature.
fn registration_credential(challenge: &[u8], cred_id: &[u8]) -> Json
  {
  let auth_data = registration_auth_data(cred_id);
  let mut attestation: BTreeMap<&str, Value> = BTreeMap::new();
  attestation.insert("fmt", Value::Text("none".to_string()));
  attestation.insert("attStmt", Value::Map(BTreeMap::new()));
  attestation.insert("authData", Value::Bytes(auth_data.clone()));
  let attestation = serde_cbor_2::to_vec(&attestation).expect("attestation cbor");
  let client_data = client_data("webauthn.create", challenge);
  json!(
    {
    "id": b64url(cred_id),
    "rawId": b64url(cred_id),
    "response":
      {
      "attestationObject": b64url(&attestation),
      "clientDataJSON": b64url(&client_data),
      },
    "type": "public-key",
    "clientExtensionResults": {},
    })
  }

/// The assertion response: a DER ECDSA signature over authData followed by
/// the SHA-256 of the client data, as WebAuthn defines.
fn assertion_credential(challenge: &[u8], cred_id: &[u8], handle: &[u8], counter: u32) -> Json
  {
  let auth_data = assertion_auth_data(counter);
  let client_data = client_data("webauthn.get", challenge);
  let mut verification = auth_data.clone();
  verification.extend_from_slice(&sha256(&client_data));
  let sig: ecdsa::Signature<NistP256> = signing_key().sign(verification.as_slice());
  let signature = sig.to_der().to_bytes();
  json!(
    {
    "id": b64url(cred_id),
    "rawId": b64url(cred_id),
    "response":
      {
      "clientDataJSON": b64url(&client_data),
      "authenticatorData": b64url(&auth_data),
      "signature": b64url(&signature),
      "userHandle": b64url(handle),
      },
    "type": "public-key",
    "clientExtensionResults": {},
    })
  }

/// The challenge bytes the options carry, for the simulator's client data.
fn options_challenge(options: &Json) -> Vec<u8>
  {
  let text = options["publicKey"]["challenge"].as_str().expect("challenge");
  base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text).expect("challenge b64")
}

/// Run a full registration ceremony for `user` and store the credential.
async fn enrol(lab: &Lab, user: &User, name: &str, cred_id: &[u8]) -> ovms_auth::PasskeyView
  {
  let (challenge_id, options) = lab.auth.passkey_begin_register(user).await.expect("options");
  let challenge = options_challenge(&options);
  let credential = registration_credential(&challenge, cred_id);
  lab.auth
    .passkey_finish_register(user, &challenge_id, &credential, name)
    .await
    .expect("finish registration")
  }

/// Run a full sign-in ceremony and return the resolved user. `None` for
/// `username` takes the discoverable (usernameless) path.
async fn sign_in(lab: &Lab, username: Option<&str>, cred_id: &[u8], handle: &[u8], counter: u32) -> Result<User, AuthError>
  {
  let (challenge_id, options) = lab.auth.passkey_begin_authenticate(username).await.expect("options");
  let challenge = options_challenge(&options);
  let credential = assertion_credential(&challenge, cred_id, handle, counter);
  lab.auth.passkey_finish_authenticate(&challenge_id, &credential).await
  }

/// The account's stored WebAuthn user handle.
async fn handle_of(lab: &Lab, user: &User) -> Vec<u8>
  {
  lab.store
    .get_webauthn_handle(user.id)
    .await
    .expect("handle read")
    .expect("handle stored")
  }

/// SPEC §9.2: a passkey can be the only credential an account has. The
/// full round trip: enrol, sign in with a username-scoped challenge, and
/// the stored counter and last-used time move.
#[tokio::test]
async fn passkey_enrol_and_sign_in()
  {
  let lab = lab().await;
  let user = account(&lab.core, "vera").await;
  // The normal path: enrol one passkey on a password-less account.
  let cred_id = b"vera-passkey-one!!!!!!!!!".to_vec();
  let view = enrol(&lab, &user, "Laptop", &cred_id).await;
  assert!(!view.id.is_empty());
  assert_eq!(view.name, "Laptop");
  assert_eq!(view.last_used_at, None);
  let listed = lab.auth.passkey_list(user.id).await.expect("list");
  assert_eq!(listed.len(), 1);
  // Sign in with the credential; the user resolves from it.
  let handle = handle_of(&lab, &user).await;
  let signed_in = sign_in(&lab, Some("vera"), &cred_id, &handle, 1).await.expect("sign in");
  assert_eq!(signed_in.id, user.id);
  // The stored credential moved: the counter ratcheted, last-used recorded.
  let row = lab.store.get_passkey(&view.id).await.expect("row");
  assert_eq!(row.counter, 1);
  assert!(row.last_used_at.is_some());
  drop(lab);
  }

/// SPEC §9.2: credentials are discoverable — a sign-in without a username
/// still resolves the user, from the credential alone. An unknown
/// credential is refused, not guessed at.
#[tokio::test]
async fn passkey_sign_in_without_username_resolves_user()
  {
  let lab = lab().await;
  let vera = account(&lab.core, "vera").await;
  let bob = account(&lab.core, "bob").await;
  // Enrol both; the normal path resolves each from its own credential.
  let vera_cred = b"vera-discoverable!!!!!!!!!".to_vec();
  let bob_cred = b"bob-discoverable!!!!!!!!!!".to_vec();
  enrol(&lab, &vera, "Vera", &vera_cred).await;
  enrol(&lab, &bob, "Bob", &bob_cred).await;
  let vera_handle = handle_of(&lab, &vera).await;
  let bob_handle = handle_of(&lab, &bob).await;
  let found = sign_in(&lab, None, &vera_cred, &vera_handle, 1).await.expect("vera signs in");
  assert_eq!(found.id, vera.id);
  let found = sign_in(&lab, None, &bob_cred, &bob_handle, 1).await.expect("bob signs in");
  assert_eq!(found.id, bob.id);
  // The refusal: a credential that was never enrolled.
  let (challenge_id, options) = lab.auth.passkey_begin_authenticate(None).await.expect("options");
  let challenge = options_challenge(&options);
  let unknown = assertion_credential(&challenge, b"never-enrolled-cred!!!!", &vera_handle, 1);
  assert!(matches!(
    lab.auth.passkey_finish_authenticate(&challenge_id, &unknown).await,
    Err(AuthError::PasskeyInvalid)
    ));
  drop(lab);
  }

/// The counter ratchet: a credential whose counter regressed (clone
/// suspicion) refuses the sign-in, and the stored credential is kept, so
/// the genuine device — whose counter is ahead — still signs in.
#[tokio::test]
async fn passkey_counter_regression_refused()
  {
  let lab = lab().await;
  let user = account(&lab.core, "vera").await;
  let cred_id = b"vera-counter-test!!!!!!!!!".to_vec();
  let view = enrol(&lab, &user, "Phone", &cred_id).await;
  let handle = handle_of(&lab, &user).await;
  // The normal path: the first assertion carries counter 1 and moves it.
  sign_in(&lab, Some("vera"), &cred_id, &handle, 1).await.expect("first sign in");
  // A replayed counter is refused: equal counts as a regression.
  assert!(matches!(
    sign_in(&lab, Some("vera"), &cred_id, &handle, 1).await,
    Err(AuthError::PasskeyInvalid)
    ));
  // The credential is kept and the counter did not move backwards.
  let row = lab.store.get_passkey(&view.id).await.expect("row");
  assert_eq!(row.counter, 1);
  assert_eq!(lab.auth.passkey_list(user.id).await.expect("list").len(), 1);
  // The genuine device, ahead of the ratchet, still signs in.
  sign_in(&lab, Some("vera"), &cred_id, &handle, 2).await.expect("genuine device");
  drop(lab);
  }

/// Review Q-w3-1: SPEC §9.2 requires usernameless sign-in, which needs the
/// credential to be discoverable. The registration options tell the client
/// exactly that — `residentKey: "required"` — and the ceremony still
/// completes end to end through the patched options: the credential stores,
/// and the usernameless sign-in finds it.
#[tokio::test]
async fn passkey_registration_options_require_resident_key()
  {
  let lab = lab().await;
  let user = account(&lab.core, "vera").await;
  // The normal path: the register options carry the discovery requirement.
  let (challenge_id, options) = lab.auth.passkey_begin_register(&user).await.expect("options");
  let selection = &options["publicKey"]["authenticatorSelection"];
  assert_eq!(selection["residentKey"], json!("required"), "the client is told to create a discoverable credential: {options}");
  assert_eq!(selection["requireResidentKey"], json!(true), "the legacy member agrees");
  // The ceremony completes through the patched options, and the credential
  // signs in without a username — the discovery the flag promises.
  let cred_id = b"vera-resident-key!!!!!!!!!".to_vec();
  let challenge = options_challenge(&options);
  let credential = registration_credential(&challenge, &cred_id);
  lab.auth
    .passkey_finish_register(&user, &challenge_id, &credential, "Resident")
    .await
    .expect("finish registration");
  let handle = handle_of(&lab, &user).await;
  let signed_in = sign_in(&lab, None, &cred_id, &handle, 1).await.expect("usernameless sign in");
  assert_eq!(signed_in.id, user.id);
  drop(lab);
  }

/// Decision D3-7: the WebAuthn user handle is random per account, stable
/// across enrolments, and never in an account response. The registration
/// options are the one protocol carrier of the handle (the authenticator
/// needs it as `user.id`); they are not an account response.
#[tokio::test]
async fn passkey_user_handle_stable_and_private()
  {
  let lab = lab().await;
  let user = account(&lab.core, "vera").await;
  // The normal path: two enrolments share one handle.
  enrol(&lab, &user, "One", b"vera-handle-test-one!!!!!!").await;
  enrol(&lab, &user, "Two", b"vera-handle-test-two!!!!!!").await;
  let handle = handle_of(&lab, &user).await;
  assert_eq!(handle.len(), WEBAUTHN_HANDLE_LEN);
  // A second account gets a different handle.
  let other = account(&lab.core, "bob").await;
  enrol(&lab, &other, "Bob", b"bob-handle-test!!!!!!!!").await;
  let other_handle = handle_of(&lab, &other).await;
  assert_ne!(handle, other_handle);
  // The handle is absent from the account responses: the passkey views
  // carry id, name, and times only, in no encoding.
  let listed = lab.auth.passkey_list(user.id).await.expect("list");
  assert_eq!(listed.len(), 2);
  let handle_b64 = b64url(&handle);
  let handle_hex: String = handle.iter().map(|byte| format!("{byte:02x}")).collect();
  for view in &listed
    {
    for text in [&view.id, &view.name]
      {
      assert!(!text.contains(&handle_b64), "the handle leaked into a passkey id");
      assert!(!text.contains(&handle_hex), "the handle leaked into a passkey field");
      }
    }
  drop(lab);
  }