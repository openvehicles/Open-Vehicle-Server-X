// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One command router, reached from MQTT. SPEC §6 and §7.4.

use std::sync::
  {
  Arc,
  Mutex,
  };
use std::time::Duration;

use ovms_core::
  {
  CommandBody,
  CommandRequest,
  CommandState,
  Interface,
  ModuleUplink,
  Outbound,
  Principal,
  SubmitResult,
  UplinkKind,
  };

use super::
  {
  support::
    {
    Client,
    PASS,
    },
  up,
  };

/// A command request for alice's CAR1 over one interface.
fn ask(interface: Interface, body: CommandBody) -> CommandRequest
  {
  CommandRequest
    {
    username: "alice".to_string(),
    vehicle_id: "CAR1".to_string(),
    principal: Principal::User
      {
      username: "alice".to_string(),
      },
    interface,
    body,
    }
  }

/// A text command request.
fn text(interface: Interface, line: &str) -> CommandRequest
  {
  ask(interface, CommandBody::Text(line.to_string()))
  }

/// A numeric command request with its parameters.
fn code(interface: Interface, number: u32, params: &str) -> CommandRequest
  {
  ask(interface, CommandBody::Code
    {
    code: number,
    params: params.to_string(),
    })
  }

/// Sign in as alice's MQTT module and subscribe to the server's command
/// topic.
async fn module(addr: std::net::SocketAddr) -> Client
  {
  let mut module = Client::login_will(addr, false, "CAR1", "alice", PASS, "ovms/alice/CAR1/metric/s/v3/connected", "no").await;
  assert_eq!(module.code, 0);
  assert_eq!(module.subscribe("ovms/alice/CAR1/client/+/command/+").await, 0);
  module
  }

/// Read the next publish the module sees on the server's command topic and
/// return `(id, text)`.
async fn server_command(module: &mut Client) -> (String, String)
  {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop
    {
    assert!(tokio::time::Instant::now() < deadline, "no server command");
    let Some(msg) = module.next_publish(Duration::from_millis(500)).await
    else
      {
      continue;
      };
    if let Some(id) = msg.topic.strip_prefix("ovms/alice/CAR1/client/ovms-server-x/command/")
      {
      assert!(!msg.retain, "{}", msg.topic);
      return (id.to_string(), String::from_utf8(msg.payload).expect("utf8"));
      }
    }
  }

/// The delivered commands, for asserting what the MQTT uplink received.
struct Tape
  {
  got: Mutex<Vec<(uuid::Uuid, String)>>,
  }

impl ModuleUplink for Tape
  {
  /// Record `(id, text)` of every delivered command.
  fn deliver(&self, command: &Outbound)
    {
    let text = match &command.body
      {
      CommandBody::Text(text) => text.clone(),
      CommandBody::Code
        {
        code,
        params,
        } => format!("C{code},{params}"),
      };
    self.got.lock().expect("tape").push((command.id, text));
    }
  }

#[tokio::test]
async fn router_response_spoof_by_app_ignored()
  {
  let (lab, addr) = up().await;
  let mut module = module(addr).await;
  let (result, ticket) = lab.core.submit_command(text(Interface::HttpV2, "stat")).await.expect("submit");
  let SubmitResult::Queued(id) = result
  else
    {
    panic!("{result:?}");
    };
  let (sent, payload) = server_command(&mut module).await;
  assert_eq!(sent, id.to_string());
  assert_eq!(payload, "stat");
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  assert_eq!(app.code, 0);
  app.publish(&format!("ovms/alice/CAR1/client/ovms-server-x/response/{id}"), b"spoofed").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let pending = ticket.expect("ticket");
  assert!(tokio::time::timeout(Duration::from_millis(50), pending.done).await.is_err(), "an app response completed the command");
  assert!(lab.broker.lines().iter().any(|line| line.contains("command response ignored")), "{:?}", lab.broker.lines());
  module.publish(&format!("ovms/alice/CAR1/client/ovms-server-x/response/{id}"), b"real").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let view = lab.core.commands().command(id).expect("view");
  assert_eq!(view.state, CommandState::Completed);
  assert_eq!(view.output, "real");
  module.publish(&format!("ovms/alice/CAR1/client/ovms-server-x/response/{id}"), b"again").await;
  module.publish("ovms/alice/CAR1/client/ovms-server-x/response/not-a-command", b"nope").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let view = lab.core.commands().command(id).expect("view");
  assert_eq!(view.output, "real");
  drop(lab);
  }

#[tokio::test]
async fn router_response_from_other_user_ignored()
  {
  let (lab, addr) = up().await;
  let mut module = module(addr).await;
  let (result, ticket) = lab.core.submit_command(text(Interface::WsV2, "stat")).await.expect("submit");
  let SubmitResult::Queued(id) = result
  else
    {
    panic!("{result:?}");
    };
  let _ = server_command(&mut module).await;
  let mut bob = Client::login(addr, false, "bob-phone", Some("bob"), Some(PASS)).await;
  assert_eq!(bob.code, 0);
  bob.publish(&format!("ovms/alice/CAR1/client/ovms-server-x/response/{id}"), b"bob").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let pending = ticket.expect("ticket");
  assert!(tokio::time::timeout(Duration::from_millis(50), pending.done).await.is_err());
  let view = lab.core.commands().command(id).expect("view");
  assert_eq!(view.state, CommandState::Pending);
  assert!(view.output.is_empty());
  drop(lab);
  }

#[tokio::test]
async fn router_unknown_code_on_mqtt_uplink_answers_3_not_sent()
  {
  let (lab, addr) = up().await;
  let mut module = module(addr).await;
  let (result, _) = lab.core.submit_command(code(Interface::Mp, 99, "")).await.expect("submit");
  match result
    {
    SubmitResult::Answered(done) =>
      {
      assert_eq!(done.result, Some(3));
      assert!(done.output.is_empty());
      }
    other => panic!("{other:?}"),
    }
  assert!(module.next_publish(Duration::from_millis(300)).await.is_none(), "an unknown code was published");
  drop(lab);
  }

#[tokio::test]
async fn router_homelink_index_translation()
  {
  let (lab, addr) = up().await;
  let mut module = module(addr).await;
  let (result, ticket) = lab.core.submit_command(code(Interface::Mp, 24, "0")).await.expect("0");
  assert!(matches!(result, SubmitResult::Queued(_)));
  let (_, payload) = server_command(&mut module).await;
  assert_eq!(payload, "homelink 1");
  let id = ticket.expect("ticket").id;
  module.publish(&format!("ovms/alice/CAR1/client/ovms-server-x/response/{id}"), b"ok").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let (result, ticket) = lab.core.submit_command(code(Interface::HttpV2, 24, "2")).await.expect("2");
  assert!(matches!(result, SubmitResult::Queued(_)));
  let (_, payload) = server_command(&mut module).await;
  assert_eq!(payload, "homelink 3");
  let id = ticket.expect("ticket").id;
  module.publish(&format!("ovms/alice/CAR1/client/ovms-server-x/response/{id}"), b"ok").await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  for params in ["3", ""]
    {
    let (result, _) = lab.core.submit_command(code(Interface::WsV2, 24, params)).await.expect(params);
    match result
      {
      SubmitResult::Answered(done) => assert_eq!(done.result, Some(3), "{params}"),
      other => panic!("{params}: {other:?}"),
      }
    }
  assert!(module.next_publish(Duration::from_millis(300)).await.is_none(), "a bad homelink index was published");
  drop(lab);
  }

#[test]
fn router_translation_table_matches_contract()
  {
  let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/api/mp-v2.asyncapi.yaml");
  let text = std::fs::read_to_string(path).expect("contract");
  let mut rows = 0u32;
  let mut inside = false;
  for line in text.lines()
    {
    let line = line.trim();
    if line.starts_with("| Code | Name | Params | Console text")
      {
      inside = true;
      continue;
      }
    if !inside
      {
      continue;
      }
    if line.starts_with("| other |")
      {
      break;
      }
    if !line.starts_with('|')
      {
      continue;
      }
    let cells: Vec<&str> = line.split('|').map(str::trim).filter(|cell| !cell.is_empty()).collect();
    let Some(code) = cells.first().and_then(|cell| cell.parse::<u32>().ok())
    else
      {
      continue;
      };
    let cell = cells.get(3).copied().unwrap_or("");
    assert_eq!(ovms_core::console_cell(code), Some(cell), "code {code}");
    assert_wire(code, cell);
    rows += 1;
    }
  assert!(rows >= 20, "{rows} numbered rows");
  for code in [30, 31, 32]
    {
    let wire = ovms_core::mqtt_wire(&CommandBody::Code
      {
      code,
      params: String::new(),
      });
    assert!(matches!(wire, ovms_core::MqttWire::Server), "{code} {wire:?}");
    }
  assert_eq!(ovms_core::mp_result_line(7, 0, "a\nb,c"), "7,0,a\rb;c");
  }

/// One translation-table cell: the MQTT wire form the contract row
/// demands for that command code.
fn assert_wire(code: u32, cell: &str)
  {
  let params = match code
    {
    7 => "stat",
    10 => "0",
    15 => "16",
    20 | 21 | 22 | 23 | 49 => "pin",
    24 => "1",
    26 => "1",
    _ => "",
    };
  let wire = ovms_core::mqtt_wire(&CommandBody::Code
    {
    code,
    params: params.to_string(),
    });
  if cell.contains("unverified")
    {
    assert!(matches!(wire, ovms_core::MqttWire::Now { result: 3, .. }), "{code} {cell} {wire:?}");
    return;
    }
  if code == 5
    {
    assert!(matches!(wire, ovms_core::MqttWire::SendThen(ref text) if text == "module reset"), "{wire:?}");
    return;
    }
  let ovms_core::MqttWire::Send(text) = wire
  else
    {
    panic!("code {code} cell {cell} wire {wire:?}");
    };
  match code
    {
    7 => assert_eq!(text, "stat"),
    10 => assert_eq!(text, "charge mode standard"),
    15 => assert_eq!(text, "charge current 16"),
    20 => assert_eq!(text, "lock pin"),
    21 => assert_eq!(text, "valet pin"),
    22 => assert_eq!(text, "unlock pin"),
    23 => assert_eq!(text, "unvalet pin"),
    24 => assert_eq!(text, "homelink 2"),
    26 => assert_eq!(text, "climatecontrol on"),
    49 => assert_eq!(text, "cellular cmd pin"),
    _ =>
      {
      let bare = cell.trim_matches('`');
      assert_eq!(text, bare, "code {code}");
      }
    }
  }

#[test]
fn r3_16_mqtt_wire_for_every_contract_row()
  {
  router_translation_table_matches_contract();
  }

#[tokio::test]
async fn router_mqtt_app_to_mp_module()
  {
  let (lab, addr) = up().await;
  let tape = Arc::new(Tape
    {
    got: Mutex::new(Vec::new()),
    });
  lab.core.attach_uplink("CAR1", UplinkKind::Mp, None, 1, tape.clone());
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  assert_eq!(app.code, 0);
  assert_eq!(app.subscribe("ovms/alice/CAR1/client/phone/response/+").await, 0);
  app.publish("ovms/alice/CAR1/client/phone/command/req-1", b"stat").await;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  while tape.got.lock().expect("tape").is_empty()
    {
    assert!(tokio::time::Instant::now() < deadline, "the MP uplink was not told");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let sent = tape.got.lock().expect("tape").clone();
  assert_eq!(sent.len(), 1);
  assert_eq!(sent[0].1, "C7,stat");
  lab.core.command_reply("CAR1", ovms_core::CommandReply
    {
    id: None,
    code: 7,
    result: 0,
    output: "SOC 40".to_string(),
    line: None,
    }).await.expect("reply");
  let msg = app.next_publish(Duration::from_secs(2)).await.expect("response");
  assert_eq!(msg.topic, "ovms/alice/CAR1/client/phone/response/req-1");
  assert_eq!(msg.payload, b"SOC 40");
  assert!(!msg.retain);
  drop(lab);
  }

#[tokio::test]
async fn router_mqtt_app_to_mqtt_module_audited()
  {
  let (lab, addr) = up().await;
  let mut module = module(addr).await;
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  assert_eq!(app.code, 0);
  assert_eq!(app.subscribe("ovms/alice/CAR1/client/phone/response/req-9").await, 0);
  app.publish("ovms/alice/CAR1/client/phone/command/req-9", b"lock 1234").await;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  let mut saw = false;
  while tokio::time::Instant::now() < deadline
    {
    let Some(msg) = module.next_publish(Duration::from_millis(400)).await
    else
      {
      continue;
      };
    if msg.topic == "ovms/alice/CAR1/client/phone/command/req-9"
      {
      assert_eq!(msg.payload, b"lock 1234");
      saw = true;
      break;
      }
    }
  assert!(saw, "the module did not see the app command");
  module.publish("ovms/alice/CAR1/client/phone/response/req-9", b"locked").await;
  let msg = app.next_publish(Duration::from_secs(2)).await.expect("app response");
  assert_eq!(msg.payload, b"locked");
  assert!(!msg.retain);
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  loop
    {
    let rows = lab.store.list_audit("CAR1").await.expect("audit");
    if let Some(row) = rows.iter().find(|row| row.text == "lock ***" && row.output.as_deref() == Some("locked"))
      {
      assert!(!row.text.contains("1234"));
      assert_eq!(row.result, Some(0));
      break;
      }
    assert!(tokio::time::Instant::now() < deadline, "{rows:?}");
    tokio::time::sleep(Duration::from_millis(30)).await;
    }
  drop(lab);
  }

#[tokio::test]
async fn router_rate_limit_all_paths()
  {
  let (lab, addr) = up().await;
  let mut limits = lab.core.limits();
  limits.commands_per_minute_per_vehicle = 1;
  limits.commands_per_minute_per_principal = 1;
  lab.core.set_limits(limits);
  let mut module = module(addr).await;
  let (result, _) = lab.core.submit_command(text(Interface::HttpV2, "stat")).await.expect("first");
  assert!(matches!(result, SubmitResult::Queued(_)));
  let _ = server_command(&mut module).await;
  let (result, _) = lab.core.submit_command(text(Interface::WsV2, "stat")).await.expect("ws");
  assert!(matches!(result, SubmitResult::RateLimited));
  let (result, _) = lab.core.submit_command(text(Interface::Mp, "stat")).await.expect("mp");
  assert!(matches!(result, SubmitResult::RateLimited));
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  assert_eq!(app.subscribe("ovms/alice/CAR1/client/phone/response/rate").await, 0);
  app.publish("ovms/alice/CAR1/client/phone/command/rate", b"stat").await;
  let msg = app.next_publish(Duration::from_secs(2)).await.expect("rate reply");
  assert_eq!(msg.payload, b"ERROR: rate limited");
  assert!(module.next_publish(Duration::from_millis(200)).await.is_none());
  drop(lab);
  }

#[tokio::test]
async fn router_queue_bound()
  {
  let (lab, addr) = up().await;
  let mut module = module(addr).await;
  for index in 0..8
    {
    let (result, _) = lab.core.submit_command(text(Interface::HttpV2, &format!("n{index}"))).await.expect("slot");
    assert!(matches!(result, SubmitResult::Queued(_)), "{index} {result:?}");
    }
  let (result, _) = lab.core.submit_command(text(Interface::Mp, "overflow")).await.expect("ninth");
  assert!(matches!(result, SubmitResult::QueueFull), "{result:?}");
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  assert_eq!(app.subscribe("ovms/alice/CAR1/client/phone/response/full").await, 0);
  app.publish("ovms/alice/CAR1/client/phone/command/full", b"stat").await;
  let msg = app.next_publish(Duration::from_secs(2)).await.expect("queue reply");
  assert_eq!(msg.payload, b"ERROR: queue full");
  let mut server = 0;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  while tokio::time::Instant::now() < deadline && server < 8
    {
    let Some(msg) = module.next_publish(Duration::from_millis(300)).await
    else
      {
      break;
      };
    if msg.topic.contains("/client/ovms-server-x/command/")
      {
      server += 1;
      }
    assert!(!msg.topic.contains("/client/phone/command/"), "a full queue still forwarded the app command");
    }
  assert_eq!(server, 8);
  drop(lab);
  }

#[tokio::test]
async fn router_redaction_in_audit_and_logs()
  {
  let (lab, addr) = up().await;
  let mut module = module(addr).await;
  let (result, ticket) = lab.core.submit_command(text(Interface::HttpV2, "lock 1234")).await.expect("text");
  let SubmitResult::Queued(id) = result
  else
    {
    panic!("{result:?}");
    };
  let (_, payload) = server_command(&mut module).await;
  assert_eq!(payload, "lock 1234");
  module.publish(&format!("ovms/alice/CAR1/client/ovms-server-x/response/{id}"), b"ok").await;
  let _ = ticket;
  let (result, _) = lab.core.submit_command(code(Interface::Mp, 22, "1234")).await.expect("code");
  let SubmitResult::Queued(id) = result
  else
    {
    panic!("{result:?}");
    };
  let (_, payload) = server_command(&mut module).await;
  assert_eq!(payload, "unlock 1234");
  module.publish(&format!("ovms/alice/CAR1/client/ovms-server-x/response/{id}"), b"ok").await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let rows = lab.store.list_audit("CAR1").await.expect("audit");
  assert!(rows.iter().any(|row| row.text == "lock ***"), "{rows:?}");
  assert!(rows.iter().any(|row| row.text == "C22,***"), "{rows:?}");
  let lines = lab.broker.lines();
  assert!(lines.iter().any(|line| line.contains("command lock ***")), "{lines:?}");
  assert!(lines.iter().any(|line| line.contains("command C22,***")), "{lines:?}");
  assert!(lines.iter().all(|line| !line.contains("1234")), "{lines:?}");
  drop(lab);
  }

#[tokio::test]
async fn router_dual_uplink_routes_to_mqtt_then_mp()
  {
  let (lab, addr) = up().await;
  let tape = Arc::new(Tape
    {
    got: Mutex::new(Vec::new()),
    });
  lab.core.attach_uplink("CAR1", UplinkKind::Mp, None, 1, tape.clone());
  let mut module = module(addr).await;
  tokio::time::sleep(Duration::from_millis(50)).await;
  assert_eq!(lab.core.commands().uplink_of("CAR1"), UplinkKind::Mqtt);
  let (result, ticket) = lab.core.submit_command(text(Interface::HttpV2, "via-mqtt")).await.expect("mqtt");
  assert!(matches!(result, SubmitResult::Queued(_)));
  let (id, payload) = server_command(&mut module).await;
  assert_eq!(payload, "via-mqtt");
  assert!(tape.got.lock().expect("tape").is_empty(), "{:?}", tape.got.lock().expect("tape"));
  module.publish(&format!("ovms/alice/CAR1/client/ovms-server-x/response/{id}"), b"mqtt-ok").await;
  tokio::time::sleep(Duration::from_millis(150)).await;
  let view = lab.core.commands().command(ticket.expect("ticket").id).expect("done");
  assert_eq!(view.output, "mqtt-ok");
  module.disconnect().await;
  drop(module);
  let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
  while lab.core.commands().uplink_of("CAR1") != UplinkKind::Mp
    {
    assert!(tokio::time::Instant::now() < deadline, "MQTT drop did not restore the MP uplink");
    tokio::time::sleep(Duration::from_millis(20)).await;
    }
  let (result, _) = lab.core.submit_command(text(Interface::Mp, "via-mp")).await.expect("mp");
  assert!(matches!(result, SubmitResult::Queued(_)), "{result:?}");
  assert_eq!(tape.got.lock().expect("tape").iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>(), ["via-mp"]);
  drop(lab);
  }

#[tokio::test]
async fn router_uplink_drop_with_pending_command()
  {
  let (lab, addr) = up().await;
  let mut limits = lab.core.limits();
  limits.command_timeout = Duration::from_millis(250);
  lab.core.set_limits(limits);
  let mut module = module(addr).await;
  let (result, ticket) = lab.core.submit_command(text(Interface::HttpV2, "stay")).await.expect("submit");
  let SubmitResult::Queued(id) = result
  else
    {
    panic!("{result:?}");
    };
  let _ = server_command(&mut module).await;
  module.disconnect().await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert_eq!(lab.core.commands().command(id).expect("still").state, CommandState::Pending);
  let mut pending = ticket.expect("ticket");
  assert!(tokio::time::timeout(Duration::from_millis(20), &mut pending.done).await.is_err());
  tokio::time::sleep(Duration::from_millis(300)).await;
  lab.core.sweep(|_| true).await;
  let view = lab.core.commands().command(id).expect("expired");
  assert_eq!(view.state, CommandState::Expired);
  drop(lab);
  }

#[tokio::test]
async fn router_case_variant_module_command_roundtrip()
  {
  let (lab, addr) = up().await;
  let mut module = Client::login_will(addr, false, "car1", "ALICE", PASS, "ovms/ALICE/car1/metric/s/v3/connected", "no").await;
  assert_eq!(module.code, 0);
  assert_eq!(module.subscribe("ovms/ALICE/car1/client/+/command/+").await, 0);
  tokio::time::sleep(Duration::from_millis(50)).await;
  assert_eq!(lab.core.hubs().active("alice", "CAR1"), UplinkKind::Mqtt);
  let (result, ticket) = lab.core.submit_command(code(Interface::Mp, 11, "")).await.expect("submit");
  let SubmitResult::Queued(id) = result
  else
    {
    panic!("{result:?}");
    };
  let msg = module.next_publish(Duration::from_secs(2)).await.expect("command");
  assert_eq!(msg.topic, format!("ovms/ALICE/car1/client/ovms-server-x/command/{id}"));
  assert_eq!(msg.payload, b"charge start");
  assert!(!msg.retain);
  module.publish(&format!("ovms/ALICE/car1/client/ovms-server-x/response/{id}"), b"started").await;
  tokio::time::sleep(Duration::from_millis(250)).await;
  let view = lab.core.commands().command(ticket.expect("ticket").id).expect("view");
  assert_eq!(view.state, CommandState::Completed);
  assert_eq!(view.output, "started");
  assert_eq!(ovms_core::mp_result_line(11, 0, &view.output), "11,0,started");
  drop(lab);
  }

#[tokio::test]
async fn router_timeout_all_paths()
  {
  let (lab, addr) = up().await;
  let mut limits = lab.core.limits();
  limits.command_timeout = Duration::from_millis(200);
  lab.core.set_limits(limits);
  let mut module = module(addr).await;
  let (result, _) = lab.core.submit_command(text(Interface::HttpV2, "rest")).await.expect("rest");
  let SubmitResult::Queued(rest) = result
  else
    {
    panic!("{result:?}");
    };
  let (result, _) = lab.core.submit_command(text(Interface::WsV2, "socket")).await.expect("ws");
  let SubmitResult::Queued(socket) = result
  else
    {
    panic!("{result:?}");
    };
  let (result, _) = lab.core.submit_command(code(Interface::Mp, 7, "mp")).await.expect("mp");
  let SubmitResult::Queued(mp) = result
  else
    {
    panic!("{result:?}");
    };
  let _ = server_command(&mut module).await;
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  assert_eq!(app.subscribe("ovms/alice/CAR1/client/phone/response/slow").await, 0);
  app.publish("ovms/alice/CAR1/client/phone/command/slow", b"stat").await;
  let msg = app.next_publish(Duration::from_secs(2)).await.expect("expired");
  assert_eq!(msg.topic, "ovms/alice/CAR1/client/phone/response/slow");
  assert_eq!(msg.payload, b"ERROR: expired");
  tokio::time::sleep(Duration::from_millis(250)).await;
  lab.core.sweep(|_| true).await;
  for id in [rest, socket, mp]
    {
    assert_eq!(lab.core.commands().command(id).expect("row").state, CommandState::Expired, "{id}");
    }
  assert_eq!(ovms_core::mp_result_line(7, 1, "expired"), "7,1,expired");
  drop(lab);
  }

#[tokio::test]
async fn router_offline_mqtt_app_answers_at_once()
  {
  let (lab, addr) = up().await;
  let mut app = Client::login(addr, false, "phone", Some("alice"), Some(PASS)).await;
  assert_eq!(app.code, 0);
  assert_eq!(app.subscribe("ovms/alice/CAR1/client/phone/response/off").await, 0);
  let started = tokio::time::Instant::now();
  app.publish("ovms/alice/CAR1/client/phone/command/off", b"stat").await;
  let msg = app.next_publish(Duration::from_secs(2)).await.expect("offline");
  assert!(started.elapsed() < Duration::from_secs(1));
  assert_eq!(msg.payload, b"ERROR: vehicle offline");
  assert!(!msg.retain);
  let (result, _) = lab.core.submit_command(text(Interface::HttpV2, "stat")).await.expect("rest");
  assert!(matches!(result, SubmitResult::Offline));
  let (result, _) = lab.core.submit_command(text(Interface::WsV2, "stat")).await.expect("ws");
  assert!(matches!(result, SubmitResult::Offline));
  let (result, _) = lab.core.submit_command(code(Interface::Mp, 4, "ping")).await.expect("mp");
  assert!(matches!(result, SubmitResult::Offline));
  drop(lab);
  }
