// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Fixture checks for the scheme `0x30` session and the metric canonical form.

use ovms_v2::
  {
  classify,
  encode,
  code_stored,
  group_count_ok,
  group_message_ok,
  history_day,
  history_since,
  history_stamp,
  history_window,
  server_owned,
  login_order,
  notify_type,
  parse,
  parse_app_login,
  parse_fanout,
  parse_scheme0,
  render,
  render_metrics_in,
  server_hello,
  unpack,
  verify_client,
  Channel,
  ClientTokens,
  FirstKind,
  Message,
  Unit,
  V2Error,
  GROUPS_PER_VEHICLE,
  GROUP_MESSAGE_MAX,
  };

const FIXTURE: &str = include_str!("../fixtures/module-scheme30.txt");
const PASSWORD: &str = "carpass";
const CLIENT: &str = "abcdefghijklmnopqrstuv";
const SERVER: &str = "0123456789ABCDEFGHIJKL";

/// Read one `key value` line from the captured fixture; panics if absent.
fn field(key: &str) -> &'static str
  {
  FIXTURE.lines().find_map(|line|
    {
    if line.starts_with('#') || line.is_empty()
      {
      return None;
      }
    match line.split_once(' ')
      {
      Some((name, value)) if name == key => Some(value),
      None if line == key => Some(""),
      _ => None,
      }
    }).unwrap_or_else(|| panic!("missing fixture {key}"))
  }

/// Assert `unpack` then `render` reproduces the original record: raw
/// `v2.<code>.<index>` slots byte-for-byte, converted fields within 1e-4.
fn same(code: u8, original: &str)
  {
  let record = unpack(code, original, Unit::Km);
  let rendered = render(&record);
  let left: Vec<&str> = rendered.split(',').collect();
  let right: Vec<&str> = original.split(',').collect();
  for (index, wire) in right.iter().enumerate()
    {
    let got = left.get(index).copied().unwrap_or("0");
    if v2_index(code, index)
      {
      assert_eq!(got, *wire, "{code} v2.{index}");
      }
    else if let (Ok(a), Ok(b)) = (got.parse::<f64>(), wire.parse::<f64>())
      {
      let scale = b.abs().max(1.0);
      assert!((a - b).abs() / scale < 1e-4, "{code}[{index}] {got} vs {wire}");
      }
    else
      {
      assert_eq!(got, *wire, "{code}[{index}]");
      }
    }
  for extra in left.iter().skip(right.len())
    {
    assert!(extra.is_empty() || *extra == "0", "extra {extra}");
    }
  }

/// Whether record column `index` is module-owned (`v2.<code>.<index>`),
/// so the round trip must reproduce it byte for byte.
fn v2_index(code: u8, index: usize) -> bool
  {
  match code
    {
    b'S' => matches!(index, 1 | 10 | 17 | 24 | 25 | 26 | 30),
    b'D' => matches!(index, 2 | 12 | 13),
    b'F' => index == 3,
    b'W' => index == 8,
    _ => false,
    }
  }

#[test]
fn perl_fixture_decrypts_the_session()
  {
  verify_client(PASSWORD, CLIENT, field("client_digest")).expect("client");
  let hello = format!("MP-C 0 {CLIENT} {} DEMO extra", field("client_digest"));
  let parsed = parse_scheme0(&hello).expect("hello");
  assert_eq!(parsed.kind, FirstKind::Module);
  assert_eq!(parsed.vehicle_id, "DEMO");
  assert_eq!(parsed.extra, "extra");
  let welcome = server_hello(PASSWORD, CLIENT, Some(SERVER)).expect("server");
  assert_eq!(welcome.welcome, format!("MP-S 0 {SERVER} {}", field("server_digest")));
  assert_eq!(hex(welcome.key.as_bytes()), field("session_key"));
  let mut channel = Channel::encrypted(PASSWORD, SERVER, CLIENT).expect("channel");
  let lines =
    [
    (field("wire_s"), field("payload_s"), b'S'),
    (field("wire_l"), field("payload_l"), b'L'),
    (field("wire_a"), field("payload_a"), b'a'),
    (field("paranoid_wire"), "", b'E'),
    ];
  for (wire, payload, code) in lines
    {
    let frame = channel.decode(wire.as_bytes()).expect("decode");
    assert_eq!(frame.code, code);
    if code == b'E'
      {
      let body = String::from_utf8(frame.payload).expect("utf8");
      assert!(body.starts_with("MS"));
      assert!(matches!(parse(code, &body), Message::Paranoid { .. }));
      }
    else
      {
      assert_eq!(frame.payload, payload.as_bytes());
      let text = String::from_utf8(frame.payload).expect("utf8");
      let message = parse(code, &text);
      let (out_code, out_body) = encode(&message).expect("encode");
      assert_eq!(out_code, code);
      assert_eq!(out_body, text);
      }
    }
  let mut tokens = ClientTokens::new();
  tokens.observe("DEMO", CLIENT, 0).expect("remember");
  assert_eq!(tokens.observe("DEMO", CLIENT, 1), Err(V2Error::Replay));
  }

/// Lowercase hex, for comparing the session key with the fixture.
fn hex(bytes: &[u8]) -> String
  {
  bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  }

#[test]
fn render_unpack_matches_numerically_in_kilometres()
  {
  let status = "80,K,240,10.5,charging,standard,200,180,32,0,0,15,13,1,0,0,0,0,180,60,45,160,80,0,0,0,0,45,60,250,0,0,380,98,7.5,90,20,60,1.2,10,75,-1";
  same(b'S', status);
  same(b'D', "129,8,5,25,30,22,10,100,0,0,21,1,1,1,12.6,2,12.8,1,24,0,20");
  same(b'L', "22.300000,114.170000,90,10,1,1,30.0,12,a,5.000,1.200,0.300,0,0,A,8,1.2,30.0,1");
  same(b'F', "3.3.005,5YJSA1E26HF000001,18,0,DEMO,carrier,-1,-1,ovms,auto,wifi");
  same(b'W', "33,22,33,22,33,22,33,22,1");
  same(b'X', "0,0,0,0,0,0,,stopped,,standard,0,0,0,0,0,0,0,0,0,0,0,0,0,-1");
  let tyres = "4,FL,FR,RL,RR,4,220.0,230.0,220.0,230.0,1,4,30.0,31.0,30.0,31.0,1,0,-1,0,-1,4,0,1,2,3,1";
  assert_eq!(render(&unpack(b'Y', tyres, Unit::Km)), tyres);
  let doors = unpack(b'D', "129", Unit::Km);
  assert!(doors.metrics.iter().any(|(name, value)| name == "v.d.fl" && value == "yes"));
  assert!(doors.metrics.iter().any(|(name, value)| name == "v.e.on" && value == "yes"));
  assert!(doors.metrics.iter().any(|(name, value)| name == "v.d.fr" && value == "no"));
  let firmware = unpack(b'F', "3.3;1,VIN;1,1,0,DEMO,net,1,2,hw,mode,wifi", Unit::Km);
  assert!(firmware.metrics.iter().any(|(name, value)| name == "m.version" && value == "3.3,1"));
  assert!(firmware.metrics.iter().any(|(name, value)| name == "m.net.type" && value == "wifi"));
  let opaque = unpack(b'Q', "custom", Unit::Km);
  assert_eq!(opaque.metrics, vec![("v2.Q".to_string(), "custom".to_string())]);
  assert!(unpack(b'V', "C1-49", Unit::Km).metrics.iter().any(|(name, _)| name == "v2.V"));
  assert!(unpack(0x01, "x", Unit::Km).dropped);
  assert_eq!(login_order(b"WFDS"), b"FSDW");
  let mut charging = unpack(b'S', "0,K", Unit::Km);
  charging.metrics.push(("v.c.charging".to_string(), "yes".to_string()));
  charging.metrics.push(("v.b.power".to_string(), "5".to_string()));
  charging.metrics.push(("v.c.state".to_string(), "charging".to_string()));
  let rendered = render(&charging);
  let fields: Vec<&str> = rendered.split(',').collect();
  assert_eq!(fields[1], "K");
  assert_eq!(fields[13], "1");
  assert_eq!(fields[31], "-5");
  }

#[test]
fn every_message_code_round_trips()
  {
  let samples =
    [
    (b'S', "80,K"),
    (b'D', "129"),
    (b'L', "1,2"),
    (b'F', "3.3,vin"),
    (b'W', "1,2,3,4,5,6,7,8,1"),
    (b'Y', "0"),
    (b'X', "0"),
    (b'V', "C1"),
    (b'P', "ICharge started"),
    (b'P', "EDEMO,1,2"),
    (b'P', "Aalert"),
    (b'H', "*-OVM-Utilisation,1,86400,2026-12-12,12"),
    (b'h', "1,0,*-OVM-Utilisation,1,86400,2026-12-12,12"),
    (b'h', "7"),
    (b'p', "ios,apns,sandbox,DEMO,vehicle-pass,0011"),
    (b'p', "android,gcm,simple,demo-fcm-token"),
    (b'A', ""),
    (b'A', "FA"),
    (b'a', ""),
    (b'E', "T0123"),
    (b'C', "11"),
    (b'C', "7,stat"),
    (b'c', "11,0"),
    (b'c', "7,0,SOC: 80%"),
    (b'c', "1,0,0,32,feature"),
    (b'c', "1,0,31,32,last"),
    (b'c', "3,1,failed"),
    (b'g', "drive,rolling"),
    (b'G', "drive"),
    (b'T', "0"),
    (b'T', "12"),
    (b'f', "5.0.20261212"),
    (b'Z', "0"),
    (b'Z', "2"),
    (b'Q', "custom"),
    ];
  for (code, data) in samples
    {
    let message = parse(code, data);
    assert!(!matches!(message, Message::Dropped { .. }), "{code} {data}");
    let (out_code, out_data) = encode(&message).expect("encode");
    assert_eq!(out_code, code);
    let again = parse(out_code, &out_data);
    let (_, third) = encode(&again).expect("again");
    assert_eq!(third, out_data, "{} {data}", code as char);
    }
  match parse(b'c', "1,0,0,32,feature")
    {
    Message::Result(reply) => assert!(reply.open()),
    other => panic!("{other:?}"),
    }
  match parse(b'c', "1,0,31,32,last")
    {
    Message::Result(reply) => assert!(!reply.open()),
    other => panic!("{other:?}"),
    }
  match parse(b'c', "1,1,err")
    {
    Message::Result(reply) => assert!(!reply.open()),
    other => panic!("{other:?}"),
    }
  match parse(b'p', "ios,apns,sandbox,DEMO,veh,iel,pass,tok")
    {
    Message::Push(push) =>
      {
      assert_eq!(push.key_type(), "production");
      assert_eq!(push.vehicle_id(), Some("DEMO"));
      }
    other => panic!("{other:?}"),
    }
  match parse(b'h', "9")
    {
    Message::HistoryAck { ack, record: None } => assert_eq!(ack, "9"),
    other => panic!("{other:?}"),
    }
  match parse(b'H', "*-OVM-Utilisation,1,86400,row")
    {
    Message::History(record) =>
      {
      let (at, expires) = history_window(1_000, &record, false);
      assert_eq!(at, 1_000);
      assert_eq!(expires, 1_000 + 86_400_000);
      }
    other => panic!("{other:?}"),
    }
  match parse(b'h', "1,5,trip,2,100,payload")
    {
    Message::HistoryAck { record: Some(record), .. } =>
      {
      let (at, expires) = history_window(10_000, &record, true);
      assert_eq!(at, 10_000 + 5_000);
      assert_eq!(expires, 10_000 + 95_000);
      }
    other => panic!("{other:?}"),
    }
  let fanout = parse_fanout("DEMO,DRIVE,rolling,now").expect("fanout");
  let (code, body) = encode(&fanout).expect("fan");
  assert_eq!(code, b'g');
  assert_eq!(body, "DEMO,DRIVE,rolling,now");
  assert_eq!(notify_type('I'), Some("info"));
  assert_eq!(notify_type('E'), Some("error"));
  assert_eq!(notify_type('A'), Some("alert"));
  assert!(group_message_ok(&"x".repeat(GROUP_MESSAGE_MAX)));
  assert!(!group_message_ok(&"x".repeat(GROUP_MESSAGE_MAX + 1)));
  assert!(group_count_ok(GROUPS_PER_VEHICLE));
  assert!(!group_count_ok(GROUPS_PER_VEHICLE + 1));
  assert!(matches!(parse(0x01, "nope"), Message::Dropped { .. }));
  assert_eq!(classify("MP-S 0 a b"), FirstKind::Unsupported);
  assert_eq!(classify("AP-C 0 x"), FirstKind::Unsupported);
  let login = parse_app_login("MP-A 1 demo secret *").expect("app");
  assert_eq!(login.vehicle, "*");
  }

#[test]
fn history_stamps_match_android_and_groups_split()
  {
  assert_eq!(history_stamp(0), "1970-01-01 00:00:00");
  assert_eq!(history_day(86_400_000), "1970-01-02");
  assert_eq!(history_stamp(86_400_000 + 3_600_000), "1970-01-02 01:00:00");
  assert_eq!(history_since("").as_deref(), Some("1970-01-01 00:00:00"));
  assert_eq!(history_since("1970-01-02").as_deref(), Some("1970-01-02 00:00:00"));
  assert!(history_since("nope").is_none());
  assert!(server_owned(b'C'));
  assert!(!code_stored(b'Z'));
  assert!(code_stored(b'Q'));
  match parse(b'G', "drive,ignored")
    {
    Message::Subscribe { group } => assert_eq!(group, "DRIVE"),
    other => panic!("{other:?}"),
    }
  match parse(b'C', "nope")
    {
    Message::Dropped { code } => assert_eq!(code, b'C'),
    other => panic!("{other:?}"),
    }
  let huge = unpack(b'S', "0,M,0,0,x,y,9223372036854775807", Unit::Km);
  assert!(huge.metrics.iter().any(|(_, value)| value == "9223372036854775807"), "{:?}", huge.metrics);
  let shifted = unpack(b'S', "1,K,2,3,4,performance,,5", Unit::Km);
  let plain = unpack(b'S', "1,K,2,3,4,performance,5", Unit::Km);
  assert_eq!(shifted.metrics, plain.metrics);
  }

/// SPEC §7.1 (Perl parity, `ApiV2.pm:1228-1231`): a miles module's records
/// render back in miles for the apps, at the resolution the module sent.
/// The integer-mile inverse is the rounding inverse of the firmware's
/// `miles * 4023 / 2500` floor, so it can sit one mile low; the float and
/// tenths inverses round-trip exactly.
#[test]
fn miles_module_renders_miles_for_apps()
  {
  let status = "80,M,240,10.5,charging,standard,100,90,32,0,0,15,13,1,0,0,0,0,180,60,45,50,80,0,0,0,0,45,60,120,0,0,380,98,7.5,90,20,55.5,1.2,10,75,-1";
  let unpacked = unpack(b'S', status, Unit::Km);
  assert!(unpacked.metrics.iter().any(|(name, value)| name == "v2.S.1" && value == "M"));
  assert!(unpacked.metrics.iter().any(|(name, value)| name == "v.b.range.ideal" && value == "160"), "{:?}", unpacked.metrics);
  let map = |name: &str| unpacked.metrics.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
  let rendered = render_metrics_in(b'S', map, Unit::Miles);
  let fields: Vec<&str> = rendered.split(',').collect();
  assert_eq!(fields[1], "M", "{rendered}");
  // The integer-mile fields come back within the one mile the floor of the
  // firmware conversion can cost.
  for index in [6usize, 7, 21, 29]
    {
    let sent = fields[index].parse::<f64>().expect("mile field");
    let want = status.split(',').nth(index).unwrap().parse::<f64>().unwrap();
    assert!((sent - want).abs() <= 1.0, "field {index}: sent {want}, rendered {sent}");
    }
  // The mph field round-trips exactly at its own resolution (`S` index 37,
  // `v.b.range.speed`).
  let speed = fields[37].parse::<f64>().unwrap();
  assert!((speed - 55.5).abs() < 1e-5, "{rendered}");
  // A kilometres vehicle still renders `K` and unchanged values.
  let kilo = "80,K,240,10.5,charging,standard,160,145,32,0,0,15,13,1,0,0,0,0,180,60,45,80,80,0,0,0,0,45,60,193,0,0,380,98,7.5,89,20,60,1.2,10,75,-1";
  let plain = unpack(b'S', kilo, Unit::Km);
  let get = |name: &str| plain.metrics.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
  assert_eq!(render_metrics_in(b'S', get, Unit::Km), kilo);

  // Location: mph speeds and tenth-mile trip convert and come back.
  let location = "22.3,114.17,90,10,1,1,55.5,1234,a,5.0,1.2,0.3,0,0,A,8,1.2,60.0,1";
  let gps = unpack(b'L', location, Unit::Miles);
  assert!(gps.metrics.iter().any(|(name, value)| name == "v.p.speed" && value == "89.318759"), "{:?}", gps.metrics);
  assert!(gps.metrics.iter().any(|(name, value)| name == "v.p.trip" && value.starts_with("198.59")), "{:?}", gps.metrics);
  let map = |name: &str| gps.metrics.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
  let rendered = render_metrics_in(b'L', map, Unit::Miles);
  let fields: Vec<&str> = rendered.split(',').collect();
  assert!((fields[6].parse::<f64>().unwrap() - 55.5).abs() < 1e-5, "{rendered}");
  assert!((fields[17].parse::<f64>().unwrap() - 60.0).abs() < 1e-5, "{rendered}");
  assert_eq!(fields[7], "1234", "{rendered}");

  // Environment: the odometer and trip are tenths of miles; `D` index 8 is
  // the raw `v.p.speed` the firmware sends unconverted, in and out.
  let environment = "0,0,0,0,0,0,1234,24680,60";
  let drive = unpack(b'D', environment, Unit::Miles);
  assert!(drive.metrics.iter().any(|(name, value)| name == "v.p.odometer" && value.starts_with("3971.86")), "{:?}", drive.metrics);
  let map = |name: &str| drive.metrics.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
  let rendered = render_metrics_in(b'D', map, Unit::Miles);
  let fields: Vec<&str> = rendered.split(',').collect();
  assert_eq!(fields[6], "1234", "{rendered}");
  assert_eq!(fields[7], "24680", "{rendered}");
  assert_eq!(fields[8], "60", "{rendered}");
  }

/// SPEC §30 D3: a group message holds no control character (below 0x20, and
/// 0x7F). A normal message is accepted first; then CR, LF, NUL and DEL are
/// each refused, so a module cannot forge protocol lines in another user's
/// plaintext session.
#[test]
fn group_message_with_crlf_refused()
  {
  let normal = "SoC 82 %, range 210 km – charging, tarif vert, prêt à partir";
  assert!(group_message_ok(normal));
  assert!(group_message_ok("Rollenprüfung bestanden: Bremsen OK"));
  assert!(!group_message_ok("hi\rPIFORGED ALERT"));
  assert!(!group_message_ok("hi\nPIFORGED ALERT"));
  assert!(!group_message_ok("hi\0injected"));
  assert!(!group_message_ok("hi\u{7F}injected"));
  // The length cap still applies next to the character rule.
  assert!(!group_message_ok(&format!("{normal}\u{1}{}", "x".repeat(GROUP_MESSAGE_MAX))));
  }

/// SPEC §30 D3, defence in depth: the plaintext channel encoder refuses any
/// payload with CR or LF, whatever its source, so no relay path can split a
/// line on a plaintext session. The RC4 scheme is unaffected.
#[test]
fn plain_encoder_refuses_crlf()
  {
  let mut plain = Channel::plain();
  assert!(plain.encode(b'g', b"GRP,SoC 82 %, range 210 km").is_ok());
  assert!(plain.encode(b'P', b"ASoC faible \xE2\x80\x93 12 %").is_ok());
  assert_eq!(plain.encode(b'g', b"GRP,hi\r\nPIFORGED ALERT"), Err(V2Error::Crlf));
  assert_eq!(plain.encode(b'g', b"GRP,hi\rPIFORGED"), Err(V2Error::Crlf));
  assert_eq!(plain.encode(b'g', b"GRP,hi\nPIFORGED"), Err(V2Error::Crlf));
  let mut encrypted = Channel::encrypted(PASSWORD, SERVER, CLIENT).expect("channel");
  let line = encrypted.encode(b'g', b"GRP,hi\r\nPIFORGED ALERT").expect("rc4 keeps crlf");
  // The line is base64 plus the CRLF terminator, so the CRLF can only be at
  // the end: inside the ciphertext there is none.
  let body = &line[..line.len() - 2];
  assert!(!body.windows(2).any(|pair| pair == b"\r\n"), "the CRLF must stay inside the ciphertext");
  }
