// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §33.6: metric history sampling, `vehicle.metrics.history`, and no
//! location history.

use std::net::SocketAddr;
use std::path::
  {
  Path,
  PathBuf,
  };
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::time::Duration;

use ovms_core::
  {
  Change,
  LiveWrite,
  Source,
  };
use ovms_server_x::
  {
  test_start,
  vehicle_slot,
  Config,
  HistoryBackend,
  Running,
  };
use ovms_store::
  {
  unix_ms,
  HistoryFilter,
  NewHistory,
  NewUser,
  NewVehicle,
  };
use ovms_v2::
  {
  digest_b64,
  Channel,
  };
use serde_json::
  {
  json,
  Value,
  };
use tokio::io::
  {
  AsyncBufReadExt,
  AsyncReadExt,
  AsyncWriteExt,
  BufReader,
  };
use tokio::net::
  {
  tcp::
    {
    OwnedReadHalf,
    OwnedWriteHalf,
    },
  TcpStream,
  };
use tokio::time::
  {
  timeout,
  Instant,
  };

const ACCOUNT_PW: &str = "driver-pass-1";
const VEHICLE_PW: &str = "carpass12";
const METRICS: &str = "*-OVM-Metrics";

struct World
  {
  server: Running,
  dir: PathBuf,
  http: SocketAddr,
  mp: SocketAddr,
  }

fn scratch(label: &str) -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-metric-history-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

fn config(dir: &Path) -> Config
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
  config.limits.per_address_connections = 100;
  config.limits.per_address_per_second = 100;
  config.limits.pre_auth_per_listener = 100;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config.limits.grants_per_vehicle = 10;
  config.limits.grants_per_hour = 100;
  config.v2.allow_password_on_plaintext = true;
  config.history.backend = HistoryBackend::Sqlite;
  config.history.sample_minutes = 1;
  config.history.sample_metrics = vec!["v.b.soc".to_string(), "v.b.soh".to_string()];
  config
  }

async fn world(label: &str) -> World
  {
  world_with(label, |_| {}).await
  }

async fn world_with(label: &str, tweak: impl FnOnce(&mut Config)) -> World
  {
  let dir = scratch(label);
  let mut config = config(&dir);
  tweak(&mut config);
  let server = test_start(config).await.expect("start");
  let http = server.bound.http.expect("http");
  let mp = server.bound.mp.expect("mp");
  World { server, dir, http, mp }
  }

async fn finish(world: World)
  {
  assert_eq!(world.server.stop().await, 0);
  let _ = std::fs::remove_dir_all(world.dir);
  }

async fn add_user(world: &World, username: &str, admin: bool) -> i64
  {
  let user = world.server.handle.kernel().registry().create_user(&NewUser
    {
    username: username.to_string(),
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
  world.server.handle.auth().set_password(&user, ACCOUNT_PW, None, 0).await.expect("password");
  user.id
  }

async fn add_vehicle(world: &World, id: &str, owner: i64)
  {
  add_vehicle_at(world, id, owner, unix_ms()).await;
  }

async fn add_vehicle_at(world: &World, id: &str, owner: i64, created_at: i64)
  {
  let (nonce, ciphertext) = world.server.handle.auth().seal_vehicle_password(id, VEHICLE_PW).expect("seal");
  world.server.handle.kernel().registry().create_vehicle(&NewVehicle
    {
    vehicle_id: id.to_string(),
    owner_id: owner,
    name: None,
    password_nonce: nonce.to_vec(),
    password_ciphertext: ciphertext,
    is_public: false,
    disabled: false,
    created_at,
    phone: String::new(),
    }).await.expect("vehicle");
  }

fn jwt(world: &World, username: &str) -> String
  {
  world.server.handle.auth().issue_jwt(username, "read").expect("jwt").expose().to_string()
  }

async fn api(addr: SocketAddr, method: &str, path: &str, token: Option<&str>, body: Option<&str>) -> (u16, String)
  {
  let mut stream = TcpStream::connect(addr).await.expect("http");
  let mut request = format!("{method} {path} HTTP/1.1\r\nHost: ovms.test\r\nConnection: close\r\n");
  if let Some(token) = token
    {
    request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
  if let Some(body) = body
    {
    request.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
    }
  else
    {
    request.push_str("\r\n");
    }
  stream.write_all(request.as_bytes()).await.expect("write");
  let mut raw = Vec::new();
  timeout(Duration::from_secs(10), stream.read_to_end(&mut raw)).await.expect("time").expect("read");
  let text = String::from_utf8_lossy(&raw).into_owned();
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
  let status = head.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0);
  (status, body.to_string())
  }

fn body_of(text: &str) -> Value
  {
  serde_json::from_str(text).unwrap_or(Value::Null)
  }

fn rfc3339(ms: i64) -> String
  {
  let secs = ms.div_euclid(1000);
  let days = secs.div_euclid(86_400);
  let z = days + 719_468;
  let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let d = doy - (153 * mp + 2) / 5 + 1;
  let m = if mp < 10 { mp + 3 } else { mp - 9 };
  let year = if m <= 2 { y + 1 } else { y };
  let month = m as i64;
  let day = d as i64;
  let time = secs.rem_euclid(86_400);
  format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", time / 3600, time % 3600 / 60, time % 60)
  }

fn apply_metric(world: &World, vehicle: &str, path: &str, value: &str)
  {
  world.server.handle.kernel().apply(Change::Metric
    {
    username: "driver".to_string(),
    vehicle: vehicle.to_string(),
    path: path.to_string(),
    value: value.to_string(),
    source: Source::Mp,
    updated: unix_ms(),
    }).expect("metric");
  }

fn due_stamp(vehicle: &str, minutes: u64, after_ms: i64) -> i64
  {
  let interval = minutes.saturating_mul(60);
  let slot = vehicle_slot(vehicle, interval);
  let mut secs = after_ms.div_euclid(1000);
  while u64::try_from(secs.rem_euclid(i64::try_from(interval).unwrap_or(1))).unwrap_or(0) != slot
    {
    secs += 1;
    }
  secs.saturating_mul(1000)
  }

async fn history_at(world: &World, vehicle: &str, stamp: i64) -> Vec<ovms_store::HistoryRecord>
  {
  world.server.handle.kernel().history().query(&HistoryFilter
    {
    vehicle_id: vehicle.to_string(),
    record_type: Some(METRICS.to_string()),
    from: Some(stamp),
    to: Some(stamp),
    now: unix_ms().saturating_add(86_400_000),
    limit: 10,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("history")
  }

async fn wait_stamp(world: &World, vehicle: &str, stamp: i64) -> Vec<ovms_store::HistoryRecord>
  {
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let rows = history_at(world, vehicle, stamp).await;
    if !rows.is_empty()
      {
      return rows;
      }
    assert!(Instant::now() < deadline, "no {METRICS} row at {stamp}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

async fn wait_type(world: &World, vehicle: &str, record_type: &str) -> Vec<ovms_store::HistoryRecord>
  {
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let rows = world.server.handle.kernel().history().query(&HistoryFilter
      {
      vehicle_id: vehicle.to_string(),
      record_type: Some(record_type.to_string()),
      from: None,
      to: None,
      now: unix_ms(),
      limit: 100,
      after: None,
      data_contains: None,
      data_letter: None,
      since: None,
      }).await.expect("history");
    if !rows.is_empty()
      {
      return rows;
      }
    assert!(Instant::now() < deadline, "no {record_type} row");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  }

async fn put_sample(world: &World, vehicle: &str, stamp: i64, data: &str)
  {
  world.server.handle.kernel().record_history(&NewHistory
    {
    vehicle_id: vehicle.to_string(),
    record_type: METRICS.to_string(),
    record_number: 0,
    timestamp: stamp,
    lifetime: 86_400 * 90,
    expires_at: stamp.saturating_add(86_400_000 * 90),
    data: data.to_string(),
    subtype: None,
    }).await.expect("sample");
  }

struct Link
  {
  read: BufReader<OwnedReadHalf>,
  write: OwnedWriteHalf,
  channel: Option<Channel>,
  }

async fn connect(addr: SocketAddr) -> Link
  {
  let stream = TcpStream::connect(addr).await.expect("connect");
  stream.set_nodelay(true).unwrap();
  let (read, write) = stream.into_split();
  Link
    {
    read: BufReader::new(read),
    write,
    channel: None,
    }
  }

impl Link
  {
  async fn send(&mut self, bytes: &[u8])
    {
    self.write.write_all(bytes).await.expect("write");
    }

  async fn say(&mut self, code: u8, payload: &[u8])
    {
    let bytes = self.channel.as_mut().expect("channel").encode(code, payload).expect("encode");
    self.send(&bytes).await;
    }

  async fn line(&mut self) -> Option<Vec<u8>>
    {
    let mut buf = Vec::new();
    match timeout(Duration::from_secs(3), self.read.read_until(b'\n', &mut buf)).await
      {
      Ok(Ok(0)) => None,
      Ok(Ok(_)) => Some(buf),
      Ok(Err(err)) => panic!("read: {err}"),
      Err(_) => panic!("read timeout"),
      }
    }

  /// One decrypted frame: `(code, payload)`.
  async fn frame(&mut self) -> (u8, String)
    {
    let raw = self.line().await.expect("frame");
    let frame = self.channel.as_mut().expect("channel").decode(&raw).expect("decode");
    (frame.code, String::from_utf8_lossy(&frame.payload).into_owned())
    }
  }

async fn scheme0(addr: SocketAddr, vehicle: &str) -> Link
  {
  let mut link = connect(addr).await;
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("t{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = digest_b64(VEHICLE_PW, &token).expect("digest");
  let line = format!("MP-C 0 {token} {digest} {vehicle}\r\n");
  link.send(line.as_bytes()).await;
  let welcome = link.line().await.expect("welcome");
  let text = String::from_utf8_lossy(&welcome);
  let mut parts = text.split_whitespace();
  assert_eq!(parts.next(), Some("MP-S"));
  assert_eq!(parts.next(), Some("0"));
  let server_token = parts.next().expect("server token").to_string();
  link.channel = Some(Channel::encrypted(VEHICLE_PW, &server_token, &token).expect("channel"));
  assert_eq!(link.frame().await.0, b'Z');
  link
  }

fn grant_body(grantee: &str) -> String
  {
  let at = unix_ms() + 3_600_000 + 5_000;
  json!({"grantee": grantee, "perms": "read", "expires_at": rfc3339(at)}).to_string()
  }

/// SPEC §33.6: three sampler steps write every listed metric, then only
/// the one that changed, then nothing.
#[tokio::test]
async fn sampler_writes_changed_values_only()
  {
  let world = world("changed").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  apply_metric(&world, "DEMO", "v/b/soc", "80");
  apply_metric(&world, "DEMO", "v/b/soh", "90");
  let t0 = due_stamp("DEMO", 1, unix_ms());
  world.server.handle.sample_metrics_step(t0);
  let first = wait_stamp(&world, "DEMO", t0).await;
  let data: Value = serde_json::from_str(&first[0].data).expect("json");
  assert_eq!(data["v.b.soc"], json!("80"), "{}", first[0].data);
  assert_eq!(data["v.b.soh"], json!("90"), "{}", first[0].data);
  apply_metric(&world, "DEMO", "v/b/soc", "81");
  let t1 = t0 + 60_000;
  world.server.handle.sample_metrics_step(t1);
  let second = wait_stamp(&world, "DEMO", t1).await;
  let data: Value = serde_json::from_str(&second[0].data).expect("json");
  assert_eq!(data["v.b.soc"], json!("81"), "{}", second[0].data);
  assert!(data.get("v.b.soh").is_none(), "unchanged soh is left out: {}", second[0].data);
  let t2 = t1 + 60_000;
  world.server.handle.sample_metrics_step(t2);
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(history_at(&world, "DEMO", t2).await.is_empty(), "nothing written when no value changed");
  finish(world).await;
  }

/// SPEC §33.6: stale values and a vehicle with no fresh metrics write
/// nothing. A live car writes, which is the normal path.
#[tokio::test]
async fn sampler_skips_stale_values_and_offline_cars()
  {
  let world = world("stale").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  add_vehicle(&world, "PARK", owner).await;
  apply_metric(&world, "DEMO", "v/b/soc", "70");
  apply_metric(&world, "DEMO", "v/b/soh", "91");
  apply_metric(&world, "PARK", "v/b/soc", "50");
  apply_metric(&world, "PARK", "v/b/soh", "80");
  world.server.handle.kernel().live().mark_stale("driver", "PARK");
  let t_live = due_stamp("DEMO", 1, unix_ms());
  world.server.handle.sample_metrics_step(t_live);
  let live = wait_stamp(&world, "DEMO", t_live).await;
  assert!(!live.is_empty(), "the live car writes");
  let t_park = due_stamp("PARK", 1, unix_ms());
  world.server.handle.sample_metrics_step(t_park);
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(history_at(&world, "PARK", t_park).await.is_empty(), "an offline car writes nothing");
  world.server.handle.kernel().live().mark_stale("driver", "DEMO");
  apply_metric(&world, "DEMO", "v/b/soc", "71");
  world.server.handle.kernel().live().mark_stale("driver", "DEMO");
  let t_stale = t_live + 60_000;
  world.server.handle.sample_metrics_step(t_stale);
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(history_at(&world, "DEMO", t_stale).await.is_empty(), "stale values are not written");
  finish(world).await;
  }

/// SPEC §33.6: 10,000 vehicle ids spread over the interval; no step holds
/// more than 1.5 times the mean.
#[test]
fn sampler_spreads_cars_over_the_interval()
  {
  let interval = 15 * 60;
  let mut counts = vec![0u64; interval as usize];
  for n in 0..10_000
    {
    let id = format!("CAR{n:05}");
    let slot = vehicle_slot(&id, interval);
    counts[slot as usize] += 1;
    }
  let mean = 10_000.0 / (interval as f64);
  let cap = mean * 1.5;
  for (slot, count) in counts.iter().enumerate()
    {
    assert!(*count as f64 <= cap, "slot {slot} holds {count}, mean {mean}");
    }
  assert!(counts.iter().any(|count| *count > 0), "the hash placed cars");
  }

async fn series_scenario(world: &World)
  {
  let owner = add_user(world, "driver", false).await;
  let start = unix_ms() - unix_ms().rem_euclid(1000) - 6 * 86_400_000;
  add_vehicle_at(world, "DEMO", owner, start - 1000).await;
  put_sample(world, "DEMO", start, r#"{"v.b.soc":"80","v.b.soh":"90"}"#).await;
  put_sample(world, "DEMO", start + 3 * 86_400_000, r#"{"v.b.soc":"75"}"#).await;
  put_sample(world, "DEMO", start + 6 * 86_400_000, r#"{"v.b.soc":"70","v.b.soh":"89"}"#).await;
  let token = jwt(world, "driver");
  let from = rfc3339(start);
  let to = rfc3339(start + 7 * 86_400_000);
  let (status, body) = api(world.http, "GET", &format!("/api/v2/vehicles/DEMO/metrics/history?names=v.b.soc,v.b.soh&from={from}&to={to}"), Some(&token), None).await;
  assert_eq!(status, 200, "{body}");
  let body = body_of(&body);
  let series = body["series"].as_array().expect("series");
  assert_eq!(series.len(), 2, "{body}");
  assert_eq!(series[0]["name"], json!("v.b.soc"));
  assert_eq!(series[1]["name"], json!("v.b.soh"));
  let soc = series[0]["points"].as_array().expect("soc");
  assert_eq!(soc.len(), 3, "{body}");
  assert_eq!(soc[0][1].as_f64(), Some(80.0));
  assert_eq!(soc[1][1].as_f64(), Some(75.0));
  assert_eq!(soc[2][1].as_f64(), Some(70.0));
  let soh = series[1]["points"].as_array().expect("soh");
  assert_eq!(soh.len(), 2, "{body}");
  assert_eq!(soh[0][1].as_f64(), Some(90.0));
  assert_eq!(soh[1][1].as_f64(), Some(89.0));
  }

/// SPEC §33.6: two names over a week, on SQLite and on MariaDB.
#[tokio::test]
async fn metric_history_returns_series()
  {
  let world = world("series-sqlite").await;
  series_scenario(&world).await;
  finish(world).await;
  series_mysql().await;
  }

async fn series_mysql()
  {
  let Some(target) = mysql_target()
    else
    {
    if mysql_required()
      {
      panic!("OVMS_TEST_MYSQL_REQUIRED=1 but no MariaDB target");
      }
    eprintln!("metric-history: MariaDB half skipped (no config/local-mariadb.toml and no OVMS_TEST_MYSQL_URL)");
    return;
    };
  let gate = mysql_gate().lock().await;
  let admin = admin_pool(&target).await;
  let name = db_name("metricseries");
  create_db(&admin, &name).await;
  let world = world_with("series-mysql", |config|
    {
    config.history.backend = HistoryBackend::Mysql;
    config.history.url = format!("mysql://{}@{}:{}/{}?ssl-mode=REQUIRED", encode(&target.user), target.host, target.port, name);
    config.history.password_file = target.password_file.clone();
    }).await;
  series_scenario(&world).await;
  finish(world).await;
  drop_db(&admin, &name).await;
  drop(gate);
  }

/// SPEC §33.6: 10,000 points thin to 100 and keep the peaks.
#[tokio::test]
async fn metric_history_thinning_keeps_the_peaks()
  {
  let world = world("thin").await;
  let owner = add_user(&world, "driver", false).await;
  let start = unix_ms() - unix_ms().rem_euclid(1000) - 10_000_000;
  add_vehicle_at(&world, "DEMO", owner, start - 1000).await;
  let mut batch = Vec::new();
  for n in 0..10_000
    {
    let value = if n == 1234
      {
      999
      }
    else if n == 8765
      {
      1
      }
    else
      {
      100 + (n % 7)
      };
    batch.push(NewHistory
      {
      vehicle_id: "DEMO".to_string(),
      record_type: METRICS.to_string(),
      record_number: 0,
      timestamp: start + n * 1000,
      lifetime: 86_400 * 90,
      expires_at: start + n * 1000 + 86_400_000 * 90,
      data: format!("{{\"v.b.soc\":\"{value}\"}}"),
      subtype: None,
      });
    if batch.len() == 500
      {
      world.server.handle.kernel().history().append_batch(&batch).await.expect("batch");
      batch.clear();
      }
    }
  if !batch.is_empty()
    {
    world.server.handle.kernel().history().append_batch(&batch).await.expect("batch");
    }
  let token = jwt(&world, "driver");
  let from = rfc3339(start);
  let to = rfc3339(start + 10_000_000);
  let (status, body) = api(world.http, "GET", &format!("/api/v2/vehicles/DEMO/metrics/history?names=v.b.soc&from={from}&to={to}&max_points=100"), Some(&token), None).await;
  assert_eq!(status, 200, "{body}");
  let body = body_of(&body);
  let points = body["series"][0]["points"].as_array().expect("points");
  assert!(points.len() <= 100, "thinned to at most 100: {}", points.len());
  assert!(points.len() >= 2, "the series is not empty");
  let values: Vec<f64> = points.iter().filter_map(|point| point[1].as_f64()).collect();
  assert!(values.iter().any(|value| (*value - 999.0).abs() < f64::EPSILON), "the peak 999 survives: {values:?}");
  assert!(values.iter().any(|value| (*value - 1.0).abs() < f64::EPSILON), "the trough 1 survives: {values:?}");
  finish(world).await;
  }

/// SPEC §33.6: owner, grantee with a log entry, stranger, API key without
/// `read`.
#[tokio::test]
async fn metric_history_access()
  {
  let world = world("access").await;
  let owner = add_user(&world, "driver", false).await;
  add_user(&world, "reader", false).await;
  add_user(&world, "stranger", false).await;
  let start = unix_ms() - unix_ms().rem_euclid(1000) - 60_000;
  add_vehicle_at(&world, "DEMO", owner, start - 1000).await;
  put_sample(&world, "DEMO", start, r#"{"v.b.soc":"80"}"#).await;
  let path = "/api/v2/vehicles/DEMO/metrics/history?names=v.b.soc";
  let (status, body) = api(world.http, "GET", path, Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "the owner reads: {body}");
  assert_eq!(body_of(&body)["series"][0]["points"].as_array().map(Vec::len), Some(1), "{body}");
  let (status, grant) = api(world.http, "POST", "/api/v2/vehicles/DEMO/grants", Some(&jwt(&world, "driver")), Some(&grant_body("reader"))).await;
  assert_eq!(status, 201, "{grant}");
  let (status, body) = api(world.http, "GET", path, Some(&jwt(&world, "reader")), None).await;
  assert_eq!(status, 200, "the grantee reads: {body}");
  world.server.handle.kernel().access_log().flush().await;
  let (status, access) = api(world.http, "GET", "/api/v2/vehicles/DEMO/access", Some(&jwt(&world, "driver")), None).await;
  assert_eq!(status, 200, "{access}");
  let access = body_of(&access);
  let views: Vec<&Value> = access["items"].as_array().expect("items").iter().filter(|row| row["kind"] == "view").collect();
  assert!(views.iter().any(|row| row["actor"] == json!("reader") && row["detail"].as_str().is_some_and(|detail| detail.contains("history"))), "{access}");
  let (status, body) = api(world.http, "GET", path, Some(&jwt(&world, "stranger")), None).await;
  assert_eq!(status, 404, "a stranger: {body}");
  let owner_id = world.server.handle.kernel().registry().user("driver").expect("driver").id;
  let (_, key) = world.server.handle.auth().create_api_key(owner_id, "mqtt-only", &["mqtt".to_string()]).await.expect("key");
  let (status, body) = api(world.http, "GET", path, Some(key.expose()), None).await;
  assert_eq!(status, 403, "an API key without read: {body}");
  finish(world).await;
  }

/// SPEC §33.6, §7.5: rows before the current vehicle row's `created_at`
/// are not read.
#[tokio::test]
async fn metric_history_respects_the_vehicle_floor()
  {
  let world = world("floor").await;
  let owner = add_user(&world, "driver", false).await;
  let created = unix_ms() - unix_ms().rem_euclid(1000) - 60_000;
  add_vehicle_at(&world, "DEMO", owner, created).await;
  put_sample(&world, "DEMO", created - 86_400_000, r#"{"v.b.soc":"10"}"#).await;
  put_sample(&world, "DEMO", created + 1000, r#"{"v.b.soc":"80"}"#).await;
  let token = jwt(&world, "driver");
  let from = rfc3339(created - 2 * 86_400_000);
  let to = rfc3339(created + 86_400_000);
  let (status, body) = api(world.http, "GET", &format!("/api/v2/vehicles/DEMO/metrics/history?names=v.b.soc&from={from}&to={to}"), Some(&token), None).await;
  assert_eq!(status, 200, "{body}");
  let points = body_of(&body)["series"][0]["points"].as_array().cloned().unwrap_or_default();
  assert_eq!(points.len(), 1, "only the row at or after created_at: {body}");
  assert_eq!(points[0][1].as_f64(), Some(80.0), "{body}");
  finish(world).await;
  }

/// SPEC §33.6: the message log stores `D` and not `L`; the live position
/// still updates.
#[tokio::test]
async fn message_log_has_no_location_record()
  {
  let world = world("nolog").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  let mut module = scheme0(world.mp, "DEMO").await;
  module.say(b'D', b"12,3600,80,100").await;
  module.say(b'L', b"22.3,114.1,90,10,1,0,0,0").await;
  let d_rows = wait_type(&world, "DEMO", "D").await;
  assert_eq!(d_rows[0].record_type, "D");
  tokio::time::sleep(Duration::from_millis(200)).await;
  let l_rows = world.server.handle.kernel().history().query(&HistoryFilter
    {
    vehicle_id: "DEMO".to_string(),
    record_type: Some("L".to_string()),
    from: None,
    to: None,
    now: unix_ms().saturating_add(86_400_000),
    limit: 10,
    after: None,
    data_contains: None,
    data_letter: None,
    since: None,
    }).await.expect("history");
  assert!(l_rows.is_empty(), "L is not stored: {l_rows:?}");
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    let found = world.server.handle.kernel().live().metrics("driver", "DEMO").into_iter().any(|item|
      {
      let LiveWrite::Metric(entry) = item.entry
      else
        {
        return false;
        };
      item.topic.ends_with("/metric/v/p/latitude") && entry.value.starts_with("22.3")
      });
    if found
      {
      break;
      }
    assert!(Instant::now() < deadline, "live latitude did not update");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  finish(world).await;
  }

/// SPEC §33.6: a module `*-LOG-Trip` record with a position is still stored.
#[tokio::test]
async fn module_trip_log_is_still_stored()
  {
  let world = world("trip").await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  let mut module = scheme0(world.mp, "DEMO").await;
  module.say(b'H', b"*-LOG-Trip,1,86400,22.3,114.1,10").await;
  let rows = wait_type(&world, "DEMO", "*-LOG-Trip").await;
  assert_eq!(rows[0].data, "22.3,114.1,10");
  finish(world).await;
  }

/// SPEC §33.6: bad input is `400` `validation` with a pointer — `from` not
/// before `to`, no names, nine names, a `max_points` outside 2 to 5000.
#[tokio::test]
async fn metric_history_bad_input_has_a_pointer()
  {
  let world = world("bad-input").await;
  let owner = add_user(&world, "driver", false).await;
  let start = unix_ms() - unix_ms().rem_euclid(1000) - 60_000;
  add_vehicle_at(&world, "DEMO", owner, start - 1000).await;
  put_sample(&world, "DEMO", start, r#"{"v.b.soc":"80"}"#).await;
  let token = jwt(&world, "driver");
  let from = rfc3339(start);
  let to = rfc3339(start + 60_000);
  // The normal path first: one name answers one series.
  let (status, body) = api(world.http, "GET", &format!("/api/v2/vehicles/DEMO/metrics/history?names=v.b.soc&from={from}&to={to}"), Some(&token), None).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body_of(&body)["series"][0]["points"].as_array().map(Vec::len), Some(1), "{body}");
  for (query, pointer) in
    [
    (format!("names=v.b.soc&from={to}&to={from}"), "/params/from"),
    ("names=".to_string(), "/params/names"),
    ("names=v.b.soc,v.b.soh,v.b.temp,v.b.range.est,v.b.12v.voltage,v.p.odometer,v.e.on,v.c.state,v.c.power".to_string(), "/params/names"),
    ("names=v.b.soc&max_points=1".to_string(), "/params/max_points"),
    ("names=v.b.soc&max_points=5001".to_string(), "/params/max_points"),
    ]
    {
    let (status, body) = api(world.http, "GET", &format!("/api/v2/vehicles/DEMO/metrics/history?{query}"), Some(&token), None).await;
    assert_eq!(status, 400, "{query}: {body}");
    let body = body_of(&body);
    assert_eq!(body["code"], json!("validation"), "{query}: {body}");
    assert_eq!(body["errors"][0]["pointer"], json!(pointer), "{query}: {body}");
    }
  finish(world).await;
  }

/// SPEC §33.6: with no history backend every requested name has an empty
/// series, and `app.metric_history` is false.
#[tokio::test]
async fn metric_history_is_empty_without_a_backend()
  {
  let world = world_with("no-backend", |config|
    {
    config.history.backend = HistoryBackend::None;
    }).await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  let token = jwt(&world, "driver");
  let (status, body) = api(world.http, "GET", "/api/v2/vehicles/DEMO/metrics/history?names=v.b.soc", Some(&token), None).await;
  assert_eq!(status, 200, "{body}");
  let body = body_of(&body);
  assert_eq!(body["series"][0]["name"], json!("v.b.soc"), "{body}");
  assert_eq!(body["series"][0]["points"], json!([]), "{body}");
  let (status, body) = api(world.http, "GET", "/api/v2", Some(&token), None).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body_of(&body)["app"]["metric_history"], json!(false), "{body}");
  // The flag follows a reload: a backend and the interval turn it on, and
  // the interval off turns it back off.
  world.server.handle.set_config(config(&world.dir));
  let (status, body) = api(world.http, "GET", "/api/v2", Some(&token), None).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body_of(&body)["app"]["metric_history"], json!(true), "{body}");
  world.server.handle.set_config({ let mut c = config(&world.dir); c.history.sample_minutes = 0; c });
  let (status, body) = api(world.http, "GET", "/api/v2", Some(&token), None).await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body_of(&body)["app"]["metric_history"], json!(false), "{body}");
  finish(world).await;
  }

/// SPEC §33.6, §16: any signed-in user reads the series of the public
/// demo car.
#[tokio::test]
async fn metric_history_of_the_public_demo_car()
  {
  let world = world_with("demo", |config|
    {
    config.democar.enabled = true;
    config.democar.public = true;
    }).await;
  let deadline = Instant::now() + Duration::from_secs(5);
  loop
    {
    if world.server.handle.kernel().registry().vehicle("DEMO").is_some()
      {
      break;
      }
    assert!(Instant::now() < deadline, "the demo car did not start");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  // The sample goes in after the demo car exists: rows before the
  // vehicle row's `created_at` are not read (SPEC §7.5). The stamp keeps
  // its milliseconds so it cannot land before `created_at` by truncation.
  let start = unix_ms();
  put_sample(&world, "DEMO", start, r#"{"v.b.soc":"80"}"#).await;
  let rows = history_at(&world, "DEMO", start).await;
  assert!(!rows.is_empty(), "put_sample stored nothing at {start}");
  add_user(&world, "visitor", false).await;
  let token = jwt(&world, "visitor");
  let from = rfc3339(start - 2000);
  let to = rfc3339(start + 60_000);
  let (status, body) = api(world.http, "GET", &format!("/api/v2/vehicles/DEMO/metrics/history?names=v.b.soc&from={from}&to={to}"), Some(&token), None).await;
  assert_eq!(status, 200, "a signed-in visitor reads the public demo car: {body}");
  assert_eq!(body_of(&body)["series"][0]["points"].as_array().map(Vec::len), Some(1), "{body}");
  assert_eq!(body_of(&body)["series"][0]["points"][0][1].as_f64(), Some(80.0), "{body}");
  finish(world).await;
  }

/// SPEC §33.6: a sampled record's lifetime and expiry follow
/// `sample_days`.
#[tokio::test]
async fn sample_days_sets_the_expiry()
  {
  let world = world_with("expiry", |config|
    {
    config.history.sample_days = 2;
    }).await;
  let owner = add_user(&world, "driver", false).await;
  add_vehicle(&world, "DEMO", owner).await;
  apply_metric(&world, "DEMO", "v/b/soc", "80");
  let stamp = due_stamp("DEMO", 1, unix_ms());
  world.server.handle.sample_metrics_step(stamp);
  let rows = wait_stamp(&world, "DEMO", stamp).await;
  assert_eq!(rows[0].lifetime, 2 * 86_400, "{}", rows[0].data);
  assert_eq!(rows[0].expires_at, stamp + 2 * 86_400_000, "{}", rows[0].data);
  finish(world).await;
  }

fn mysql_gate() -> &'static tokio::sync::Mutex<()>
  {
  static GATE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
  GATE.get_or_init(|| tokio::sync::Mutex::new(()))
  }

fn mysql_required() -> bool
  {
  std::env::var("OVMS_TEST_MYSQL_REQUIRED").ok().as_deref() == Some("1") || std::env::var("OVMS_REQUIRE_MYSQL").ok().as_deref() == Some("1")
  }

struct MysqlTarget
  {
  host: String,
  port: u16,
  user: String,
  password_file: String,
  #[allow(dead_code)]
  database: String,
  }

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
    port: u16::try_from(table.get("port")?.as_integer()?).ok()?,
    user: table.get("user")?.as_str()?.to_string(),
    password_file: resolve_password(table.get("password_file")?.as_str()?),
    database: table.get("database")?.as_str()?.to_string(),
    })
  }

fn resolve_password(path: &str) -> String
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

fn parse_mysql_url(url: &str, password_file: String) -> Option<MysqlTarget>
  {
  let rest = url.strip_prefix("mysql://")?;
  let (authority, database) = rest.split_once('/')?;
  let database = database.split(['?', '#']).next()?.to_string();
  let (user, hostport) = authority.rsplit_once('@')?;
  if user.contains(':')
    {
    return None;
    }
  let (host, port) = hostport.rsplit_once(':')?;
  Some(MysqlTarget
    {
    host: host.to_string(),
    port: port.parse().ok()?,
    user: user.to_string(),
    password_file,
    database,
    })
  }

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

async fn admin_pool(target: &MysqlTarget) -> sqlx::MySqlPool
  {
  let password = std::fs::read_to_string(&target.password_file).expect("password file");
  let password = password.trim_end_matches(['\r', '\n']).to_string();
  let options = sqlx::mysql::MySqlConnectOptions::new().host(&target.host).port(target.port).username(&target.user).database(&target.database).password(&password).ssl_mode(sqlx::mysql::MySqlSslMode::Required);
  sqlx::mysql::MySqlPoolOptions::new().max_connections(2).connect_with(options).await.expect("mariadb connect")
  }

fn db_name(label: &str) -> String
  {
  let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_millis();
  format!("ovms_test_{label}_{stamp:x}_{}", std::process::id())
  }

async fn create_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4 COLLATE utf8mb4_bin")).execute(pool).await.expect("create database");
  }

async fn drop_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("DROP DATABASE IF EXISTS {name}")).execute(pool).await.expect("drop database");
  }
