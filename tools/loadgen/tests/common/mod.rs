// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Shared helpers for the loadgen tests: a real server on free ports, a
//! scenario file, and the state/out directories. Not every test binary
//! uses every helper.
#![allow(dead_code)]

use ovms_server_x::
  {
  Config,
  Running,
  test_start,
  };
use std::
  {
  path::
    {
    Path,
    PathBuf,
    },
  sync::atomic::
    {
    AtomicU64,
    Ordering,
    },
  };

pub struct World
  {
  pub server: Running,
  pub dir: PathBuf,
  pub mp: std::net::SocketAddr,
  pub mqtt: std::net::SocketAddr,
  pub http: std::net::SocketAddr,
  }

static NEXT: AtomicU64 = AtomicU64::new(1);

pub fn scratch(label: &str) -> PathBuf
  {
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-loadgen-{label}-{}-{}", std::process::id(), n));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

impl World
  {
  /// A real server: MP, MQTT and HTTP on free loopback ports, the limits
  /// a load run needs, loopback exempt from the per-address caps.
  pub async fn start(label: &str) -> World
    {
    Self::start_with(label, |_| ()).await
    }

  pub async fn start_with(label: &str, tweak: impl FnOnce(&mut Config)) -> World
    {
    let ports = pick_free_ports(3);
    start_fixed(label, &ports, tweak).await
    }

  /// The password file the server wrote at first boot.
  pub fn initial_admin_password(&self) -> String
    {
    std::fs::read_to_string(self.dir.join("initial-admin-password")).expect("initial-admin-password").trim().to_string()
    }

  pub fn password_file(&self) -> PathBuf
    {
    self.dir.join("initial-admin-password")
    }

  pub async fn finish(self)
    {
    assert_eq!(self.server.stop().await, 0);
    let _ = std::fs::remove_dir_all(&self.dir);
    }
  }

/// `count` free loopback ports, picked by binding and releasing.
pub fn pick_free_ports(count: u32) -> Vec<u16>
  {
  let mut ports = Vec::new();
  for _ in 0..count
    {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("free port");
    ports.push(listener.local_addr().expect("addr").port());
    }
  ports
  }

/// A real server on given fixed ports (MP, MQTT, HTTP), for tests that
/// restart the server on the same addresses.
pub async fn start_fixed(label: &str, ports: &[u16], tweak: impl FnOnce(&mut Config)) -> World
  {
  let dir = scratch(label);
  let mut config = Config::default();
  config.server.data_dir = dir.display().to_string();
  config.v2.listen = format!("127.0.0.1:{}", ports[0]);
  config.v2.tls_listen.clear();
  config.mqtt.listen = format!("127.0.0.1:{}", ports[1]);
  config.mqtt.tls_listen.clear();
  config.http.listen = format!("127.0.0.1:{}", ports[2]);
  config.http.tls_listen.clear();
  config.tls.chain_file.clear();
  config.tls.key_file.clear();
  config.limits.mp_connections = 2000;
  config.limits.mqtt_connections = 2000;
  config.limits.http_connections = 2000;
  config.limits.ws_connections = 2000;
  config.limits.per_address_connections = 2000;
  config.limits.per_address_per_second = 5000;
  config.limits.pre_auth_per_listener = 2000;
  config.limits.login_per_minute = 1000;
  config.limits.login_failures_per_minute = 100;
  config.limits.hash_wait_seconds = 30;
  config.limits.exempt_cidrs = vec!["127.0.0.0/8".to_string()];
  tweak(&mut config);
  // The v1 request log is DEBUG; the `LogLevel` type is private to the
  // server crate, so set it through the serde round-trip.
  let mut value = serde_json::to_value(&config).expect("config to json");
  value["log"]["level"] = serde_json::json!("debug");
  let config: Config = serde_json::from_value(value).expect("config from json");
  let server = test_start(config).await.expect("start");
  let mp = server.bound.mp.expect("mp");
  let mqtt = server.bound.mqtt.expect("mqtt");
  let http = server.bound.http.expect("http");
  World
    {
    server,
    dir,
    mp,
    mqtt,
    http,
    }
  }

/// The client shape a test scenario needs.
pub struct Shape
  {
  pub mp_modules: u32,
  pub mqtt_modules: u32,
  pub mp_apps: u32,
  pub mqtt_apps: u32,
  pub ws_subscribers: u32,
  pub v1_pollers: u32,
  pub duration_seconds: u64,
  pub update_interval_seconds: u64,
  pub v1_poll_seconds: u64,
  pub v1_session_seconds: u64,
  pub app_ping_seconds: u64,
  pub reconnect: bool,
  pub reconnect_first_max_seconds: u64,
  pub history_interval_seconds: u64,
  /// The scenario's `payload_profile`: `marker` or `full`.
  pub payload_profile: &'static str,
  pub logins_per_minute: u32,
  }

impl Default for Shape
  {
  fn default() -> Self
    {
    Shape
      {
      mp_modules: 0,
      mqtt_modules: 0,
      mp_apps: 0,
      mqtt_apps: 0,
      ws_subscribers: 0,
      v1_pollers: 0,
      duration_seconds: 1,
      update_interval_seconds: 5,
      v1_poll_seconds: 10,
      v1_session_seconds: 300,
      app_ping_seconds: 300,
      reconnect: false,
      reconnect_first_max_seconds: 10,
      history_interval_seconds: 0,
      payload_profile: "marker",
      logins_per_minute: 3000,
      }
    }
  }

/// Write a scenario file into `dir` and return its path. `initial` is the
/// server's `<data_dir>/initial-admin-password`.
pub fn write_scenario(dir: &Path, initial: &Path, name: &str, mp: &str, mqtt: &str, http: &str, shape: &Shape) -> PathBuf
  {
  let text = format!(
    "name = '{name}'
mp = '{mp}'
mqtt = '{mqtt}'
http = '{http}'
initial_admin_password_file = '{initial}'

mp_modules = {mp_modules}
mqtt_modules = {mqtt_modules}
mp_apps = {mp_apps}
mqtt_apps = {mqtt_apps}
ws_subscribers = {ws}
v1_pollers = {v1}

ramp_per_second = 200
max_inflight_connects = 64
update_interval_seconds = {interval}
duration_seconds = {duration}
v1_poll_seconds = {poll}
v1_session_seconds = {session}
app_ping_seconds = {ping}

reconnect = {reconnect}
reconnect_first_max_seconds = {first_max}
reconnect_mode = 'spread'
payload_profile = '{profile}'
history_interval_seconds = {history}

vehicles_per_user = 2
setup_concurrency = 8
setup_logins_per_minute = {logins}
",
    mp_modules = shape.mp_modules,
    mqtt_modules = shape.mqtt_modules,
    mp_apps = shape.mp_apps,
    mqtt_apps = shape.mqtt_apps,
    ws = shape.ws_subscribers,
    v1 = shape.v1_pollers,
    interval = shape.update_interval_seconds,
    duration = shape.duration_seconds,
    poll = shape.v1_poll_seconds,
    session = shape.v1_session_seconds,
    ping = shape.app_ping_seconds,
    reconnect = shape.reconnect,
    first_max = shape.reconnect_first_max_seconds,
    profile = shape.payload_profile,
    history = shape.history_interval_seconds,
    logins = shape.logins_per_minute,
    initial = initial.display(),
    );
  let path = dir.join(format!("{name}.toml"));
  std::fs::write(&path, text).unwrap();
  path
  }
