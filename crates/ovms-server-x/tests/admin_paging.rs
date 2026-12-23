// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Stage 5 srv6: admin list paging, the API key limit, and HEAD.
//!
//! SPEC section 8.4, section 8.3, section 5, section 14 (owner 2026-12-19).
//! Each test runs on SQLite and, when `config/local-mariadb.toml` is present,
//! on a throwaway MariaDB database. The password file is read by sqlx and
//! never printed.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };

use serde_json::
  {
  json,
  Value,
  };
use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };

use ovms_core::UplinkKind;
use ovms_server_x::
  {
  test_start,
  Config,
  CoreBackend,
  Running,
  };
use ovms_store::
  {
  unix_ms,
  NewUser,
  };

const PASSWORD: &str = "paging-pass-1";

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Lab
  {
  server: Running,
  http: SocketAddr,
  /// The throwaway MariaDB database, dropped by `close`.
  mysql: Option<(sqlx::MySqlPool, String)>,
  }

struct Hit
  {
  status: u16,
  headers: Vec<(String, String)>,
  body: String,
  }

/// A fresh scratch directory for one test.
fn scratch() -> PathBuf
  {
  let dir = std::env::temp_dir().join(format!("ovms-paging-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// Loopback-only listeners on port 0 and generous limits.
fn base_config(dir: &std::path::Path) -> Config
  {
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = "127.0.0.1:0".to_string();
  config.v2.tls_listen.clear();
  config.mqtt.listen = "127.0.0.1:0".to_string();
  config.mqtt.tls_listen.clear();
  config.http.listen = "127.0.0.1:0".to_string();
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.limits.mp_connections = 100;
  config.limits.http_connections = 100;
  config.limits.ws_connections = 100;
  config.limits.mqtt_connections = 100;
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config.v2.allow_password_on_plaintext = true;
  config
  }

/// Starts the server on `config`, remembering the optional MariaDB pool so
/// `close` can drop the database.
async fn start(config: Config, mysql: Option<(sqlx::MySqlPool, String)>) -> Lab
  {
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  Lab { server, http, mysql }
  }

/// A lab on SQLite with the API-key limit set to `keys`.
async fn sqlite_lab(keys: u64) -> Lab
  {
  let dir = scratch();
  let mut config = base_config(&dir);
  config.limits.api_keys_per_user = keys;
  start(config, None).await
  }

/// Drops the throwaway MariaDB database, then stops the server.
async fn close(lab: Lab)
  {
  if let Some((pool, name)) = &lab.mysql
    {
    assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
    sqlx::query(&format!("DROP DATABASE IF EXISTS {name}")).execute(pool).await.expect("drop database");
    }
  lab.server.stop().await;
  }

/// Creates a user with the shared password and signs in; returns the bearer token.
async fn account(lab: &Lab, name: &str, admin: bool) -> String
  {
  let user = lab.server.handle.kernel().registry().create_user(&NewUser
    {
    username: name.to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: admin,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("user");
  lab.server.handle.auth().set_password(&user, PASSWORD, None, 0).await.expect("password");
  let body = json!({ "username": name, "password": PASSWORD }).to_string();
  let hit = call(lab, "POST", "/api/v2/auth/login", None, &body).await;
  assert_eq!(hit.status, 200, "login of {name}: {}", hit.body);
  hit.body_json()["access_token"].as_str().expect("token").to_string()
  }

/// One raw HTTP/1.1 call over a fresh connection, with the content type the
/// method needs.
async fn call(lab: &Lab, method: &str, path: &str, token: Option<&str>, body: &str) -> Hit
  {
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let mut head = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n");
  if let Some(token) = token
    {
    head.push_str("Authorization: Bearer ");
    head.push_str(token);
    head.push_str("\r\n");
    }
  if method == "PATCH"
    {
    head.push_str(&format!("Content-Type: application/merge-patch+json\r\nContent-Length: {}\r\n", body.len()));
    }
  else if method == "POST" || method == "PUT"
    {
    head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len()));
    }
  head.push_str("Connection: close\r\n\r\n");
  stream.write_all(head.as_bytes()).await.expect("write");
  if !body.is_empty()
    {
    stream.write_all(body.as_bytes()).await.expect("body");
    }
  let mut raw = Vec::new();
  let _ = stream.read_to_end(&mut raw).await;
  let text = String::from_utf8_lossy(&raw);
  let (status, headers, body) = split(&text);
  Hit { status, headers, body: body.to_string() }
  }

/// Splits a raw response into status, lower-cased headers and body.
fn split(text: &str) -> (u16, Vec<(String, String)>, &str)
  {
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text, ""));
  let mut lines = head.split("\r\n");
  let status = lines.next().unwrap_or("").split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0);
  let headers = lines
    .filter_map(|line| line.split_once(':').map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string())))
    .collect();
  (status, headers, body)
  }

impl Hit
  {
  /// The body parsed as JSON, `null` when it is not JSON.
  fn body_json(&self) -> Value
    {
    serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

  /// The value of the header, `""` when it is absent.
  fn header(&self, name: &str) -> &str
    {
    self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or("")
    }
  }

/// The usernames of a user-list answer, in page order.
fn names(value: &Value) -> Vec<String>
  {
  value["items"].as_array().expect("items").iter().map(|item| item["username"].as_str().unwrap_or("").to_string()).collect()
  }

/// The vehicle ids of an admin vehicle-list answer, in page order.
fn vehicle_ids(value: &Value) -> Vec<String>
  {
  value["items"].as_array().expect("items").iter().map(|item| item["id"].as_str().unwrap_or("").to_string()).collect()
  }

/// Creates a vehicle through the API and returns the created row.
async fn make_vehicle(lab: &Lab, token: &str, id: &str, name: &str) -> Value
  {
  let hit = call(lab, "POST", "/api/v2/vehicles", Some(token), &json!({ "id": id, "name": name }).to_string()).await;
  assert_eq!(hit.status, 201, "create {id}: {}", hit.body);
  hit.body_json()
  }

/// The normal path of the user list: a page of two and a `total` that counts
/// every match, not the page.
#[tokio::test]
async fn users_list_offset_page_and_total()
  {
  users_list_offset_page_and_total_on(sqlite_lab(50).await).await;
  if let Some(lab) = mariadb_lab(50).await
    {
    users_list_offset_page_and_total_on(lab).await;
    }
  }

async fn users_list_offset_page_and_total_on(lab: Lab)
  {
  let admin = account(&lab, "pageadmin", true).await;
  account(&lab, "bravo", false).await;
  account(&lab, "alpha", false).await;
  let page = call(&lab, "GET", "/api/v2/users?offset=0&limit=2&sort=username&order=asc", Some(&admin), "").await;
  assert_eq!(page.status, 200, "{}", page.body);
  let body = page.body_json();
  // The bootstrap admin sorts before the accounts this test created.
  assert_eq!(names(&body), vec!["admin", "alpha"], "{}", page.body);
  assert_eq!(body["total"], 4, "total counts every match, not the page: {}", page.body);
  let rest = call(&lab, "GET", "/api/v2/users?offset=2&limit=100&sort=username&order=asc", Some(&admin), "").await;
  assert_eq!(names(&rest.body_json()), vec!["bravo", "pageadmin"], "{}", rest.body);
  assert_eq!(rest.body_json()["total"], 4, "{}", rest.body);
  close(lab).await;
  }

/// Each `filter` of `users.list`.
#[tokio::test]
async fn users_list_filters()
  {
  users_list_filters_on(sqlite_lab(50).await).await;
  if let Some(lab) = mariadb_lab(50).await
    {
    users_list_filters_on(lab).await;
    }
  }

async fn users_list_filters_on(lab: Lab)
  {
  let admin = account(&lab, "pageadmin", true).await;
  // `mailed` has an email, so `no_email` must not include it.
  let mailed = lab.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "mailed".to_string(),
    email: Some("mailed@example.test".to_string()),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("mailed user");
  let _ = mailed;
  let switched = lab.server.handle.kernel().registry().create_user(&NewUser
    {
    username: "switched".to_string(),
    email: None,
    email_verified: false,
    password_hash: None,
    must_change_password: false,
    disabled: true,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: unix_ms(),
    }).await.expect("disabled user");
  let _ = switched;
  // The unfiltered list is the normal path: every account is there.
  let all = call(&lab, "GET", "/api/v2/users?offset=0&limit=100", Some(&admin), "").await;
  assert_eq!(all.status, 200, "{}", all.body);
  assert!(all.body_json()["total"].as_i64().unwrap_or(0) >= 4, "{}", all.body);
  let admins = call(&lab, "GET", "/api/v2/users?offset=0&filter=admin", Some(&admin), "").await;
  let mut admin_names = names(&admins.body_json());
  admin_names.sort();
  assert_eq!(admin_names, vec!["admin", "pageadmin"], "{}", admins.body);
  let off = call(&lab, "GET", "/api/v2/users?offset=0&filter=disabled", Some(&admin), "").await;
  assert_eq!(names(&off.body_json()), vec!["switched"], "{}", off.body);
  // The bootstrap admin has no email, so it matches `no_email` too.
  let no_mail = call(&lab, "GET", "/api/v2/users?offset=0&filter=no_email", Some(&admin), "").await;
  let mut no_mail_names = names(&no_mail.body_json());
  no_mail_names.sort();
  assert!(no_mail_names.contains(&"admin".to_string()) && no_mail_names.contains(&"switched".to_string()), "{}", no_mail.body);
  assert!(!no_mail_names.contains(&"mailed".to_string()), "an account with an email matched no_email: {}", no_mail.body);
  close(lab).await;
  }

/// Each `sort` of `users.list`, both orders. Ties break on username.
#[tokio::test]
async fn users_list_sorts_both_orders()
  {
  users_list_sorts_both_orders_on(sqlite_lab(50).await).await;
  if let Some(lab) = mariadb_lab(50).await
    {
    users_list_sorts_both_orders_on(lab).await;
    }
  }

async fn users_list_sorts_both_orders_on(lab: Lab)
  {
  let admin = account(&lab, "pageadmin", true).await;
  account(&lab, "bravo", false).await;
  account(&lab, "alpha", false).await;
  let asc = call(&lab, "GET", "/api/v2/users?offset=0&limit=100&sort=username&order=asc", Some(&admin), "").await;
  assert_eq!(asc.status, 200, "{}", asc.body);
  assert_eq!(names(&asc.body_json()), vec!["admin", "alpha", "bravo", "pageadmin"], "{}", asc.body);
  for sort in ["username", "created", "last_login", "email"]
    {
    for order in ["asc", "desc"]
      {
      let hit = call(&lab, "GET", &format!("/api/v2/users?offset=0&limit=100&sort={sort}&order={order}"), Some(&admin), "").await;
      assert_eq!(hit.status, 200, "{sort} {order}: {}", hit.body);
      assert_eq!(hit.body_json()["total"], asc.body_json()["total"], "{sort} {order} changed the match");
      }
    }
  let desc = call(&lab, "GET", "/api/v2/users?offset=0&limit=100&sort=username&order=desc", Some(&admin), "").await;
  assert_eq!(names(&desc.body_json()), vec!["pageadmin", "bravo", "alpha", "admin"], "{}", desc.body);
  close(lab).await;
  }

/// `offset` and `cursor` together are `400` `validation`.
#[tokio::test]
async fn users_list_offset_and_cursor_conflict()
  {
  users_list_offset_and_cursor_conflict_on(sqlite_lab(50).await).await;
  if let Some(lab) = mariadb_lab(50).await
    {
    users_list_offset_and_cursor_conflict_on(lab).await;
    }
  }

async fn users_list_offset_and_cursor_conflict_on(lab: Lab)
  {
  let admin = account(&lab, "pageadmin", true).await;
  // The normal path answers first, so the refusal is of a working route.
  let ok = call(&lab, "GET", "/api/v2/users?offset=0", Some(&admin), "").await;
  assert_eq!(ok.status, 200, "{}", ok.body);
  let hit = call(&lab, "GET", "/api/v2/users?offset=0&cursor=abc", Some(&admin), "").await;
  assert_eq!(hit.status, 400, "{}", hit.body);
  let body = hit.body_json();
  assert_eq!(body["code"], "validation", "{}", hit.body);
  assert_eq!(body["errors"][0]["pointer"], "/params/offset", "{}", hit.body);
  close(lab).await;
  }

/// The vehicle list pages, filters, and sorts. `online` is the in-memory
/// connection state: a module attached over MP is online, one that is not is
/// offline. The MP attach token is 0; the filter proves the state.
#[tokio::test]
async fn admin_vehicles_offset_status_and_sort()
  {
  admin_vehicles_offset_status_and_sort_on(sqlite_lab(50).await).await;
  if let Some(lab) = mariadb_lab(50).await
    {
    admin_vehicles_offset_status_and_sort_on(lab).await;
    }
  }

async fn admin_vehicles_offset_status_and_sort_on(lab: Lab)
  {
  let admin = account(&lab, "pageadmin", true).await;
  let owner = account(&lab, "owner", false).await;
  make_vehicle(&lab, &owner, "CAR-A", "alpha").await;
  make_vehicle(&lab, &owner, "CAR-B", "bravo").await;
  make_vehicle(&lab, &owner, "CAR-C", "charlie").await;
  // CAR-A is connected. The MP path returns token 0; online is the filter.
  let _token = lab.server.handle.kernel().hubs().attach("owner", "CAR-A", UplinkKind::Mp, None, unix_ms());
  let page = call(&lab, "GET", "/api/v2/admin/vehicles?offset=0&limit=2&sort=id&order=asc", Some(&admin), "").await;
  assert_eq!(page.status, 200, "{}", page.body);
  assert_eq!(vehicle_ids(&page.body_json()), vec!["CAR-A", "CAR-B"], "{}", page.body);
  assert_eq!(page.body_json()["total"], 3, "total counts every vehicle: {}", page.body);
  let online = call(&lab, "GET", "/api/v2/admin/vehicles?offset=0&status=online", Some(&admin), "").await;
  assert_eq!(vehicle_ids(&online.body_json()), vec!["CAR-A"], "{}", online.body);
  assert_eq!(online.body_json()["total"], 1, "{}", online.body);
  let offline = call(&lab, "GET", "/api/v2/admin/vehicles?offset=0&status=offline", Some(&admin), "").await;
  let mut offline_ids = vehicle_ids(&offline.body_json());
  offline_ids.sort();
  assert_eq!(offline_ids, vec!["CAR-B", "CAR-C"], "{}", offline.body);
  assert_eq!(offline.body_json()["total"], 2, "{}", offline.body);
  for sort in ["id", "name", "owner", "last_seen"]
    {
    for order in ["asc", "desc"]
      {
      let hit = call(&lab, "GET", &format!("/api/v2/admin/vehicles?offset=0&limit=100&sort={sort}&order={order}"), Some(&admin), "").await;
      assert_eq!(hit.status, 200, "{sort} {order}: {}", hit.body);
      assert_eq!(hit.body_json()["total"], 3, "{sort} {order}");
      }
    }
  let desc = call(&lab, "GET", "/api/v2/admin/vehicles?offset=0&limit=100&sort=id&order=desc", Some(&admin), "").await;
  assert_eq!(vehicle_ids(&desc.body_json()), vec!["CAR-C", "CAR-B", "CAR-A"], "{}", desc.body);
  let both = call(&lab, "GET", "/api/v2/admin/vehicles?offset=0&cursor=abc", Some(&admin), "").await;
  assert_eq!(both.status, 400, "{}", both.body);
  assert_eq!(both.body_json()["errors"][0]["pointer"], "/params/offset", "{}", both.body);
  close(lab).await;
  }

/// At `api_keys_per_user` of 2, the third key and the third v1 token are
/// refused. The first two succeed, so the refusal follows a working path.
#[tokio::test]
async fn api_key_limit_on_create_and_v1_token()
  {
  api_key_limit_on(sqlite_lab(2).await).await;
  if let Some(lab) = mariadb_lab(2).await
    {
    api_key_limit_on(lab).await;
    }
  }

async fn api_key_limit_on(lab: Lab)
  {
  let token = account(&lab, "keyuser", false).await;
  let first = call(&lab, "POST", "/api/v2/me/keys", Some(&token), &json!({ "name": "one", "permissions": ["read"] }).to_string()).await;
  assert_eq!(first.status, 201, "first key: {}", first.body);
  let second = call(&lab, "POST", "/api/v2/me/keys", Some(&token), &json!({ "name": "two", "permissions": ["read"] }).to_string()).await;
  assert_eq!(second.status, 201, "second key: {}", second.body);
  let third = call(&lab, "POST", "/api/v2/me/keys", Some(&token), &json!({ "name": "three", "permissions": ["read"] }).to_string()).await;
  assert_eq!(third.status, 409, "third key: {}", third.body);
  assert_eq!(third.body_json()["code"], "limit_reached", "{}", third.body);
  assert_eq!(third.body_json()["detail"], "Too many API keys. Delete unused keys first.", "{}", third.body);
  // The v1 route counts the same keys, so it is already at the limit.
  let v1 = v1_token(&lab, "keyuser").await;
  assert_eq!(v1.status, 409, "prefixed: {}", v1.body);
  let bare = v1_call(&lab, "POST", &format!("/api/token?username=keyuser&password={PASSWORD}"), "").await;
  assert_eq!(bare.status, 409, "unprefixed: {}", bare.body);
  close(lab).await;
  }

/// A user under the limit can mint a v1 token, and the next one is refused.
#[tokio::test]
async fn v1_token_limit_after_two_tokens()
  {
  v1_token_limit_after_two_tokens_on(sqlite_lab(2).await).await;
  if let Some(lab) = mariadb_lab(2).await
    {
    v1_token_limit_after_two_tokens_on(lab).await;
    }
  }

async fn v1_token_limit_after_two_tokens_on(lab: Lab)
  {
  account(&lab, "tokenuser", false).await;
  let first = v1_token(&lab, "tokenuser").await;
  assert_eq!(first.status, 201, "first token: {}", first.body);
  let second = v1_call(&lab, "POST", &format!("/api/token?username=tokenuser&password={PASSWORD}"), "").await;
  assert_eq!(second.status, 201, "second token: {}", second.body);
  let third = v1_token(&lab, "tokenuser").await;
  assert_eq!(third.status, 409, "{}", third.body);
  assert_eq!(third.body, "Too many API keys. Delete unused keys first.\n");
  close(lab).await;
  }

/// The v1 token route with the JSON content type.
async fn v1_token(lab: &Lab, username: &str) -> Hit
  {
  v1_call(lab, "POST", &format!("/api/v1/token?username={username}&password={PASSWORD}"), "").await
  }

/// A raw v1 call over a fresh connection (no `Bearer` header handling).
async fn v1_call(lab: &Lab, method: &str, path: &str, body: &str) -> Hit
  {
  let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
  let head = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
  stream.write_all(head.as_bytes()).await.expect("write");
  if !body.is_empty()
    {
    stream.write_all(body.as_bytes()).await.expect("body");
    }
  let mut raw = Vec::new();
  let _ = stream.read_to_end(&mut raw).await;
  let text = String::from_utf8_lossy(&raw);
  let (status, headers, body) = split(&text);
  Hit { status, headers, body: body.to_string() }
  }

/// `HEAD /` and `HEAD` of an API GET route carry the GET status and headers
/// and an empty body.
#[tokio::test]
async fn head_matches_get_with_empty_body()
  {
  head_matches_get_with_empty_body_on(sqlite_lab(50).await).await;
  if let Some(lab) = mariadb_lab(50).await
    {
    head_matches_get_with_empty_body_on(lab).await;
    }
  }

async fn head_matches_get_with_empty_body_on(lab: Lab)
  {
  let admin = account(&lab, "pageadmin", true).await;
  let get_root = call(&lab, "GET", "/", None, "").await;
  let head_root = call(&lab, "HEAD", "/", None, "").await;
  assert_eq!(head_root.status, get_root.status, "HEAD / status");
  assert!(head_root.body.is_empty(), "HEAD / body is empty, got {:?}", head_root.body);
  assert_eq!(head_root.header("content-type"), get_root.header("content-type"));
  let get_api = call(&lab, "GET", "/api/v2/users?offset=0", Some(&admin), "").await;
  let head_api = call(&lab, "HEAD", "/api/v2/users?offset=0", Some(&admin), "").await;
  assert_eq!(head_api.status, get_api.status, "HEAD API status");
  assert!(head_api.body.is_empty(), "HEAD API body is empty, got {:?}", head_api.body);
  assert_eq!(head_api.header("content-type"), get_api.header("content-type"));
  close(lab).await;
  }

/// The lab on MariaDB, or `None` when no local MariaDB target is configured
/// (the environment variables or `config/local-mariadb.toml`).
async fn mariadb_lab(keys: u64) -> Option<Lab>
  {
  let target = mysql_target()?;
  let pool = admin_pool(&target).await;
  let name = db_name("paging");
  create_db(&pool, &name).await;
  let dir = scratch();
  let mut config = base_config(&dir);
  config.limits.api_keys_per_user = keys;
  config.core_db.backend = CoreBackend::Mysql;
  config.core_db.url = format!("mysql://{}@{}:{}/{}?ssl-mode=REQUIRED", encode(&target.user), target.host, target.port, name);
  config.core_db.password_file = target.password_file.clone();
  Some(start(config, Some((pool, name))).await)
  }

struct MysqlTarget
  {
  host: String,
  port: u16,
  user: String,
  password_file: String,
  database: String,
  }

/// Where the local MariaDB lives, read from the environment or
/// `config/local-mariadb.toml`; `None` when neither is present.
fn mysql_target() -> Option<MysqlTarget>
  {
  if let Ok(url) = std::env::var("OVMS_TEST_MYSQL_URL")
    {
    let password_file = std::env::var("OVMS_TEST_MYSQL_PASSWORD_FILE").ok()?;
    return parse_mysql_url(&url, password_file);
    }
  let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../config/local-mariadb.toml");
  if !path.is_file()
    {
    return None;
    }
  let text = std::fs::read_to_string(path).ok()?;
  let value: toml::Value = toml::from_str(&text).ok()?;
  let table = value.as_table()?;
  Some(MysqlTarget
    {
    host: table.get("host")?.as_str()?.to_string(),
    port: table.get("port")?.as_integer()? as u16,
    user: table.get("user")?.as_str()?.to_string(),
    password_file: workspace_password(table.get("password_file")?.as_str()?),
    database: table.get("database")?.as_str()?.to_string(),
    })
  }

/// A relative password-file path is read from the workspace root.
fn workspace_password(path: &str) -> String
  {
  let path = PathBuf::from(path);
  if path.is_absolute()
    {
    path.display().to_string()
    }
  else
    {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(path).display().to_string()
    }
  }

/// Percent-encodes everything but unreserved characters, for a URL user.
fn encode(value: &str) -> String
  {
  let mut out = String::new();
  for byte in value.bytes()
    {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
      {
      out.push(char::from(byte));
      }
    else
      {
      out.push_str(&format!("%{byte:02X}"));
      }
    }
  out
  }

/// Splits a `mysql://user@host:port/db` URL into its target.
fn parse_mysql_url(url: &str, password_file: String) -> Option<MysqlTarget>
  {
  let rest = url.strip_prefix("mysql://")?;
  let (authority, database) = rest.split_once('/')?;
  let (user, hostport) = authority.rsplit_once('@')?;
  let (host, port) = hostport.rsplit_once(':')?;
  Some(MysqlTarget
    {
    host: host.to_string(),
    port: port.parse().ok()?,
    user: user.to_string(),
    password_file,
    database: database.split(['?', '#']).next()?.to_string(),
    })
  }

/// A small admin pool over TLS, reading the password from the password file.
async fn admin_pool(target: &MysqlTarget) -> sqlx::MySqlPool
  {
  let password = std::fs::read_to_string(&target.password_file).expect("password file");
  let password = password.trim_end_matches(['\r', '\n']).to_string();
  let options = sqlx::mysql::MySqlConnectOptions::new()
    .host(&target.host)
    .port(target.port)
    .username(&target.user)
    .database(&target.database)
    .password(&password)
    .ssl_mode(sqlx::mysql::MySqlSslMode::Required);
  sqlx::mysql::MySqlPoolOptions::new().max_connections(2).connect_with(options).await.expect("mariadb connect")
  }

/// A unique, injection-safe database name for one lab.
fn db_name(label: &str) -> String
  {
  let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_millis();
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  format!("ovms_test_{label}_{stamp:x}_{n}_{}", std::process::id())
  }

/// Creates the utf8mb4, binary-collation database for one lab.
async fn create_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4 COLLATE utf8mb4_bin")).execute(pool).await.expect("create database");
  }
