// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §14 MQTT rows, each one tripped on the broker.

use std::net::SocketAddr;
use std::time::
  {
  Duration,
  Instant,
  };

use ovms_auth::
  {
  AuthLimits,
  HashLimits,
  LoginLimits,
  };
use ovms_core::CoreLimits;
use ovms_mqtt::Limits;
use tokio::io::
  {
  AsyncReadExt,
  AsyncWriteExt,
  };

  use super::
  {
  support::
    {
    connect_small,
    dial,
    rss_kb,
    wide,
    ARENA_SLACK_KIB,
    RSS_TRIES,
    Client,
    Got,
    Lab,
    PASS,
    },
  up,
  };

const PACKET: usize = 256 * 1024;

/// The login limits one throttle test tunes: a wide hashing queue and the
/// given per-address budget, device and interactive alike.
fn login_limits(per_ip: u32) -> AuthLimits
  {
  AuthLimits
    {
    hash: HashLimits
      {
      permits: 4,
      waiters: 8,
      wait: Duration::from_secs(30),
      },
    login: LoginLimits
      {
      failures_per_minute: 1_000,
      per_ip_per_minute: per_ip,
      // SPEC §9.2, §30 D26: the MQTT login is a device login with its own
      // per-address bucket; keep it at the interactive value these tests
      // trip on purpose.
      device_per_minute: per_ip,
      ..Default::default()
      },
    ..Default::default()
    }
  }

/// A lab with the given broker limits, listening on a fresh port.
async fn listen(limits: Limits) -> (Lab, SocketAddr)
  {
  let lab = Lab::open_both(wide(), limits).await;
  let addr = lab.listen().await;
  (lab, addr)
  }

/// Prove the normal path still works after a limit tripped: sign in,
/// publish, stay connected.
async fn healthy(addr: SocketAddr, id: &str)
  {
  let mut client = Client::login(addr, true, id, Some("alice"), Some(PASS)).await;
  assert_eq!(client.code, 0, "{id}");
  client.publish("ovms/alice/CAR1/metric/v/b/soc", b"7").await;
  assert!(client.ping().await, "{id} stayed up after a publish");
  }

/// An MQTT string: 2-byte length prefix plus UTF-8 bytes.
fn enc(text: &str) -> Vec<u8>
  {
  let bytes = text.as_bytes();
  let mut out = (bytes.len() as u16).to_be_bytes().to_vec();
  out.extend(bytes);
  out
  }

/// An MQTT remaining-length varint.
fn varint(mut n: usize) -> Vec<u8>
  {
  let mut out = Vec::new();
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
  out
  }

/// A full packet: the fixed header byte, the varint length, the body.
fn frame(kind: u8, body: &[u8]) -> Vec<u8>
  {
  let mut out = vec![kind];
  out.extend(varint(body.len()));
  out.extend(body);
  out
  }

/// The varint at the start of a packet body: `(value, bytes consumed)`.
fn varint_at(bytes: &[u8]) -> Option<(usize, usize)>
  {
  let mut n = 0usize;
  let mut shift = 0;
  for (index, byte) in bytes.iter().take(4).enumerate()
    {
    n += ((*byte & 0x7f) as usize) << shift;
    if byte & 0x80 == 0
      {
      return Some((n, index + 1));
      }
    shift += 7;
    }
  None
  }

/// A raw CONNECT packet with a chosen keepalive, clean flag and v5
/// properties, signed in as alice.
fn connect_keep(v5: bool, id: &str, keep: u16, clean: bool, props: &[u8]) -> Vec<u8>
  {
  let mut flags = 0x80 | 0x40;
  if clean
    {
    flags |= 0x02;
    }
  let mut body = enc("MQTT");
  body.push(if v5 { 5 } else { 4 });
  body.push(flags);
  body.extend(keep.to_be_bytes());
  if v5
    {
    body.extend(varint(props.len()));
    body.extend(props);
    }
  body.extend(enc(id));
  body.extend(enc("alice"));
  body.extend(enc(PASS));
  frame(0x10, &body)
  }

/// The properties of a CONNACK body, as `(id, bytes)` pairs.
fn conn_props(body: &[u8]) -> Vec<(u8, Vec<u8>)>
  {
  assert!(body.len() >= 2, "connack {body:02x?}");
  let (plen, used) = varint_at(&body[2..]).expect("property length");
  let mut index = 2 + used;
  let end = index + plen;
  let mut out = Vec::new();
  while index < end
    {
    let id = body[index];
    index += 1;
    let size = match id
      {
      0x11 | 0x27 => 4,
      0x13 | 0x21 | 0x22 => 2,
      0x24 | 0x25 | 0x28 | 0x29 | 0x2a => 1,
      other => panic!("connack property {other:#x} in {body:02x?}"),
      };
    assert!(index + size <= end, "property {id:#x} overruns");
    out.push((id, body[index..index + size].to_vec()));
    index += size;
    }
  out
  }

/// One property's bytes out of a parsed property list.
fn prop(props: &[(u8, Vec<u8>)], id: u8) -> Option<&[u8]>
  {
  props.iter().find(|item| item.0 == id).map(|item| item.1.as_slice())
  }

/// A raw QoS 0 PUBLISH packet.
fn publish_at_most(v5: bool, topic: &str, payload: &[u8]) -> Vec<u8>
  {
  let mut body = enc(topic);
  if v5
    {
    body.push(0);
    }
  body.extend(payload);
  frame(0x30, &body)
  }

/// A raw QoS 1 PUBLISH packet.
fn publish_qos1(v5: bool, pid: u16, topic: &str, payload: &[u8]) -> Vec<u8>
  {
  let mut body = enc(topic);
  body.extend(pid.to_be_bytes());
  if v5
    {
    body.push(0);
    }
  body.extend(payload);
  frame(0x32, &body)
  }

/// A raw SUBSCRIBE packet with one filter at one QoS.
fn subscribe_qos(v5: bool, pid: u16, filter: &str, qos: u8) -> Vec<u8>
  {
  let mut body = pid.to_be_bytes().to_vec();
  if v5
    {
    body.push(0);
    }
  body.extend(enc(filter));
  body.push(qos);
  frame(0x82, &body)
  }

/// A raw SUBSCRIBE packet with many filters (the per-client cap).
fn subscribe_many(v5: bool, filters: &[String]) -> Vec<u8>
  {
  let mut body = 1u16.to_be_bytes().to_vec();
  if v5
    {
    body.push(0);
    }
  for filter in filters
    {
    body.extend(enc(filter));
    body.push(0);
    }
  frame(0x82, &body)
  }

/// The granted QoS codes of a SUBACK body, v3 or v5 shape.
fn suback_codes(body: &[u8], v5: bool) -> Vec<u8>
  {
  if !v5
    {
    return body.get(2..).unwrap_or_default().to_vec();
    }
  let (plen, used) = varint_at(body.get(2..).unwrap_or_default()).unwrap_or((0, 1));
  let start = 2 + used + plen;
  body.get(start..).unwrap_or_default().to_vec()
  }

/// The packet id of a PUBACK/PUBCOMP body.
fn packet_id_of(body: &[u8]) -> u16
  {
  let tlen = u16::from_be_bytes([body[0], body[1]]) as usize;
  let index = 2 + tlen;
  u16::from_be_bytes([body[index], body[index + 1]])
  }

/// The topic-alias property (0x23) of a PUBLISH body, if present.
fn publish_alias_of(body: &[u8]) -> Option<u16>
  {
  if body.len() < 2
    {
    return None;
    }
  let tlen = u16::from_be_bytes([body[0], body[1]]) as usize;
  let mut index = 2 + tlen;
  let (plen, used) = varint_at(body.get(index..)?)?;
  index += used;
  let end = index + plen;
  let props = body.get(index..end)?;
  let mut cursor = 0;
  while cursor < props.len()
    {
    let id = props[cursor];
    cursor += 1;
    if id == 0x23 && cursor + 2 <= props.len()
      {
      return Some(u16::from_be_bytes([props[cursor], props[cursor + 1]]));
      }
    let size = match id
      {
      0x02 | 0x0b => 4,
      0x01 | 0x23 => 2,
      _ => return None,
      };
    cursor += size;
    }
  None
  }

/// Whether the peer closed the connection (or errored) within 2 s.
async fn read_closed(stream: &mut tokio::net::TcpStream) -> bool
  {
  let mut buf = [0u8; 8];
  matches!(tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await, Ok(Ok(0)) | Ok(Err(_)))
  }

#[tokio::test]
async fn limit_mqtt_packet_256k()
  {
  let (_lab, addr) = up().await;
  let topic = "ovms/alice/n";
  for v5 in [false, true]
    {
    let mut client = Client::login(addr, v5, &format!("pkt{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(client.code, 0, "v5={v5}");
    let overhead = enc(topic).len() + usize::from(v5);
    let payload = vec![b'x'; PACKET - overhead];
    let packet = publish_at_most(v5, topic, &payload);
    let remaining = varint_at(&packet[1..]).expect("varint").0;
    assert_eq!(remaining, PACKET, "just under is a {PACKET}-byte remaining length");
    client.push(&packet).await;
    assert!(client.ping().await, "v5={v5} just under was refused");
    let over = {
      let mut header = vec![0x30u8];
      header.extend(varint(PACKET + 1));
      header
      };
    client.push(&over).await;
    match client.within(Duration::from_secs(2)).await
      {
      Got::Packet(0xe0, body) if v5 => assert!(body.first() == Some(&0x95), "v5 disconnect {body:02x?}"),
      Got::Closed if !v5 => {}
      Got::Packet(0xe0, _) if !v5 => panic!("v3 sent a DISCONNECT"),
      other => panic!("v5={v5} just over: {other:?}"),
      }
    }
  healthy(addr, "after-packet").await;
  }

#[tokio::test]
async fn limit_mqtt_remaining_length_80_80_80_7f()
  {
  let (_lab, addr) = up().await;
  let bomb = [0x30u8, 0x80, 0x80, 0x80, 0x7f];
  // The size is of the whole test process, and other tests run beside this
  // one. Growth of the bomb itself comes back on every try, theirs does not.
  let mut grew = u64::MAX;
  for _ in 0..RSS_TRIES
    {
    let before = rss_kb();
    let mut raw = dial(addr).await;
    raw.write_all(&bomb).await.expect("bomb");
    assert!(read_closed(&mut raw).await, "a remaining-length bomb before CONNECT stayed open");
    let mut client = Client::login(addr, true, "bomb", Some("alice"), Some(PASS)).await;
    assert_eq!(client.code, 0);
    client.push(&bomb).await;
    match client.within(Duration::from_secs(2)).await
      {
      Got::Packet(0xe0, body) => assert_eq!(body.first(), Some(&0x95), "disconnect {body:02x?}"),
      other => panic!("bomb after CONNECT: {other:?}"),
      }
    let mut plain = Client::login(addr, false, "bomb3", Some("alice"), Some(PASS)).await;
    assert_eq!(plain.code, 0);
    plain.push(&bomb).await;
    assert!(matches!(plain.within(Duration::from_secs(2)).await, Got::Closed), "v3 kept the bomb connection");
    grew = grew.min(rss_kb().saturating_sub(before));
    if grew < (32 * 1024 + ARENA_SLACK_KIB) as u64
      {
      break;
      }
    }
  // The arena pool (4 permits x 19 MiB, SPEC §9.2) may warm inside this
  // window; the scenario's own growth stays under the old budget.
  assert!(grew < (32 * 1024 + ARENA_SLACK_KIB) as u64, "rss grew {grew} KiB on a ~254 MiB remaining length");
  healthy(addr, "after-bomb").await;
  }

#[tokio::test]
async fn limit_mqtt_subscriptions_per_client_100()
  {
  let limits = Limits::from_config(64, 30, 60);
  assert_eq!(limits.max_subscriptions, 100);
  let (_lab, addr) = listen(limits).await;
  let filters: Vec<String> = (0..101).map(|index| format!("ovms/alice/s{index}")).collect();
  for v5 in [false, true]
    {
    let mut client = Client::login(addr, v5, &format!("subs{v5}"), Some("alice"), Some(PASS)).await;
    assert_eq!(client.code, 0, "v5={v5}");
    client.push(&subscribe_many(v5, &filters)).await;
    let body = match client.within(Duration::from_secs(5)).await
      {
      Got::Packet(0x90, body) => body,
      other => panic!("v5={v5} suback: {other:?}"),
      };
    let codes = suback_codes(&body, v5);
    assert_eq!(codes.len(), 101, "v5={v5} {codes:02x?}");
    assert!(codes[..100].iter().all(|code| *code == 0), "v5={v5} {codes:02x?}");
    assert_eq!(codes[100], 0x80, "v5={v5} 101st filter {codes:02x?}");
    assert!(client.ping().await, "v5={v5} the 101st filter dropped the connection");
    }
  healthy(addr, "after-subs").await;
  }

#[tokio::test]
async fn limit_mqtt_inflight_32()
  {
  let limits = Limits::from_config(64, 30, 60);
  assert_eq!(limits.max_inflight, 32);
  let (_lab, addr) = listen(limits).await;
  let mut sub = Client::login(addr, true, "inflight", Some("alice"), Some(PASS)).await;
  sub.push(&subscribe_qos(true, 1, "ovms/alice/in/#", 1)).await;
  match sub.within(Duration::from_secs(2)).await
    {
    Got::Packet(0x90, body) => assert_eq!(suback_codes(&body, true), vec![0x01]),
    other => panic!("subscribe {other:?}"),
    }
  let mut publisher = Client::login(addr, true, "ifpub", Some("alice"), Some(PASS)).await;
  for pid in 1u16..=33
    {
    publisher.push(&publish_qos1(true, pid, &format!("ovms/alice/in/{pid}"), b"m")).await;
    match publisher.within(Duration::from_secs(2)).await
      {
      Got::Packet(0x40, _) => {}
      other => panic!("puback {pid}: {other:?}"),
      }
    }
  let mut seen = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(3);
  while seen.len() < 32 && Instant::now() < deadline
    {
    match sub.within(Duration::from_millis(400)).await
      {
      Got::Packet(kind, body) if kind & 0xf0 == 0x30 => seen.push(packet_id_of(&body)),
      Got::Wait => break,
      other => panic!("deliver {other:?}"),
      }
    }
  assert_eq!(seen.len(), 32, "in-flight window sent {seen:?}");
  assert!(matches!(sub.within(Duration::from_millis(300)).await, Got::Wait), "the 33rd was sent");
  sub.push(&frame(0x40, &seen[0].to_be_bytes())).await;
  match sub.within(Duration::from_secs(2)).await
    {
    Got::Packet(kind, _) if kind & 0xf0 == 0x30 => {}
    other => panic!("acked window did not release the queued publish: {other:?}"),
    }
  healthy(addr, "after-inflight").await;
  }

#[tokio::test]
async fn limit_mqtt_mqueue_8192()
  {
  let mut limits = Limits::from_config(64, 30, 60);
  assert_eq!(limits.max_mqueue_len, 8192);
  limits.max_mqueue_len = 2;
  let (lab, addr) = listen(limits).await;
  let mut slow = Client::from_plain(connect_small(addr), true, "mq", Some("alice"), Some(PASS)).await;
  assert_eq!(slow.subscribe("ovms/alice/q/#").await, 0);
  let mut fast = Client::login(addr, true, "mqpub", Some("alice"), Some(PASS)).await;
  let before = lab.broker.qos0_drops();
  let blob = vec![b'q'; 4096];
  for index in 0..8
    {
    fast.publish(&format!("ovms/alice/q/{index}"), &blob).await;
    }
  tokio::time::sleep(Duration::from_millis(300)).await;
  let queued = lab.broker.queue_len("mq").await.expect("queue");
  assert!(queued <= 2, "mqueue held {queued}");
  assert!(lab.broker.qos0_drops() > before, "qos 0 drops did not move");
  healthy(addr, "after-mqueue").await;
  }

#[tokio::test]
async fn limit_mqtt_topic_aliases_32()
  {
  let limits = Limits::from_config(64, 30, 60);
  assert_eq!(limits.max_topic_aliases, 32);
  let (_lab, addr) = listen(limits).await;
  let mut asked = vec![0x22];
  asked.extend(100u16.to_be_bytes());
  let (mut client, connack) = Client::connected(addr, true, "alias", &connect_keep(true, "alias", 60, true, &asked)).await;
  assert_eq!(client.code, 0);
  let props = conn_props(&connack);
  assert_eq!(prop(&props, 0x22), Some(&[0x00, 32][..]), "CONNACK topic alias maximum {props:?}");
  let mut publish = enc("ovms/alice/t");
  let alias = 33u16.to_be_bytes();
  let properties = [0x23, alias[0], alias[1]];
  publish.extend(varint(properties.len()));
  publish.extend(properties);
  publish.extend(b"z");
  client.push(&frame(0x30, &publish)).await;
  match client.within(Duration::from_secs(2)).await
    {
    Got::Packet(0xe0, body) => assert_eq!(body.first(), Some(&0x94), "disconnect {body:02x?}"),
    other => panic!("alias 33: {other:?}"),
    }
  let (mut watcher, ack) = Client::connected(addr, true, "watch", &connect_keep(true, "watch", 60, true, &asked)).await;
  assert_eq!(watcher.code, 0);
  assert_eq!(prop(&conn_props(&ack), 0x22), Some(&[0x00, 32][..]));
  watcher.push(&subscribe_qos(true, 1, "ovms/alice/z/#", 0)).await;
  match watcher.within(Duration::from_secs(2)).await
    {
    Got::Packet(0x90, _) => {}
    other => panic!("watch subscribe {other:?}"),
    }
  let mut sender = Client::login(addr, true, "asend", Some("alice"), Some(PASS)).await;
  for index in 0..40
    {
    sender.publish(&format!("ovms/alice/z/t{index:02}"), b"1").await;
    }
  let mut aliases = Vec::new();
  let deadline = Instant::now() + Duration::from_secs(3);
  while aliases.len() < 40 && Instant::now() < deadline
    {
    match watcher.within(Duration::from_millis(400)).await
      {
      Got::Packet(kind, body) if kind & 0xf0 == 0x30 => aliases.push(publish_alias_of(&body)),
      Got::Wait => break,
      other => panic!("alias deliver {other:?}"),
      }
    }
  assert_eq!(aliases.len(), 40, "server publishes {aliases:?}");
  let mut used = Vec::new();
  for alias in aliases.into_iter().flatten()
    {
    assert!(alias <= 32, "server alias {alias}");
    if !used.contains(&alias)
      {
      used.push(alias);
      }
    }
  assert!(used.len() <= 32, "distinct server aliases {used:?}");
  assert!(!used.is_empty(), "the server never sent a topic alias");
  healthy(addr, "after-alias").await;
  }

#[tokio::test]
async fn limit_mqtt_keepalive_min_30()
  {
  let limits = Limits::from_config(64, 30, 60);
  assert_eq!(limits.min_keepalive, 30);
  let (_lab, addr) = listen(limits).await;
  for (v5, keep, want) in [(false, 0u16, 0x03u8), (true, 0, 0x88), (false, 5, 0x03)]
    {
    let (client, _) = Client::connected(addr, v5, &format!("ka{v5}{keep}"), &connect_keep(v5, &format!("ka{v5}{keep}"), keep, true, &[])).await;
    assert_eq!(client.code, want, "v5={v5} keepalive {keep}");
    }
  let (mut held, connack) = Client::connected(addr, true, "ka5", &connect_keep(true, "ka5", 5, true, &[])).await;
  assert_eq!(held.code, 0);
  assert_eq!(prop(&conn_props(&connack), 0x13), Some(&[0x00, 30][..]), "Server Keep Alive {connack:02x?}");
  assert!(held.ping().await, "a raised keepalive of 30 still answers ping");
  drop(held);
  let mut small = Limits::from_config(64, 30, 60);
  small.min_keepalive = 10;
  let (_lab, addr) = listen(small).await;
  let (mut timed, connack) = Client::connected(addr, true, "ka10", &connect_keep(true, "ka10", 5, true, &[])).await;
  assert_eq!(timed.code, 0);
  assert_eq!(prop(&conn_props(&connack), 0x13), Some(&[0x00, 10][..]), "configured floor is the Server Keep Alive");
  let opened = Instant::now();
  while opened.elapsed() < Duration::from_secs(11)
    {
    if let Got::Closed = timed.within(Duration::from_millis(250)).await
      {
      panic!("closed after {:?}, before 10 × 1.5", opened.elapsed());
      }
    }
  let mut closed = false;
  while opened.elapsed() < Duration::from_secs(20)
    {
    if matches!(timed.within(Duration::from_millis(300)).await, Got::Closed)
      {
      closed = true;
      break;
      }
    }
  assert!(closed, "the idle timer was not about 15 s (10 × 1.5)");
  let (client, _) = Client::connected(addr, false, "ka3", &connect_keep(false, "ka3", 5, true, &[])).await;
  assert_eq!(client.code, 0x03, "v3 below the floor is CONNACK 0x03");
  healthy(addr, "after-keepalive").await;
  }

#[tokio::test]
async fn limit_mqtt_session_expiry_0()
  {
  let (lab, addr) = up().await;
  let mut expiry = vec![0x11];
  expiry.extend(3600u32.to_be_bytes());
  let (mut client, connack) = Client::connected(addr, true, "sess", &connect_keep(true, "sess", 60, true, &expiry)).await;
  assert_eq!(client.code, 0);
  assert_eq!(prop(&conn_props(&connack), 0x11), Some(&[0, 0, 0, 0][..]), "Session Expiry Interval {connack:02x?}");
  assert_eq!(connack[0] & 0x01, 0, "session present");
  client.push(&subscribe_qos(true, 1, "ovms/alice/away", 1)).await;
  let _ = client.within(Duration::from_secs(2)).await;
  client.disconnect().await;
  drop(client);
  let deadline = Instant::now() + Duration::from_secs(3);
  while lab.broker.session_count() != 0
    {
    assert!(Instant::now() < deadline, "a zero session expiry kept the session");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let mut other = Client::login(addr, true, "awaypub", Some("alice"), Some(PASS)).await;
  other.push(&publish_qos1(true, 7, "ovms/alice/away", b"while-away")).await;
  let _ = other.within(Duration::from_secs(2)).await;
  let (mut again, connack) = Client::connected(addr, true, "sess", &connect_keep(true, "sess", 60, false, &expiry)).await;
  assert_eq!(again.code, 0);
  assert_eq!(connack[0] & 0x01, 0, "session present after disconnect {connack:02x?}");
  assert_eq!(prop(&conn_props(&connack), 0x11), Some(&[0, 0, 0, 0][..]));
  assert!(matches!(again.within(Duration::from_millis(300)).await, Got::Wait), "a publish from while the client was away was queued");
  healthy(addr, "after-session").await;
  }

#[tokio::test]
async fn limit_mqtt_write_timeout_30s()
  {
  let mut limits = Limits::from_config(64, 30, 60);
  assert_eq!(limits.write_timeout, Duration::from_secs(30));
  limits.write_timeout = Duration::from_secs(1);
  // This test is about the write timeout, not the D25 inbound rate, so the
  // bucket is off: the flood would otherwise only measure the throttle.
  limits.messages_per_second = 0;
  limits.bytes_per_second = 0;
  let (_lab, addr) = listen(limits).await;
  let mut slow = Client::from_plain(connect_small(addr), true, "wt", Some("alice"), Some(PASS)).await;
  assert_eq!(slow.subscribe("ovms/alice/w/#").await, 0);
  let mut fast = Client::login(addr, true, "wtpub", Some("alice"), Some(PASS)).await;
  #[cfg(unix)]
  let started = Instant::now();
  let body = vec![b'w'; 180 * 1024];
  for _ in 0..16
    {
    fast.publish("ovms/alice/w/x", &body).await;
    }
  tokio::time::sleep(Duration::from_millis(400)).await;
  slow.plain().write_all(&[0xc0, 0x00]).await.expect("dropped before the write timeout");
  // SO_RCVBUF is not honoured on Windows, so a subscriber that never reads
  // does not stall the broker write there. The timeout value itself is
  // asserted above from Limits::from_config on every OS.
  #[cfg(unix)]
    {
    let left = Duration::from_millis(1800).saturating_sub(started.elapsed());
    tokio::time::sleep(left).await;
    let mut closed = false;
    while started.elapsed() < Duration::from_secs(4)
      {
      if let Got::Closed = slow.within(Duration::from_millis(200)).await
        {
        closed = true;
        break;
        }
      }
    let elapsed = started.elapsed();
    assert!(closed, "a client that never reads was still up after {elapsed:?}");
    assert!(elapsed >= Duration::from_millis(700) && elapsed < Duration::from_secs(4), "write timeout elapsed {elapsed:?}");
    }
  healthy(addr, "after-write").await;
  }

/// SPEC §9.2: the failed-login throttle is keyed by (account, source) only.
/// On MQTT the source is the socket peer, so this test proves the account
/// half of the key against the real broker: alice's failures do not slow
/// bob, and alice stays throttled from this source with the right password.
/// The per-source half of the key is the shared throttle module, proven in
/// the auth crate (`throttle_is_per_account_and_source`) and on the wire on
/// the interfaces that can vary the source (PROXY, X-Forwarded-For).
#[tokio::test]
async fn throttle_is_per_account_and_source_mqtt()
  {
  let limits = AuthLimits
    {
    hash: HashLimits
      {
      permits: 4,
      waiters: 8,
      wait: Duration::from_secs(30),
      },
    login: LoginLimits
      {
      failures_per_minute: 5,
      per_ip_per_minute: 10,
      ..Default::default()
      },
    ..Default::default()
    };
  let lab = Lab::open_both(limits, Limits::from_config(64, 30, 60)).await;
  let addr = lab.listen().await;
  // The normal path first: the right password signs in, twice, without
  // spending anything.
  for id in ["ok1", "ok2"]
    {
    let ok = Client::login(addr, true, id, Some("alice"), Some(PASS)).await;
    assert_eq!(ok.code, 0, "{id}");
    }
  // 20 bad logins for alice from this source: the first five are bad
  // credentials, the rest are throttled.
  for index in 0..20
    {
    let bad = Client::login(addr, true, &format!("bad{index}"), Some("alice"), Some("wrong-password")).await;
    if index < 5
      {
      assert_eq!(bad.code, 0x86, "failure {index}");
      }
    else
      {
      assert_eq!(bad.code, 0x88, "failure {index} is throttled");
      }
    }
  // No account-wide block: bob signs in at once.
  let bob = Client::login(addr, true, "bob", Some("bob"), Some(PASS)).await;
  assert_eq!(bob.code, 0, "another account is not slowed");
  // alice from this source stays throttled, with the right password.
  let alice = Client::login(addr, true, "again", Some("alice"), Some(PASS)).await;
  assert_eq!(alice.code, 0x88, "alice stays throttled from this source");
  }

#[tokio::test]
async fn limit_mqtt_login_throttle()
  {  for v5 in [false, true]
    {
    let lab = Lab::open_both(login_limits(10), Limits::from_config(64, 30, 60)).await;
    let addr = lab.listen().await;
    for index in 0..5
      {
      let client = Client::login(addr, v5, &format!("good{v5}{index}"), Some("alice"), Some(PASS)).await;
      assert_eq!(client.code, 0, "v5={v5} good {index}");
      }
    let bad = if v5 { 0x86 } else { 0x04 };
    let down = if v5 { 0x88 } else { 0x03 };
    for index in 0..10
      {
      let client = Client::login(addr, v5, &format!("bad{v5}{index}"), Some("alice"), Some("wrong-password")).await;
      assert_eq!(client.code, bad, "v5={v5} failure {index} was {:#04x}", client.code);
      assert_ne!(client.code, down);
      assert_ne!(client.code, if v5 { 0x87 } else { 0x05 });
      }
    let client = Client::login(addr, v5, &format!("stop{v5}"), Some("alice"), Some("wrong-password")).await;
    assert_eq!(client.code, down, "v5={v5} 11th bad login {:#04x}", client.code);
    }
  }

#[tokio::test]
async fn limit_mqtt_commands_rate()
  {
  let defaults = CoreLimits::default();
  assert_eq!(defaults.commands_per_minute_per_vehicle, 30);
  assert_eq!(defaults.commands_per_minute_per_principal, 30);
  let (lab, addr) = up().await;
  let mut limits = lab.core.limits();
  limits.commands_per_minute_per_vehicle = 2;
  limits.commands_per_minute_per_principal = 100;
  lab.core.set_limits(limits);
  let mut direct = 0u32;
  while lab.core.commands().charge("PROBE", "user:probe") && direct < 10
    {
    direct += 1;
    }
  assert_eq!(direct, 2, "direct charge of a 2/min bucket");
  assert_eq!(offline_before_limit(&addr, "veh").await, 2, "vehicle bucket");
  let mut limits = lab.core.limits();
  limits.commands_per_minute_per_vehicle = 100;
  limits.commands_per_minute_per_principal = 2;
  lab.core.set_limits(limits);
  assert_eq!(offline_before_limit(&addr, "who").await, 2, "principal bucket");
  healthy(addr, "after-commands").await;
  }

/// Count the offline answers before the command rate limit trips; the
/// caller proves the normal path ran first.
async fn offline_before_limit(addr: &SocketAddr, tag: &str) -> usize
  {
  let mut app = Client::login(*addr, true, &format!("cmd{tag}"), Some("alice"), Some(PASS)).await;
  let mut offline = 0usize;
  for index in 0..6
    {
    let id = format!("{tag}{index}");
    assert_eq!(app.subscribe(&format!("ovms/alice/CAR1/client/phone/response/{id}")).await, 0);
    app.publish(&format!("ovms/alice/CAR1/client/phone/command/{id}"), b"stat").await;
    let mut replies = Vec::new();
    let first = app.next_publish(Duration::from_secs(2)).await.expect("reply");
    replies.push(String::from_utf8_lossy(&first.payload).into_owned());
    while let Some(extra) = app.next_publish(Duration::from_millis(200)).await
      {
      replies.push(String::from_utf8_lossy(&extra.payload).into_owned());
      }
    assert_eq!(replies.len(), 1, "{tag} {index} replies {replies:?}");
    if replies[0] == "ERROR: vehicle offline"
      {
      offline += 1;
      continue;
      }
    assert_eq!(replies[0], "ERROR: rate limited", "{tag} {index}");
    return offline;
    }
  panic!("{tag} was not rate limited after {offline} offline replies");
  }

#[test]
fn limit_mqtt_rows_all_have_tests()
  {
  let spec_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../SPEC.md");
  let spec = std::fs::read_to_string(&spec_path).expect("SPEC.md");
  let section = spec.split("## 15.").next().and_then(|text| text.split("## 14.").nth(1)).expect("section 14");
  let mut rows = Vec::new();
  for line in table_after(section, "**Connections**")
    {
    if line.to_ascii_lowercase().contains("mqtt")
      {
      rows.push(line);
      }
    }
  for line in table_after(section, "**Timeouts**")
    {
    if line.to_ascii_lowercase().contains("mqtt")
      {
      rows.push(line);
      }
    }
  rows.extend(table_after(section, "**MQTT**"));
  assert!(section.contains("`80 80 80 7F`"), "the remaining-length sentence left section 14");
  let mut names = Vec::new();
  for row in &rows
    {
    let Some(tests) = tests_for(row)
    else
      {
      panic!("no limit_mqtt_* test mapped to {row}");
      };
    names.extend(tests);
    }
  names.push("limit_mqtt_remaining_length_80_80_80_7f");
  let blob = rust_sources();
  let mut missing = Vec::new();
  for name in names
    {
    let needle = format!("fn {name}(");
    let Some(start) = blob.find(&needle)
    else
      {
      missing.push(name.to_string());
      continue;
      };
    let head = &blob[start.saturating_sub(200)..start];
    if head.contains("#[ignore]")
      {
      missing.push(format!("{name} is ignored"));
      }
    }
  assert!(missing.is_empty(), "mapped tests missing from the tree: {missing:?}");
  }

/// The SPEC §14 row to the `limit_mqtt_*` tests that trip it; `None` for a
/// row another crate's suite owns.
fn tests_for(row: &str) -> Option<&'static [&'static str]>
  {
  if row.contains("Connections per listener")
    {
    return Some(&["limit_mqtt_connections", "limit_mqtt_connections_includes_ws"]);
    }
  if row.contains("MQTT CONNECT")
    {
    return Some(&["limit_mqtt_connect_seconds"]);
    }
  if row.contains("| Packet |")
    {
    return Some(&["limit_mqtt_packet_256k"]);
    }
  if row.contains("Retained payload outside")
    {
    return Some(&["limit_mqtt_retained_payload"]);
    }
  if row.contains("Subscriptions per client")
    {
    return Some(&["limit_mqtt_subscriptions_per_client_100"]);
    }
  if row.contains("In-flight messages")
    {
    return Some(&["limit_mqtt_inflight_32"]);
    }
  if row.contains("max_mqueue_len")
    {
    return Some(&["limit_mqtt_mqueue_8192"]);
    }
  if row.contains("Delivery queue per session")
    {
    return Some(&["limit_mqtt_queue_bytes_8mib"]);
    }
  if row.contains("App peers per vehicle")
    {
    return Some(&["limit_mqtt_app_peers_32"]);
    }
  if row.contains("WebSocket message")
    {
    return Some(&["limit_mqtt_packet_256k"]);
    }
  if row.contains("retained_per_subscribe")
    {
    return Some(&["limit_mqtt_retained_per_subscribe_5000"]);
    }
  if row.contains("Topic aliases")
    {
    return Some(&["limit_mqtt_topic_aliases_32"]);
    }
  if row.contains("Minimum keepalive")
    {
    return Some(&["limit_mqtt_keepalive_min_30"]);
    }
  if row.contains("max_session_expiry_interval")
    {
    return Some(&["limit_mqtt_session_expiry_0"]);
    }
  if row.contains("Retained bytes per user")
    {
    return Some(&["limit_mqtt_retained_bytes_per_user"]);
    }
  None
  }

/// The table rows under one SPEC heading, header and rule lines dropped.
fn table_after(section: &str, heading: &str) -> Vec<String>
  {
  let start = section.find(heading).unwrap_or_else(|| panic!("missing {heading}"));
  let mut rows = Vec::new();
  let mut seen = false;
  for line in section[start + heading.len()..].lines()
    {
    if seen && (line.starts_with("**") || line.starts_with('#'))
      {
      break;
      }
    if !line.starts_with('|')
      {
      if seen
        {
        break;
        }
      continue;
      }
    seen = true;
    if line.chars().all(|ch| matches!(ch, '|' | ' ' | '-' | ':'))
      || line.contains("Limit") && line.contains("Default")
      || line.contains("What") && line.contains("Timeout")
      {
      continue;
      }
    rows.push(line.to_string());
    }
  assert!(!rows.is_empty(), "{heading} table was empty");
  rows
  }

/// All Rust sources of the crates and rmqtt's own tests, concatenated, so
/// the mapping test can prove each named test exists and is not ignored.
fn rust_sources() -> String
  {
  let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
  let mut out = String::new();
  for dir in ["crates", "third_party/rmqtt/tests"]
    {
    collect(&root.join(dir), &mut out);
    }
  out
  }

/// Walk a directory tree and append every `.rs` file's text, skipping
/// `target/`.
fn collect(dir: &std::path::Path, out: &mut String)
  {
  let entries = match std::fs::read_dir(dir)
    {
    Ok(entries) => entries,
    Err(_) => return,
    };
  for entry in entries.flatten()
    {
    let path = entry.path();
    if path.is_dir()
      {
      if path.file_name().is_some_and(|name| name == "target")
        {
        continue;
        }
      collect(&path, out);
      }
    else if path.extension().is_some_and(|ext| ext == "rs")
      && let Ok(text) = std::fs::read_to_string(&path)
      {
      out.push_str(&text);
      }
    }
  }
