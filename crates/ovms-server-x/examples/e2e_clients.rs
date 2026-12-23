// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Scripted MP clients against a running `ovms-server-x`.
//!
//! `ovms-v2` already owns the scheme-0 digest, the RC4 channel, and the
//! plaintext `MP-A 1` frames. This example uses those against the binary
//! `checks/e2e.sh` started. `tests/mp_session.rs` drives an in-process server,
//! which does not satisfy that gate.
//!
//! Arguments: one JSON file. The file holds passwords. This process does not
//! print them.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::time::Duration;

use ovms_v2::
  {
  digest_b64,
  Channel,
  };
use serde::Deserialize;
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
  timeout_at,
  Instant,
  };

#[derive(Deserialize)]
/// Deserialized secrets file: endpoint addresses, credentials, and per-vehicle passwords.
struct Job
  {
  mp: String,
  wss: String,
  ca: String,
  alice_user: String,
  alice_password: String,
  bob_user: String,
  bob_password: String,
  flow_id: String,
  flow_password: String,
  quiet_id: String,
  quiet_password: String,
  https: String,
  admin_token: String,
  #[serde(default)]
  vehicles: HashMap<String, String>,
  }

/// A plaintext MP socket plus its optional scheme-0 encryption channel.
struct Link
  {
  read: BufReader<OwnedReadHalf>,
  write: OwnedWriteHalf,
  channel: Option<Channel>,
  }

/// A TLS WebSocket (wss) socket carrying `MP-A 1` frames, with an unparsed read buffer.
struct TlsSock
  {
  stream: tokio_rustls::client::TlsStream<TcpStream>,
  buf: Vec<u8>,
  }

/// Reads the secrets JSON named on the command line and drives the whole client scenario.
fn main()
  {
  let path = std::env::args().nth(1).expect("secrets json");
  let job: Job = serde_json::from_slice(&std::fs::read(&path).expect("read secrets")).expect("secrets json");
  let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
  std::process::exit(runtime.block_on(run(job)));
  }

/// Runs every scripted client scenario (module, apps, wss, offline, MQTT) and
/// returns the process exit code: 0 when all checks passed, 1 otherwise.
async fn run(job: Job) -> i32
  {
  let mp: SocketAddr = job.mp.parse().expect("mp address");
  let wss: SocketAddr = job.wss.parse().expect("wss address");
  let mut failed = 0;
  let mut module = match scheme0(mp, "MP-C", &job.flow_id, &job.flow_password, "").await
    {
    Some(link) =>
      {
      println!("PASS clients-module");
      link
      },
    None =>
      {
      report(&mut failed, false, "clients-module", "module login was refused");
      return 1;
      }
    };
  module.say(b'F', b"1.0.0,VINCLIENT000000000,1,1,XX").await;
  module.say(b'S', b"40,K,0,0,stopped,standard").await;

  match open_ready(mp, "MP-A", &job.flow_id, &job.flow_password).await
    {
    Some((mut android, android_lines)) =>
      {
      report(&mut failed, login_order(&android_lines), "clients-android", "login order was not Z, F, S, then T");
      match ovmsx(&job, wss).await
        {
        Some(mut ovmsx) =>
          {
          let ovmsx_lines = ws_burst(&mut ovmsx).await;
          report(&mut failed, login_order(&ovmsx_lines), "clients-ovmsx", "login order was not Z, F, S, then T");
          module.say(b'S', b"55,K,0,0,stopped,standard").await;
          let seen = android.until(b'S').await;
          let seen_ws = ws_until(&mut ovmsx, b'S').await;
          report(&mut failed, seen.starts_with("55,") && seen_ws.starts_with("55,"), "clients-metric", "SOC 55 did not reach Android and OVMS-X");
          match scheme0(mp, "MP-B", &job.flow_id, &job.flow_password, "").await
            {
            Some(mut ios) =>
              {
              let ios_lines = burst(&mut ios).await;
              let ordered = login_order(&ios_lines);
              let soc = ios_lines.iter().any(|line| line.0 == b'S' && line.1.starts_with("55,"));
              report(&mut failed, ordered && soc, "clients-ios", "MP-B snapshot was missing login order or SOC 55");
              android.say(b'C', b"7,stat").await;
              let asked = module.until(b'C').await;
              module.say(b'c', b"7,0,only-android").await;
              let reply = android.until(b'c').await;
              let leaked = ios.saw(b'c', "only-android").await || ovmsx_saw(&mut ovmsx, "only-android").await;
              report(&mut failed, asked == "7,stat" && reply == "7,0,only-android" && !leaked, "clients-command", "the c reply was not confined to the Android app");
              }
            None => report(&mut failed, false, "clients-ios", "MP-B login was refused"),
            }
          }
        None => report(&mut failed, false, "clients-ovmsx", "MP-A 1 over wss was refused"),
        }
      }
    None => report(&mut failed, false, "clients-android", "MP-A 0 login was refused"),
    }

  match scheme0(mp, "MP-A", &job.quiet_id, &job.quiet_password, "").await
    {
    Some(mut quiet) =>
      {
      let _ = burst(&mut quiet).await;
      let started = Instant::now();
      quiet.say(b'C', b"4,ping").await;
      let reply = quiet.until(b'c').await;
      report(&mut failed, reply == "4,1" && started.elapsed() < Duration::from_secs(1), "clients-offline", "offline command was not c4,1 at once");
      }
    None => report(&mut failed, false, "clients-offline", "could not open the offline vehicle"),
    }

  let bad = scheme0(mp, "MP-A", &job.flow_id, "not-the-vehicle-password", "").await;
  report(&mut failed, bad.is_none(), "clients-bad-password", "a wrong vehicle password was accepted");
  let crossed = app_plain_wss(wss, &job.ca, &job.bob_user, &job.bob_password, &job.flow_id).await;
  report(&mut failed, crossed.is_none(), "clients-cross-user", "bob opened alice's vehicle with MP-A 1");
  mqtt_round(&job, &mut module, &mut failed).await;
  failed
  }

/// Logs in as an MP peer and retries until the login burst contains an `S` snapshot,
/// giving a freshly started server time to warm up.
async fn open_ready(addr: SocketAddr, kind: &str, vehicle: &str, password: &str) -> Option<(Link, Vec<(u8, String)>)>
  {
  for _ in 0..20
    {
    let mut link = scheme0(addr, kind, vehicle, password, "").await?;
    let lines = burst(&mut link).await;
    if lines.iter().any(|line| line.0 == b'S')
      {
      return Some((link, lines));
      }
    tokio::time::sleep(Duration::from_millis(50)).await;
    }
  None
  }

/// Prints one PASS/FAIL line under the check name; FAIL marks the run failed.
fn report(failed: &mut i32, ok: bool, name: &str, why: &str)
  {
  if ok
    {
    println!("PASS {name}");
    }
  else
    {
    println!("FAIL {name}: {why}");
    *failed = 1;
    }
  }

/// True when the burst is `Z`, then `F` and `S` before any other record, then `T`:
/// the login order the server must keep (see the `clients-*` checks).
fn login_order(lines: &[(u8, String)]) -> bool
  {
  if lines.len() < 2 || lines[0].0 != b'Z' || lines.last().map(|line| line.0) != Some(b'T')
    {
    return false;
    }
  if lines[0].1 != "0" && lines[0].1 != "1"
    {
    return false;
    }
  let records: Vec<u8> = lines[1..lines.len() - 1].iter().map(|line| line.0).collect();
  let mut expected = records.clone();
  expected.sort_by_key(|code|
    {
    let rank = match *code
      {
      b'F' => 0u8,
      b'S' => 1,
      _ => 2,
      };
    (rank, *code)
    });
  records == expected && records.first() == Some(&b'F') && records.get(1) == Some(&b'S')
  }

/// Performs a scheme-0 MP login: sends the digest hello, validates the
/// `MP-S 0` welcome, and builds the RC4 channel from the server token.
async fn scheme0(addr: SocketAddr, kind: &str, vehicle: &str, password: &str, extra: &str) -> Option<Link>
  {
  let mut link = connect(addr).await.ok()?;
  static NEXT: AtomicU64 = AtomicU64::new(1);
  let token = format!("e{:04}abcdefghijklmnop", NEXT.fetch_add(1, Ordering::Relaxed));
  let digest = digest_b64(password, &token).ok()?;
  let tail = if extra.is_empty()
    {
    String::new()
    }
  else
    {
    format!(" {extra}")
    };
  link.send(format!("{kind} 0 {token} {digest} {vehicle}{tail}\r\n").as_bytes()).await.ok()?;
  let welcome = link.line().await?;
  let text = String::from_utf8_lossy(&welcome);
  let mut parts = text.split_whitespace();
  if parts.next() != Some("MP-S") || parts.next() != Some("0")
    {
    return None;
    }
  let server_token = parts.next()?.to_string();
  link.channel = Some(Channel::encrypted(password, &server_token, &token).ok()?);
  Some(link)
  }

/// Opens a TCP link with nodelay set and no channel yet.
async fn connect(addr: SocketAddr) -> std::io::Result<Link>
  {
  let stream = TcpStream::connect(addr).await?;
  stream.set_nodelay(true)?;
  let (read, write) = stream.into_split();
  Ok(Link
    {
    read: BufReader::new(read),
    write,
    channel: None,
    })
  }

impl Link
  {
  /// Writes raw bytes to the socket.
  async fn send(&mut self, bytes: &[u8]) -> std::io::Result<()>
    {
    self.write.write_all(bytes).await
    }

  /// Encrypts and sends one MP frame through the scheme-0 channel.
  async fn say(&mut self, code: u8, payload: &[u8])
    {
    let Ok(bytes) = self.channel.as_mut().expect("channel").encode(code, payload)
    else
      {
      return;
      };
    let _ = self.send(&bytes).await;
    }

  /// Reads one newline-terminated line with a 3 s timeout; None on close or timeout.
  async fn line(&mut self) -> Option<Vec<u8>>
    {
    let mut buf = Vec::new();
    match timeout(Duration::from_secs(3), self.read.read_until(b'\n', &mut buf)).await
      {
      Ok(Ok(0)) | Err(_) => None,
      Ok(Ok(_)) => Some(buf),
      Ok(Err(_)) => None,
      }
    }

  /// Reads and decrypts one MP frame, returning (code, payload).
  async fn frame(&mut self) -> Option<(u8, String)>
    {
    let raw = self.line().await?;
    let frame = self.channel.as_mut()?.decode(&raw).ok()?;
    Some((frame.code, String::from_utf8_lossy(&frame.payload).into_owned()))
    }

  /// Returns a frame only if one is already buffered or arrives within `limit`
  /// (a non-blocking peek used while servicing two links at once).
  async fn poll_frame(&mut self, limit: Duration) -> Option<(u8, String)>
    {
    if !self.read.buffer().is_empty()
      {
      return self.frame().await;
      }
    let ready = timeout(limit, self.read.get_mut().readable()).await;
    if ready.is_err()
      {
      return None;
      }
    self.frame().await
    }

  /// Reads frames for up to 3 s and returns the first payload whose code matches
  /// (empty string on timeout or close).
  async fn until(&mut self, code: u8) -> String
    {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop
      {
      if Instant::now() >= deadline
        {
        return String::new();
        }
      let Some((got, payload)) = self.frame().await
      else
        {
        return String::new();
        };
      if got == code
        {
        return payload;
        }
      }
    }

  /// True if a frame with the code and containing the marker arrives within 400 ms
  /// (used to prove nothing leaked to the wrong client).
  async fn saw(&mut self, code: u8, marker: &str) -> bool
    {
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline
      {
      match timeout_at(deadline, self.frame()).await
        {
        Ok(Some((got, payload))) if got == code && payload.contains(marker) => return true,
        Ok(Some(_)) => continue,
        _ => return false,
        }
      }
    false
    }
  }

/// Collects the login burst up to and including the `T` record.
async fn burst(link: &mut Link) -> Vec<(u8, String)>
  {
  let mut lines = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(3);
  while Instant::now() < deadline
    {
    let Some((code, payload)) = link.frame().await
    else
      {
      break;
      };
    let done = code == b'T';
    lines.push((code, payload));
    if done
      {
      break;
      }
    }
  lines
  }

/// Builds a TLS connector that trusts only the CA from the PEM argument.
#[allow(deprecated)]
fn tls_connector(pem: &str) -> tokio_rustls::TlsConnector
  {
  let mut roots = rustls::RootCertStore::empty();
  for cert in rustls_pemfile::certs(&mut pem.as_bytes())
    {
    roots.add(cert.expect("pem")).expect("root");
    }
  let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
  let config = rustls::ClientConfig::builder_with_provider(provider)
    .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
    .expect("tls versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
  let mut config = config;
  config.alpn_protocols = vec![b"http/1.1".to_vec()];
  tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
  }

/// Logs in the OVMS-X client as alice over wss (`MP-A 1` on `GET /apiv2`).
async fn ovmsx(job: &Job, wss: SocketAddr) -> Option<TlsSock>
  {
  app_plain_wss(wss, &job.ca, &job.alice_user, &job.alice_password, &job.flow_id).await
  }

/// Hand-rolls the wss upgrade to `GET /apiv2` and logs in a plain app
/// (`MP-A 1`) with the given credentials; returns None on any refusal.
async fn app_plain_wss(addr: SocketAddr, ca: &str, username: &str, password: &str, vehicle: &str) -> Option<TlsSock>
  {
  let pem = std::fs::read_to_string(ca).ok()?;
  let tcp = TcpStream::connect(addr).await.ok()?;
  tcp.set_nodelay(true).ok()?;
  let name = rustls::pki_types::ServerName::try_from("localhost").ok()?;
  let mut stream = tls_connector(&pem).connect(name, tcp).await.ok()?;
  let request = "GET /apiv2 HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
  stream.write_all(request.as_bytes()).await.ok()?;
  let mut buf = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    if Instant::now() >= deadline
      {
      return None;
      }
    let mut tmp = [0u8; 1024];
    let n = timeout_at(deadline, stream.read(&mut tmp)).await.ok()?.ok()?;
    if n == 0
      {
      return None;
      }
    buf.extend_from_slice(&tmp[..n]);
    if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n")
      {
      let header = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
      if !header.starts_with("http/1.1 101")
        {
        return None;
        }
      buf.drain(..pos + 4);
      break;
      }
    }
  let mut sock = TlsSock
    {
    stream,
    buf,
    };
  ws_send(&mut sock, &format!("MP-A 1 {username} {password} {vehicle}")).await.ok()?;
  let welcome = ws_text(&mut sock).await?;
  if !welcome.starts_with("MP-S 1 ")
    {
    return None;
    }
  Some(sock)
  }

/// Collects the login burst from the WebSocket app up to the `T` record.
async fn ws_burst(sock: &mut TlsSock) -> Vec<(u8, String)>
  {
  let mut lines = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(3);
  while Instant::now() < deadline
    {
    let Some(text) = ws_text(sock).await
    else
      {
      break;
      };
    let code = text.as_bytes().first().copied().unwrap_or(0);
    let payload = if text.is_empty() { String::new() } else { text[1..].to_string() };
    let done = code == b'T';
    lines.push((code, payload));
    if done
      {
      break;
      }
    }
  lines
  }

/// Reads WebSocket text frames until one starts with `want` and returns the
/// payload after the code (empty string on timeout or close).
async fn ws_until(sock: &mut TlsSock, want: u8) -> String
  {
  let deadline = Instant::now() + Duration::from_secs(3);
  while Instant::now() < deadline
    {
    let Some(text) = ws_text(sock).await
    else
      {
      return String::new();
      };
    if text.as_bytes().first() == Some(&want)
      {
      return text[1..].to_string();
      }
    }
  String::new()
  }

/// True if a `c` reply containing the marker arrives within 400 ms on the wss socket.
async fn ovmsx_saw(sock: &mut TlsSock, marker: &str) -> bool
  {
  let deadline = Instant::now() + Duration::from_millis(400);
  while Instant::now() < deadline
    {
    match timeout_at(deadline, ws_text(sock)).await
      {
      Ok(Some(text)) if text.as_bytes().first() == Some(&b'c') && text.contains(marker) => return true,
      Ok(Some(_)) => continue,
      _ => return false,
      }
    }
  false
  }

/// Sends one masked client text frame (minimal RFC 6455 encoder).
async fn ws_send(sock: &mut TlsSock, payload: &str) -> std::io::Result<()>
  {
  let mask = [9u8, 8, 7, 6];
  let mut frame = Vec::new();
  frame.push(0x81);
  let len = payload.len();
  if len < 126
    {
    frame.push(0x80 | len as u8);
    }
  else
    {
    frame.push(0x80 | 126);
    frame.extend_from_slice(&(len as u16).to_be_bytes());
    }
  frame.extend_from_slice(&mask);
  for (index, byte) in payload.bytes().enumerate()
    {
    frame.push(byte ^ mask[index % 4]);
    }
  sock.stream.write_all(&frame).await
  }

/// Reads until one complete text frame is buffered; None on timeout or close.
async fn ws_text(sock: &mut TlsSock) -> Option<String>
  {
  let deadline = Instant::now() + Duration::from_secs(3);
  loop
    {
    if let Some(text) = take_frame(&mut sock.buf)
      {
      return Some(text);
      }
    if Instant::now() >= deadline
      {
      return None;
      }
    let mut tmp = [0u8; 2048];
    let n = timeout_at(deadline, sock.stream.read(&mut tmp)).await.ok()?.ok()?;
    if n == 0
      {
      return None;
      }
    sock.buf.extend_from_slice(&tmp[..n]);
    }
  }

/// Parses one WebSocket frame out of `buf` (masked or unmasked, 126-bit length);
/// None while the frame is still incomplete.
fn take_frame(buf: &mut Vec<u8>) -> Option<String>
  {
  if buf.len() < 2
    {
    return None;
    }
  let opcode = buf[0] & 0x0f;
  if opcode == 0x8
    {
    buf.clear();
    return None;
    }
  let masked = buf[1] & 0x80 != 0;
  let mut len = (buf[1] & 0x7f) as usize;
  let mut start = 2;
  if len == 126
    {
    if buf.len() < 4
      {
      return None;
      }
    len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    start = 4;
    }
  else if len == 127
    {
    return None;
    }
  let mask_len = if masked { 4 } else { 0 };
  if buf.len() < start + mask_len + len
    {
    return None;
    }
  let mask = if masked
    {
    buf[start..start + 4].to_vec()
    }
  else
    {
    Vec::new()
    };
  start += mask_len;
  let mut body = buf[start..start + len].to_vec();
  if masked
    {
    for (index, byte) in body.iter_mut().enumerate()
      {
      *byte ^= mask[index % 4];
      }
    }
  buf.drain(..start + len);
  if opcode == 0x1 || opcode == 0x2
    {
    String::from_utf8(body).ok()
    }
  else
    {
    Some(String::new())
    }
  }

/// Scenario: the module's MQTT notify records reach the MP app once each and the
/// notify/data row is stored in history (SPEC notify fan-out).
async fn quiet_notify(job: &Job, ca: &str, https: SocketAddr, quiet: &mut Mqtt, app: &mut Mqtt, failed: &mut i32)
  {
  let mp = job.mp.parse().unwrap_or(https);
  let mut reader = match scheme0(mp, "MP-A", &job.quiet_id, &job.quiet_password, "").await
    {
    Some(link) => link,
    None =>
      {
      report(failed, false, "notify-mp-app", "MP-A 0 login was refused");
      return;
      }
    };
  let _ = burst(&mut reader).await;
  let alert = format!("ovms/{}/{}/notify/alert/e2e", job.alice_user, job.quiet_id);
  let info = format!("ovms/{}/{}/notify/info/e2e", job.alice_user, job.quiet_id);
  let data = format!("ovms/{}/{}/notify/data/trip/7/-30", job.alice_user, job.quiet_id);
  let published = quiet.publish_one(&alert, "e2e-alert").await.is_ok()
    && quiet.publish_one(&info, "e2e-info").await.is_ok()
    && quiet.publish_one(&data, "gps,9,86400,e2e-hist\ntrailer").await.is_ok();
  report(failed, published, "notify-mqtt-publish", "the module notify publish was not written");
  let first = reader.until(b'P').await;
  let second = reader.until(b'P').await;
  let texts = format!("{first}\n{second}");
  report(failed, texts.contains("e2e-alert") && texts.contains("e2e-info") && !texts.contains("DMC"), "notify-mp-app", "MP-A 0 did not receive both prepared texts");
  let seen = app.collect(Duration::from_secs(2)).await;
  let alerts = seen.iter().filter(|(topic, payload, _)| topic.ends_with("/notify/alert/e2e") && payload == "e2e-alert").count();
  let infos = seen.iter().filter(|(topic, payload, _)| topic.ends_with("/notify/info/e2e") && payload == "e2e-info").count();
  report(failed, alerts == 1 && infos == 1, "notify-mqtt-once", "the generic app did not see each MQTT notification once");
  let mut stored = false;
  for _ in 0..20
    {
    let history = rest_exchange(https, ca, &job.admin_token, "GET", &format!("/api/v2/vehicles/{}/history?limit=50", job.quiet_id), "").await;
    stored = history.as_ref().is_some_and(|(status, body)| *status == 200 && body.contains("\"data\":\"e2e-hist\"") && body.contains("\"record_number\":9") && !body.contains("trailer"));
    if stored
      {
      break;
      }
    tokio::time::sleep(Duration::from_millis(100)).await;
    }
  report(failed, stored, "notify-history", "REST history did not list the notify/data record");
  }

/// Scenario: the MQTT uplink — module publishes over TCP and TLS, the app sees
/// retained and live metrics, per-user isolation holds, then the command matrix,
/// the browser handoff, and the dual-uplink (MQTT vs MP) takeover checks.
async fn mqtt_round(job: &Job, module: &mut Link, failed: &mut i32)
  {
  let Some(mqtt) = std::env::var("OVMS_E2E_MQTT").ok().and_then(|text| text.parse::<SocketAddr>().ok())
  else
    {
    report(failed, false, "mqtt-module", "OVMS_E2E_MQTT is unset");
    return;
    };
  let Some(mqtts) = std::env::var("OVMS_E2E_MQTTS").ok().and_then(|text| text.parse::<SocketAddr>().ok())
  else
    {
    report(failed, false, "mqtt-module", "OVMS_E2E_MQTTS is unset");
    return;
    };
  let ca = std::fs::read_to_string(&job.ca).unwrap_or_default();
  let tcp = match Mqtt::connect(mqtt, false, &ca, &job.quiet_id, &job.alice_user, &job.alice_password, &format!("ovms/{}/{}", job.alice_user, job.quiet_id)).await
    {
    Some(link) => link,
    None =>
      {
      report(failed, false, "mqtt-module-tcp", "TCP module CONNECT was refused");
      return;
      }
    };
  report(failed, true, "mqtt-module-tcp", "");
  let tls = match Mqtt::connect(mqtts, true, &ca, "RALLY", &job.alice_user, &job.alice_password, &format!("ovms/{}/RALLY", job.alice_user)).await
    {
    Some(link) => link,
    None =>
      {
      report(failed, false, "mqtt-module-tls", "TLS module CONNECT was refused");
      return;
      }
    };
  report(failed, true, "mqtt-module-tls", "");
  let mut quiet = tcp;
  let mut rally = tls;
  let quiet_ok = quiet.publish_metrics(&job.alice_user, &job.quiet_id, "42").await;
  let rally_ok = rally.publish_metrics(&job.alice_user, "RALLY", "44").await;
  report(failed, quiet_ok && rally_ok, "mqtt-module-metrics", "a module publish was not acknowledged by the socket");
  let mut cased = match Mqtt::connect(mqtt, false, &ca, "demcar", "ALICE", &job.alice_password, "ovms/ALICE/demcar").await
    {
    Some(link) => link,
    None =>
      {
      report(failed, false, "mqtt-case-login", "the case-variant module CONNECT was refused");
      return;
      }
    };
  report(failed, true, "mqtt-case-login", "");
  let case_ok = cased.publish_one("ovms/ALICE/demcar/metric/x/e2e/case", "variant").await.is_ok();
  report(failed, case_ok, "mqtt-case-publish", "the case-variant metric publish failed");
  let mut app = match Mqtt::connect(mqtt, false, &ca, "alice-app", &job.alice_user, &job.alice_password, "").await
    {
    Some(link) => link,
    None =>
      {
      report(failed, false, "mqtt-app", "app CONNECT was refused");
      return;
      }
    };
  let sub = app.subscribe(&format!("ovms/{}/#", job.alice_user)).await;
  report(failed, sub, "mqtt-app-subscribe", "ovms/alice/# was refused");
  let seen = app.collect(Duration::from_secs(3)).await;
  let quiet_soc = seen.iter().any(|(topic, payload, _)| topic.ends_with(&format!("/{}/metric/v/b/soc", job.quiet_id)) && payload == "42");
  let rally_soc = seen.iter().any(|(topic, payload, _)| topic.ends_with("/RALLY/metric/v/b/soc") && payload == "44");
  let flow_soc = seen.iter().any(|(topic, payload, _)| topic.contains(&format!("/{}/metric/v/b/soc", job.flow_id)) && payload == "55");
  let mark = seen.iter().any(|(topic, payload, _)| topic.contains("/metric/x/e2e/mqtt") && payload == "module");
  report(failed, quiet_soc && rally_soc && flow_soc && mark, "mqtt-app-retained", "the app missed a retained metric from the MQTT or MP uplink");
  let https: SocketAddr = job.https.parse().unwrap_or_else(|_| "127.0.0.1:1".parse().unwrap());
  let rest_quiet = rest_metric(https, &ca, &job.admin_token, &job.quiet_id, "v.b.soc").await;
  let rest_mark = rest_metric(https, &ca, &job.admin_token, &job.quiet_id, "x.e2e.mqtt").await;
  let rest_rally = rest_metric(https, &ca, &job.admin_token, "RALLY", "v.b.soc").await;
  report(failed, rest_quiet.as_deref() == Some("42") && rest_mark.as_deref() == Some("module") && rest_rally.as_deref() == Some("44"), "mqtt-rest", "REST did not list the MQTT module metrics");
  let rest_case = rest_metric(https, &ca, &job.admin_token, "DEMCAR", "x.e2e.case").await;
  report(failed, rest_case.as_deref() == Some("variant"), "mqtt-case-rest", "REST did not list the case-variant metric under DEMCAR");
  let mp = match scheme0(job.mp.parse().unwrap_or(mqtt), "MP-A", &job.quiet_id, &job.quiet_password, "").await
    {
    Some(mut link) =>
      {
      let lines = burst(&mut link).await;
      lines.iter().any(|line| line.0 == b'Z' && line.1.trim() == "1") && lines.iter().any(|line| line.0 == b'S' && line.1.starts_with("42,"))
      }
    None => false,
    };
  report(failed, mp, "mqtt-mp-app", "MP-A 0 did not see Z1 and the MQTT module SOC");
  let _ = quiet.publish_one(&format!("ovms/{}/{}/metric/v/b/soc", job.alice_user, job.quiet_id), "43").await;
  module.say(b'S', b"71,K,0,0,stopped,standard").await;
  let live = app.collect(Duration::from_secs(3)).await;
  let saw_quiet = live.iter().any(|(topic, payload, _)| topic.ends_with(&format!("/{}/metric/v/b/soc", job.quiet_id)) && payload == "43");
  let saw_flow = live.iter().any(|(topic, payload, _)| topic.contains(&format!("/{}/metric/v/b/soc", job.flow_id)) && payload == "71");
  report(failed, saw_quiet && saw_flow, "mqtt-app-live", "a live update from the MQTT or MP uplink did not arrive");
  let mut bob = match Mqtt::connect(mqtt, false, &ca, "BOBS", &job.bob_user, &job.bob_password, "").await
    {
    Some(link) => link,
    None =>
      {
      report(failed, false, "mqtt-bob", "bob's MQTT login was refused");
      return;
      }
    };
  let _ = bob.publish_one(&format!("ovms/{}/BOBS/metric/v/b/soc", job.bob_user), "7").await;
  let foreign = app.collect(Duration::from_millis(400)).await;
  report(failed, foreign.iter().all(|(topic, _, _)| !topic.contains(&format!("/{}/", job.bob_user))), "mqtt-app-isolation", "alice's app received bob's metric");
  let _ = app.publish_one(&format!("ovms/{}/BOBS/metric/v/b/soc", job.bob_user), "99").await;
  tokio::time::sleep(Duration::from_millis(500)).await;
  let bob_soc = rest_metric(https, &ca, &job.admin_token, "BOBS", "v.b.soc").await;
  report(failed, bob_soc.as_deref() == Some("7"), "mqtt-cross-publish", "alice's publish changed bob's REST metric");
  module.say(b'P', b"Ae2e-mp-alert").await;
  module.say(b'P', b"Eboot: DMC: hidden").await;
  let flow_notes = app.collect(Duration::from_secs(2)).await;
  let mp_hits = flow_notes.iter().filter(|(topic, payload, _)| topic.contains(&format!("/{}/notify/", job.flow_id)) && payload.contains("e2e-mp-alert")).count();
  let dmc_hit = flow_notes.iter().any(|(topic, payload, _)| topic.contains("/notify/") && payload.contains("DMC"));
  report(failed, mp_hits == 1 && !dmc_hit, "notify-mp-mqtt", "the MP alert was not published once, or the DMC text was published");
  command_matrix(job, &ca, https, module, &mut quiet, &mut app, failed).await;
  signal("OVMS_MQTT_READY");
  let mut notes = Vec::new();
  let opened = std::env::var("OVMS_MQTT_OPENED").unwrap_or_default();
  let notify_ready = std::env::var("OVMS_NOTIFY_READY").unwrap_or_default();
  let deadline = Instant::now() + Duration::from_secs(150);
  let mut saw_browser = false;
  let mut sent_quiet = false;
  while Instant::now() < deadline
    {
    if !sent_quiet && !notify_ready.is_empty() && std::path::Path::new(&notify_ready).is_file()
      {
      sent_quiet = true;
      quiet_notify(job, &ca, https, &mut quiet, &mut app, failed).await;
      }
    if !opened.is_empty() && std::path::Path::new(&opened).is_file()
      {
      saw_browser = true;
      break;
      }
    if let Some(msg) = quiet.poll(Duration::from_millis(40)).await
      {
      if msg.0.contains("/command/")
        {
        let response = msg.0.replacen("/command/", "/response/", 1);
        let _ = quiet.publish_one(&response, "SOC 42").await;
        }
      notes.push(msg);
      }
    if let Some((code, payload)) = module.poll_frame(Duration::from_millis(40)).await
      && code == b'C'
      {
      let number = payload.split(',').next().unwrap_or("7");
      module.say(b'c', format!("{number},0,SOC 42").as_bytes()).await;
      }
    }
  if !saw_browser
    {
    report(failed, false, "mqtt-browser", "the owner browser did not open the MQTT vehicle");
    signal("OVMS_MQTT_DEAD");
    return;
    }
  notes.extend(quiet.collect(Duration::from_secs(1)).await);
  let case_notes = cased.collect(Duration::from_secs(1)).await;
  let case_active = case_notes.iter().any(|(topic, payload, retain)| topic == "ovms/ALICE/demcar/client/ovms-server-x/active" && payload == "1" && !retain);
  report(failed, case_active, "mqtt-case-active", "the case-variant module did not receive active in its own spelling");
  drop(cased);
  let active = notes.iter().any(|(topic, payload, retain)| topic.ends_with("/client/ovms-server-x/active") && payload == "1" && !retain);
  let star = notes.iter().any(|(topic, payload, retain)| topic.ends_with("/client/ovms-server-x/request/metric") && payload == "*" && !retain);
  report(failed, active && star, "mqtt-server-active", "the module did not receive active 1 and request/metric *");
  let mp_addr = job.mp.parse().unwrap_or(mqtt);
  let dual = match scheme0(mp_addr, "MP-C", &job.quiet_id, &job.quiet_password, "").await
    {
    Some(mut link) =>
      {
      link.say(b'F', b"1.0.0,VINQUIET0000000000,1,1,XX").await;
      link.say(b'S', b"80,K,0,0,stopped,standard").await;
      tokio::time::sleep(Duration::from_millis(400)).await;
      let held = rest_metric(https, &ca, &job.admin_token, &job.quiet_id, "v.b.soc").await;
      report(failed, held.as_deref() == Some("43"), "mqtt-dual-ignore", "the MP module SOC replaced the MQTT uplink");
      link
      }
    None =>
      {
      report(failed, false, "mqtt-dual-ignore", "MP module login was refused while MQTT was up");
      signal("OVMS_MQTT_DEAD");
      return;
      }
    };
  drop(quiet);
  let _ = app.collect(Duration::from_secs(2)).await;
  let marker = format!("ovms/{}/{}/metric/s/v3/connected", job.alice_user, job.quiet_id);
  let sub = app.subscribe(&marker).await;
  let gone = app.collect(Duration::from_secs(2)).await;
  let saw_no = gone.iter().any(|(topic, payload, retain)| topic == &marker && payload == "no" && *retain);
  report(failed, sub && saw_no, "mqtt-will-offline", "the app did not see retained s/v3/connected no");
  let mut dual = dual;
  dual.say(b'S', b"81,K,0,0,stopped,standard").await;
  tokio::time::sleep(Duration::from_millis(500)).await;
  let applied = rest_metric(https, &ca, &job.admin_token, &job.quiet_id, "v.b.soc").await;
  report(failed, applied.as_deref() == Some("81"), "mqtt-dual-takeover", "the MP module SOC did not apply after MQTT dropped");
  signal("OVMS_MQTT_DEAD");
  }

/// A hand-rolled MQTT client over a plain or TLS stream, just enough packet
/// handling for the e2e scenarios (no external MQTT dependency).
struct Mqtt
  {
  plain: Option<TcpStream>,
  tls: Option<tokio_rustls::client::TlsStream<TcpStream>>,
  }

impl Mqtt
  {
  /// Opens a TCP or TLS MQTT connection, sends CONNECT (clean session,
  /// username/password, optional last-will on `.../metric/s/v3/connected`), and
  /// subscribes to the module command/active topics when a will prefix is set.
  async fn connect(addr: SocketAddr, tls: bool, ca: &str, client_id: &str, user: &str, pass: &str, will_prefix: &str) -> Option<Self>
    {
    let tcp = TcpStream::connect(addr).await.ok()?;
    tcp.set_nodelay(true).ok()?;
    let mut link = if tls
      {
      let name = rustls::pki_types::ServerName::try_from("localhost").ok()?;
      let stream = tls_connector(ca).connect(name, tcp).await.ok()?;
      Self
        {
        plain: None,
        tls: Some(stream),
        }
      }
    else
      {
      Self
        {
        plain: Some(tcp),
        tls: None,
        }
      };
    let will = if will_prefix.is_empty()
      {
      None
      }
    else
      {
      Some((format!("{will_prefix}/metric/s/v3/connected"), "no".to_string()))
      };
    link.write(&connect_packet(client_id, user, pass, will.as_ref().map(|(topic, body)| (topic.as_str(), body.as_str())))).await.ok()?;
    let (kind, body) = link.read_packet().await.ok()??;
    if kind != 0x20 || body.get(1).copied() != Some(0)
      {
      return None;
      }
    if !will_prefix.is_empty()
      {
      for filter in ["client/+/active", "client/+/command/+", "client/+/request/metric", "client/+/request/config", "client/+/jscommand/+"]
        {
        let topic = format!("{will_prefix}/{filter}");
        if !link.subscribe(&topic).await
          {
          return None;
          }
        }
      }
    Some(link)
    }

  /// Sends SUBSCRIBE and returns true on a granted SUBACK.
  async fn subscribe(&mut self, filter: &str) -> bool
    {
    let packet = subscribe_packet(filter);
    if self.write(&packet).await.is_err()
      {
      return false;
      }
    let Ok(Some((kind, body))) = self.read_packet().await
    else
      {
      return false;
      };
    kind == 0x90 && body.get(2).copied().is_some_and(|code| code == 0 || code == 1)
    }

  /// Publishes a batch of module metrics (SOC plus filler rows) the way a
  /// connected module would over MQTT.
  async fn publish_metrics(&mut self, user: &str, vehicle: &str, soc: &str) -> bool
    {
    let mut rows = vec![("v/b/soc".to_string(), soc.to_string()), ("x/e2e/mqtt".to_string(), "module".to_string())];
    for index in 0..28
      {
      rows.push((format!("x/e2e/n{index:02}"), index.to_string()));
      }
    for (path, value) in rows
      {
      let topic = format!("ovms/{user}/{vehicle}/metric/{path}");
      if self.publish_one(&topic, &value).await.is_err()
        {
        return false;
        }
      }
    true
    }

  /// Publishes one QoS 1 message to a topic.
  async fn publish_one(&mut self, topic: &str, payload: &str) -> std::io::Result<()>
    {
    self.write(&publish_packet(topic, payload.as_bytes())).await
    }

  /// Returns the next PUBLISH if one arrives within `limit`, acking QoS > 0;
  /// (topic, payload, retain flag).
  async fn poll(&mut self, limit: Duration) -> Option<(String, String, bool)>
    {
    let ready = match &self.plain
      {
      Some(stream) => timeout(limit, stream.readable()).await.is_ok(),
      None => false,
      };
    if !ready
      {
      return None;
      }
    let read = timeout(Duration::from_millis(200), self.read_packet()).await;
    let Ok(Ok(Some((kind, body)))) = read
    else
      {
      return None;
      };
    if (kind & 0xf0) != 0x30
      {
      return None;
      }
    let (topic, payload) = decode_publish(kind, &body)?;
    if (kind & 0x06) != 0
      && let Some(packet_id) = publish_id(kind, &body)
      {
      let _ = self.write(&[0x40, 0x02, packet_id[0], packet_id[1]]).await;
      }
    Some((topic, payload, (kind & 0x01) == 1))
    }

  /// Waits for a command on this client's `/command/` topic, then answers
  /// `SOC 42` on the matching `/response/` topic.
  async fn take_command(&mut self) -> Option<(String, String)>
    {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline
      {
      let Some((topic, payload, _)) = self.poll(Duration::from_millis(200)).await
      else
        {
        continue;
        };
      if topic.contains("/command/")
        {
        let response = topic.replacen("/command/", "/response/", 1);
        let _ = self.publish_one(&response, "SOC 42").await;
        return Some((topic, payload));
        }
      }
    None
    }

  /// Drains PUBLISH packets until the deadline (acking QoS > 0), collecting
  /// (topic, payload, retain flag) tuples.
  async fn collect(&mut self, limit: Duration) -> Vec<(String, String, bool)>
    {
    let deadline = tokio::time::Instant::now() + limit;
    let mut out = Vec::new();
    while tokio::time::Instant::now() < deadline
      {
      let left = deadline.saturating_duration_since(tokio::time::Instant::now());
      if left.is_zero()
        {
        break;
        }
      let read = tokio::time::timeout(left, self.read_packet()).await;
      let Ok(Ok(Some((kind, body)))) = read
      else
        {
        break;
        };
      if (kind & 0xf0) == 0x30
        && let Some((topic, payload)) = decode_publish(kind, &body)
        {
        if (kind & 0x06) != 0
          && let Some(packet_id) = publish_id(kind, &body)
          {
          let _ = self.write(&[0x40, 0x02, packet_id[0], packet_id[1]]).await;
          }
        out.push((topic, payload, (kind & 0x01) == 1));
        }
      }
    out
    }

  /// Writes bytes to the plain or TLS stream.
  async fn write(&mut self, bytes: &[u8]) -> std::io::Result<()>
    {
    if let Some(stream) = &mut self.plain
      {
      stream.write_all(bytes).await
      }
    else if let Some(stream) = &mut self.tls
      {
      stream.write_all(bytes).await
      }
    else
      {
      Err(std::io::Error::other("closed"))
      }
    }

  /// Reads exactly `buf.len()` bytes from the plain or TLS stream.
  async fn read_exact(&mut self, buf: &mut [u8]) -> std::io::Result<()>
    {
    if let Some(stream) = &mut self.plain
      {
      stream.read_exact(buf).await.map(|_| ())
      }
    else if let Some(stream) = &mut self.tls
      {
      stream.read_exact(buf).await.map(|_| ())
      }
    else
      {
      Err(std::io::Error::other("closed"))
      }
    }

  /// Reads one MQTT packet: fixed header byte, varint remaining length, body.
  async fn read_packet(&mut self) -> std::io::Result<Option<(u8, Vec<u8>)>>
    {
    let mut hdr = [0u8; 1];
    if self.read_exact(&mut hdr).await.is_err()
      {
      return Ok(None);
      }
    let mut value = 0usize;
    let mut shift = 0;
    for _ in 0..4
      {
      let mut byte = [0u8; 1];
      self.read_exact(&mut byte).await?;
      value += ((byte[0] & 0x7f) as usize) << shift;
      if byte[0] & 0x80 == 0
        {
        break;
        }
      shift += 7;
      }
    let mut body = vec![0u8; value];
    if value > 0
      {
      self.read_exact(&mut body).await?;
      }
    Ok(Some((hdr[0], body)))
    }
  }

/// Builds an MQTT 3.1.1 CONNECT packet (clean session, username/password,
/// optional will topic and body).
fn connect_packet(id: &str, user: &str, pass: &str, will: Option<(&str, &str)>) -> Vec<u8>
  {
  let mut flags = 0x02 | 0x80 | 0x40;
  let mut payload = mqtt_str(id);
  if let Some((topic, body)) = will
    {
    flags |= 0x04 | 0x20;
    payload.extend(mqtt_str(topic));
    payload.extend(mqtt_str(body));
    }
  payload.extend(mqtt_str(user));
  payload.extend(mqtt_str(pass));
  let mut body = mqtt_str("MQTT");
  body.push(4);
  body.push(flags);
  body.extend(1740u16.to_be_bytes());
  body.extend(payload);
  mqtt_frame(0x10, &body)
  }

/// Builds a single-filter SUBSCRIBE packet at QoS 1.
fn subscribe_packet(filter: &str) -> Vec<u8>
  {
  let mut body = 1u16.to_be_bytes().to_vec();
  body.extend(mqtt_str(filter));
  body.push(1);
  mqtt_frame(0x82, &body)
  }

/// Builds a QoS 1 PUBLISH packet.
fn publish_packet(topic: &str, payload: &[u8]) -> Vec<u8>
  {
  let mut body = mqtt_str(topic);
  body.extend(payload);
  mqtt_frame(0x31, &body)
  }

/// Wraps a body in a fixed header with an MQTT varint remaining length.
fn mqtt_frame(kind: u8, body: &[u8]) -> Vec<u8>
  {
  let mut out = vec![kind];
  let mut n = body.len();
  loop
    {
    let mut byte = (n % 128) as u8;
    n /= 128;
    if n > 0
      {
      byte |= 0x80;
      }
    out.push(byte);
    if n == 0
      {
      break;
      }
    }
  out.extend(body);
  out
  }

/// Encodes an MQTT length-prefixed string.
fn mqtt_str(text: &str) -> Vec<u8>
  {
  let raw = text.as_bytes();
  let mut out = (raw.len() as u16).to_be_bytes().to_vec();
  out.extend(raw);
  out
  }

/// Splits a PUBLISH body into topic and payload, skipping the QoS packet id.
fn decode_publish(kind: u8, body: &[u8]) -> Option<(String, String)>
  {
  if body.len() < 2
    {
    return None;
    }
  let len = u16::from_be_bytes([body[0], body[1]]) as usize;
  let qos = (kind >> 1) & 0x03;
  let mut at = 2 + len;
  if qos > 0
    {
    at += 2;
    }
  if body.len() < at
    {
    return None;
    }
  let topic = String::from_utf8(body[2..2 + len].to_vec()).ok()?;
  let payload = String::from_utf8(body[at..].to_vec()).ok()?;
  Some((topic, payload))
  }

/// Extracts the QoS packet id from a PUBLISH body, if any.
fn publish_id(kind: u8, body: &[u8]) -> Option<[u8; 2]>
  {
  if (kind >> 1) & 0x03 == 0 || body.len() < 4
    {
    return None;
    }
  let len = u16::from_be_bytes([body[0], body[1]]) as usize;
  let at = 2 + len;
  if body.len() < at + 2
    {
    return None;
    }
  Some([body[at], body[at + 1]])
  }

/// Creates the file named by the `key` env var to signal readiness (or death)
/// to the shell harness.
fn signal(key: &str)
  {
  if let Ok(path) = std::env::var(key)
    {
    let _ = std::fs::write(path, "1");
    }
  }

/// Scenario: the command matrix — every sender (MP app, REST, MQTT app) against
/// every route, offline immediate replies, PIN redaction in the REST view, and
/// an mqtt-only API key being refused.
async fn command_matrix(job: &Job, ca: &str, https: SocketAddr, module: &mut Link, quiet: &mut Mqtt, app: &mut Mqtt, failed: &mut i32)
  {
  let mp = job.mp.parse().unwrap_or(https);
  let test_password = job.vehicles.get("TEST").map(String::as_str).unwrap_or("");
  mqtt_sender(failed, "cmd-mqtt-mp-app", || async
    {
    let mut phone = scheme0(mp, "MP-A", &job.quiet_id, &job.quiet_password, "").await?;
    let _ = burst(&mut phone).await;
    phone.say(b'C', b"11").await;
    let (topic, payload) = quiet.take_command().await?;
    if payload != "charge start" || !topic.contains("/client/ovms-server-x/command/")
      {
      return None;
      }
    let reply = phone.until(b'c').await;
    (reply == "11,0,SOC 42").then_some(())
    }).await;
  mqtt_sender(failed, "cmd-mqtt-rest", || async
    {
    let (status, body) = rest_exchange(https, ca, &job.admin_token, "POST", &format!("/api/v2/vehicles/{}/commands", job.quiet_id), "{\"text\":\"stat\"}").await?;
    if status != 202
      {
      return None;
      }
    let (topic, payload) = quiet.take_command().await?;
    if payload != "stat" || !topic.contains("/client/ovms-server-x/command/")
      {
      return None;
      }
    let id = body.split("\"id\":\"").nth(1)?.split('"').next()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline
      {
      let (_, got) = rest_exchange(https, ca, &job.admin_token, "GET", &format!("/api/v2/vehicles/{}/commands/{id}", job.quiet_id), "").await?;
      if got.contains("\"state\":\"completed\"") && got.contains("SOC 42")
        {
        return Some(());
        }
      tokio::time::sleep(Duration::from_millis(40)).await;
      }
    None
    }).await;
  mqtt_sender(failed, "cmd-mqtt-mqtt-app", || async
    {
    let topic = format!("ovms/{}/{}/client/e2e/command/mqtt1", job.alice_user, job.quiet_id);
    app.publish_one(&topic, "stat").await.ok()?;
    let (seen, payload) = quiet.take_command().await?;
    if seen != topic || payload != "stat"
      {
      return None;
      }
    let want = format!("ovms/{}/{}/client/e2e/response/mqtt1", job.alice_user, job.quiet_id);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline
      {
      if let Some((got, body, _)) = app.poll(Duration::from_millis(200)).await
        && got == want
        && body == "SOC 42"
        {
        return Some(());
        }
      }
    None
    }).await;
  mp_sender(failed, "cmd-mp-mp-app", || async
    {
    let mut phone = scheme0(mp, "MP-A", &job.flow_id, &job.flow_password, "").await?;
    let _ = burst(&mut phone).await;
    phone.say(b'C', b"7,stat").await;
    let asked = module.until(b'C').await;
    if asked != "7,stat"
      {
      return None;
      }
    module.say(b'c', b"7,0,SOC 42").await;
    (phone.until(b'c').await == "7,0,SOC 42").then_some(())
    }).await;
  mp_sender(failed, "cmd-mp-rest", || async
    {
    let (status, body) = rest_exchange(https, ca, &job.admin_token, "POST", &format!("/api/v2/vehicles/{}/commands", job.flow_id), "{\"text\":\"stat\"}").await?;
    if status != 202
      {
      return None;
      }
    let asked = module.until(b'C').await;
    if asked != "7,stat"
      {
      return None;
      }
    module.say(b'c', b"7,0,SOC 42").await;
    let id = body.split("\"id\":\"").nth(1)?.split('"').next()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline
      {
      let (_, got) = rest_exchange(https, ca, &job.admin_token, "GET", &format!("/api/v2/vehicles/{}/commands/{id}", job.flow_id), "").await?;
      if got.contains("\"state\":\"completed\"") && got.contains("SOC 42")
        {
        return Some(());
        }
      tokio::time::sleep(Duration::from_millis(40)).await;
      }
    None
    }).await;
  mp_sender(failed, "cmd-mp-mqtt-app", || async
    {
    let topic = format!("ovms/{}/{}/client/e2e/command/mp1", job.alice_user, job.flow_id);
    app.publish_one(&topic, "stat").await.ok()?;
    let asked = module.until(b'C').await;
    if asked != "7,stat"
      {
      return None;
      }
    module.say(b'c', b"7,0,SOC 42").await;
    let want = format!("ovms/{}/{}/client/e2e/response/mp1", job.alice_user, job.flow_id);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline
      {
      if let Some((got, body, retain)) = app.poll(Duration::from_millis(200)).await
        && got == want
        && body == "SOC 42"
        && !retain
        {
        return Some(());
        }
      }
    None
    }).await;
  let started = Instant::now();
  let offline_mp = if test_password.is_empty()
    {
    false
    }
  else
    {
    match scheme0(mp, "MP-A", "TEST", test_password, "").await
      {
      Some(mut phone) =>
        {
        let _ = burst(&mut phone).await;
        phone.say(b'C', b"4,ping").await;
        phone.until(b'c').await == "4,1" && started.elapsed() < Duration::from_secs(1)
        }
      None => false,
      }
    };
  report(failed, offline_mp, "cmd-offline-mp-app", "offline MP command was not c4,1 at once");
  let offline_rest = match rest_exchange(https, ca, &job.admin_token, "POST", "/api/v2/vehicles/TEST/commands", "{\"text\":\"stat\"}").await
    {
    Some((status, body)) => status == 409 && body.contains("vehicle_offline"),
    None => false,
    };
  report(failed, offline_rest, "cmd-offline-rest", "offline REST command was not 409 vehicle_offline");
  let offline_started = Instant::now();
  let _ = app.publish_one(&format!("ovms/{}/TEST/client/e2e/command/off", job.alice_user), "stat").await;
  let mut offline_mqtt = false;
  let deadline = Instant::now() + Duration::from_secs(2);
  while Instant::now() < deadline
    {
    if let Some((topic, body, retain)) = app.poll(Duration::from_millis(200)).await
      && topic.ends_with("/client/e2e/response/off")
      && body == "ERROR: vehicle offline"
      && !retain
      {
      offline_mqtt = offline_started.elapsed() < Duration::from_secs(1);
      break;
      }
    }
  report(failed, offline_mqtt, "cmd-offline-mqtt-app", "offline MQTT command was not ERROR: vehicle offline at once");
  let pin = "1234";
  let mp_clean = match scheme0(mp, "MP-A", &job.flow_id, &job.flow_password, "").await
    {
    Some(mut phone) =>
      {
      let _ = burst(&mut phone).await;
      phone.say(b'C', format!("7,lock {pin}").as_bytes()).await;
      let asked = module.until(b'C').await;
      if asked == format!("7,lock {pin}")
        {
        module.say(b'c', b"7,0,locked").await;
        command_view_hides(https, ca, &job.admin_token, &job.flow_id, pin).await
        }
      else
        {
        false
        }
      }
    None => false,
    };
  report(failed, mp_clean, "cmd-redact-mp", "the MP lock command was not redacted in the REST view");
  let mqtt_topic = format!("ovms/{}/{}/client/e2e/command/redact", job.alice_user, job.quiet_id);
  let mqtt_clean = if app.publish_one(&mqtt_topic, &format!("lock {pin}")).await.is_ok()
    {
    match quiet.take_command().await
      {
      Some((seen, payload)) if seen == mqtt_topic && payload == format!("lock {pin}") => command_view_hides(https, ca, &job.admin_token, &job.quiet_id, pin).await,
      _ => false,
      }
    }
  else
    {
    false
    };
  report(failed, mqtt_clean, "cmd-redact-mqtt", "the MQTT lock command was not redacted in the REST view");
  let forbidden = mqtt_key_forbidden(job, ca, https, quiet).await;
  report(failed, forbidden, "cmd-key-mqtt-forbidden", "an mqtt-only key was not answered ERROR: forbidden");
  }

/// True when the REST command list shows `lock ***` and never leaks the raw PIN.
async fn command_view_hides(https: SocketAddr, ca: &str, token: &str, vehicle: &str, pin: &str) -> bool
  {
  let deadline = Instant::now() + Duration::from_secs(3);
  while Instant::now() < deadline
    {
    let Some((_, body)) = rest_exchange(https, ca, token, "GET", &format!("/api/v2/vehicles/{vehicle}/commands"), "").await
    else
      {
      return false;
      };
    if body.contains("lock ***") && !body.contains(pin)
      {
      return true;
      }
    tokio::time::sleep(Duration::from_millis(40)).await;
    }
  false
  }

/// Scenario: an mqtt-only API key may drive MQTT commands but the server answers
/// `ERROR: forbidden`, and the command never reaches the module.
async fn mqtt_key_forbidden(job: &Job, ca: &str, https: SocketAddr, quiet: &mut Mqtt) -> bool
  {
  let login = format!("{{\"username\":\"{}\",\"password\":\"{}\"}}", job.alice_user, job.alice_password);
  let Some((status, body)) = rest_exchange(https, ca, "", "POST", "/api/v2/auth/login", &login).await
  else
    {
    return false;
    };
  if status != 200
    {
    return false;
    }
  let Some(token) = json_string(&body, "access_token")
  else
    {
    return false;
    };
  let Some((status, body)) = rest_exchange(https, ca, &token, "POST", "/api/v2/me/keys", "{\"name\":\"e2e-mqtt\",\"permissions\":[\"mqtt\"]}").await
  else
    {
    return false;
    };
  if status != 201 && status != 200
    {
    return false;
    }
  let Some(secret) = json_string(&body, "key")
  else
    {
    return false;
    };
  let Some(addr) = std::env::var("OVMS_E2E_MQTT").ok().and_then(|text| text.parse().ok())
  else
    {
    return false;
    };
  let Some(mut key) = Mqtt::connect(addr, false, ca, "e2e-key", &job.alice_user, &secret, "").await
  else
    {
    return false;
    };
  let response = format!("ovms/{}/{}/client/e2e-key/response/k1", job.alice_user, job.quiet_id);
  if !key.subscribe(&response).await
    {
    return false;
    }
  let topic = format!("ovms/{}/{}/client/e2e-key/command/k1", job.alice_user, job.quiet_id);
  if key.publish_one(&topic, "stat").await.is_err()
    {
    return false;
    }
  let mut forbidden = false;
  let deadline = Instant::now() + Duration::from_secs(3);
  while Instant::now() < deadline
    {
    if let Some((got, payload, _)) = key.poll(Duration::from_millis(200)).await
      && got == response
      && payload == "ERROR: forbidden"
      {
      forbidden = true;
      break;
      }
    }
  if !forbidden
    {
    return false;
    }
  let deadline = Instant::now() + Duration::from_millis(400);
  while Instant::now() < deadline
    {
    if let Some((topic, _, _)) = quiet.poll(Duration::from_millis(80)).await
      && topic.contains("/command/")
      {
      return false;
      }
    }
  true
  }

/// Pulls one string field out of a small JSON body (no full parser needed).
fn json_string(body: &str, name: &str) -> Option<String>
  {
  let needle = format!("\"{name}\":\"");
  let rest = body.split(&needle).nth(1)?;
  Some(rest.split('"').next()?.to_string())
  }

/// Runs one MQTT-route command scenario and reports PASS/FAIL on whether it
/// came back to the sender.
async fn mqtt_sender<F, Fut>(failed: &mut i32, name: &str, call: F)
where
  F: FnOnce() -> Fut,
  Fut: std::future::Future<Output = Option<()>>,
  {
  let ok = call().await.is_some();
  report(failed, ok, name, "the command did not come back to the sender");
  }

/// Runs one MP-route command scenario and reports PASS/FAIL on whether it
/// came back to the sender.
async fn mp_sender<F, Fut>(failed: &mut i32, name: &str, call: F)
where
  F: FnOnce() -> Fut,
  Fut: std::future::Future<Output = Option<()>>,
  {
  let ok = call().await.is_some();
  report(failed, ok, name, "the command did not come back to the sender");
  }

/// One TLS HTTP request/response exchange against the REST API with a bearer
/// token; returns (status, full body).
async fn rest_exchange(addr: SocketAddr, ca: &str, token: &str, method: &str, path: &str, body: &str) -> Option<(u16, String)>
  {
  let tcp = TcpStream::connect(addr).await.ok()?;
  let server = rustls::pki_types::ServerName::try_from("localhost").ok()?;
  let mut tls = tls_connector(ca).connect(server, tcp).await.ok()?;
  let head = if body.is_empty()
    {
    format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n")
    }
  else
    {
    format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    };
  tls.write_all(head.as_bytes()).await.ok()?;
  let mut buf = Vec::new();
  tls.read_to_end(&mut buf).await.ok()?;
  let text = String::from_utf8(buf).ok()?;
  let status = text.split_whitespace().nth(1)?.parse().ok()?;
  Some((status, text))
  }

/// Fetches a vehicle's REST metric list and returns the value of one named metric.
async fn rest_metric(addr: SocketAddr, ca: &str, token: &str, vehicle: &str, name: &str) -> Option<String>
  {
  let tcp = TcpStream::connect(addr).await.ok()?;
  let server = rustls::pki_types::ServerName::try_from("localhost").ok()?;
  let mut tls = tls_connector(ca).connect(server, tcp).await.ok()?;
  let req = format!("GET /api/v2/vehicles/{vehicle}/metrics?limit=1000 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n");
  tls.write_all(req.as_bytes()).await.ok()?;
  let mut buf = Vec::new();
  tls.read_to_end(&mut buf).await.ok()?;
  let text = String::from_utf8(buf).ok()?;
  let json = text.split("\r\n\r\n").nth(1)?;
  let value: serde_json::Value = serde_json::from_str(json).ok()?;
  for item in value.get("items")?.as_array()?
    {
    if item.get("name").and_then(|item| item.as_str()) == Some(name)
      {
      return item.get("value").and_then(|item| item.as_str()).map(str::to_string);
      }
    }
  None
  }
