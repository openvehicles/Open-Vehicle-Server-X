// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Publishes the golden corpus records to both servers as a logged-in module.
//!
//! `checks/golden/golden_v1.py` starts this against the Perl reference server
//! and against ovms-server-x. The argument is one JSON file holding the MP
//! addresses, the vehicle passwords and the record texts. This process does
//! not print any of them. It stays connected until it is stopped, because a
//! module's records are live only while it is connected.

use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::time::Duration;

use ovms_v2::digest_b64;
use ovms_v2::Channel;
use serde::Deserialize;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::net::TcpStream;

#[derive(Deserialize)]
#[allow(dead_code)] // the JSON fixture carries more than the rust feed reads
struct Job
  {
  perl_mp: String,
  rust_mp: String,
  car_password: String,
  vehicles: HashMap<String, String>,
  records: HashMap<String, String>,
  }

#[tokio::main]
/// Reads the feed JSON named on the command line and starts one holding
/// connection per vehicle.
async fn main()
  {
  let path = std::env::args().nth(1).unwrap_or_else(|| "feed.json".to_string());
  let text = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("feed file: {err}"));
  let job: Job = serde_json::from_str(&text).unwrap_or_else(|err| panic!("feed json: {err}"));
  feed_rust(job).await;
  }

/// Spawns one holding MP connection per vehicle against the rust server and
/// parks (a day-long sleep) so the live records stay connected.
async fn feed_rust(job: Job)
  {
  let rust: SocketAddr = job.rust_mp.parse().expect("rust mp address");
  let mut tasks = Vec::new();
  for (vehicle, records) in vehicles(&job)
    {
    let rust_password = job.vehicles.get(&vehicle).cloned().unwrap_or_default();
    let vehicle_rust = vehicle.clone();
    let records_rust = records.clone();
    tasks.push(tokio::spawn(async move { hold(rust, &vehicle_rust, &rust_password, &records_rust).await }));
    }
  let _ = tokio::time::sleep(Duration::from_secs(86_400)).await;
  for task in tasks
    {
    task.abort();
    }
  }

// Held for corpus regeneration by hand: the MP feed that gives the Perl
// server the same records our demo car has (orchestrator note, s5bc).
/// Synchronous twin of `hold` for the Perl reference server, kept for
/// hand-run corpus regeneration.
#[allow(dead_code)]
fn perl_hold(addr: SocketAddr, vehicle: &str, password: &str, records: &[(u8, String)])
  {
  note(&format!("feed: perl_hold {vehicle}"));
  use std::io::BufRead;
  use std::io::Write as IoWrite;
  note(&format!("feed: {vehicle} connect"));
  let stream = match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5))
    {
    Ok(stream) => stream,
    Err(err) =>
      {
      note(&format!("feed: {vehicle} connect failed: {err}"));
      return;
      }
    };
  note(&format!("feed: {vehicle} socket open"));
  let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
  let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
  let stream = stream.try_clone().unwrap();
  let mut stream = stream;
  let token = format!("g{vehicle}token0123456789");
  let Ok(digest) = digest_b64(password, &token)
  else
    {
    return;
    };
  let hello = format!("MP-C 0 {token} {digest} {vehicle}\r\n");
  if stream.write_all(hello.as_bytes()).is_err()
    {
    note(&format!("feed: {vehicle} hello write failed"));
    return;
    }
  note(&format!("feed: {vehicle} hello written"));
  let mut read = std::io::BufReader::new(stream.try_clone().unwrap());
  let mut line = String::new();
  let n = read.read_line(&mut line).unwrap_or(0);
  note(&format!("feed: {vehicle} welcome {n} bytes"));
  if n == 0
    {
    return;
    }
  let mut parts = line.split_whitespace();
  if parts.next() != Some("MP-S")
    {
    note(&format!("feed: perl {vehicle} rejected"));
    return;
    }
  let _ = parts.next();
  let Some(server_token) = parts.next()
  else
    {
    return;
    };
  let Ok(mut channel) = Channel::encrypted(password, server_token, &token)
  else
    {
    return;
    };
  note(&format!("feed: perl {vehicle} up"));
  let mut write = read.into_inner();
  let mut sent = 0usize;
  for (code, text) in records
    {
    if let Ok(bytes) = channel.encode(*code, text.as_bytes())
      {
      sent += 1;
      let _ = write.write_all(&bytes);
      }
    }
  let _ = write.flush();
  note(&format!("feed: perl {vehicle} sent {sent}"));
  // Park the socket. The process exit closes it, which is what drops the
  // module's live records.
  std::mem::forget(write);
  }

/// Logs a progress line to stderr, flushed for the orchestrator to read.
fn note(text: &str)
  {
  eprintln!("{text}");
  let _ = std::io::stderr().flush();
  }

/// Builds the per-vehicle record lists: DEMO gets the `S`/`D`/`L`/`Y` records
/// plus two `H` history rows, OTHER gets the `W` record.
fn vehicles(job: &Job) -> Vec<(String, Vec<(u8, String)>)>
  {
  let mut demo = Vec::new();
  for code in ["S", "D", "L", "Y"]
    {
    if let Some(text) = job.records.get(code)
      {
      demo.push((code.as_bytes()[0], text.clone()));
      }
    }
  let mut other = Vec::new();
  if let Some(text) = job.records.get("W")
    {
    other.push((b'W', text.clone()));
    }
  // Two history rows, sent as `H` so the server stores them the way a module
  // does (`ApiV2.pm:1194`). The timestamp is the server clock, so the golden
  // compare normalises it.
  if let Some(text) = job.records.get("H")
    {
    demo.push((b'H', format!("trip,1,315360000,{text}")));
    demo.push((b'H', format!("trip,2,315360000,{text}")));
    }
  vec![("DEMO".to_string(), demo), ("OTHER".to_string(), other)]
  }

/// Logs in one vehicle as a module (`MP-C` scheme 0), sends its records, then
/// keeps the link alive with periodic pings so the live records stay connected.
async fn hold(addr: SocketAddr, vehicle: &str, password: &str, records: &[(u8, String)])
  {
  let Ok(stream) = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr)).await
  else
    {
    note(&format!("feed: connect {addr} timed out"));
    return;
    };
  let Ok(stream) = stream
  else
    {
    note(&format!("feed: connect {addr} failed"));
    return;
    };
  note(&format!("feed: {addr} connected"));
  let (read, mut write) = stream.into_split();
  let mut read = BufReader::new(read);
  let token = format!("g{vehicle}token0123456789");
  let Ok(digest) = digest_b64(password, &token)
  else
    {
    return;
    };
  let hello = format!("MP-C 0 {token} {digest} {vehicle}\r\n");
  if write.write_all(hello.as_bytes()).await.is_err()
    {
    return;
    }
  note(&format!("feed: {addr} hello sent"));
  let mut line = String::new();
  let got = tokio::time::timeout(Duration::from_secs(5), read.read_line(&mut line)).await;
  let got = match got
    {
    Ok(Ok(n)) => n,
    _ =>
      {
      note(&format!("feed: {addr} no welcome"));
      return;
      }
    };
  if got == 0
    {
    note(&format!("feed: {addr} welcome empty"));
    return;
    }
  note(&format!("feed: {addr} welcome {} bytes", got));
  let mut parts = line.split_whitespace();
  if parts.next() != Some("MP-S")
    {
    note(&format!("feed: {addr} {vehicle} rejected: {}", line.trim()));
    return;
    }
  let _ = parts.next();
  let Some(server_token) = parts.next()
  else
    {
    return;
    };
  let Ok(mut channel) = Channel::encrypted(password, server_token, &token)
  else
    {
    note(&format!("feed: {addr} {vehicle} no session key"));
    return;
    };
  note(&format!("feed: {addr} {vehicle} up, {} records", records.len()));
  for (code, text) in records
    {
    if let Ok(bytes) = channel.encode(*code, text.as_bytes())
      {
      note(&format!("feed: sent {} {} bytes", *code as char, bytes.len()));
      let _ = write.write_all(&bytes).await;
      }
    }
  // History rows are stored by the harness directly; the module only has to
  // stay connected so the live records keep their age stable.
  loop
    {
    tokio::time::sleep(Duration::from_secs(30)).await;
    if let Ok(bytes) = channel.encode(b'P', b"")
      && write.write_all(&bytes).await.is_err()
      {
      return;
      }
    }
  }
