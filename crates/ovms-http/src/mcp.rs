// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The MCP endpoint (SPEC §32): `POST /api/v2/mcp`, one JSON-RPC 2.0 message
//! in, one out. The protocol work is rmcp's (`transport-streamable-http-server`
//! in stateless mode, JSON answers); this module holds the tool table, the
//! [`ServerHandler`], and the entry the router calls. Every tool runs an
//! existing operation through `handle::invoke` with the key's own `Caller`
//! (SPEC §32 M5) — MCP adds no access check of its own. The caller travels in
//! the request's extensions only; it is never stored in the service or in any
//! shared state.

use std::sync::
  {
  Arc,
  LazyLock,
  };
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use http::
  {
  header,
  Method,
  };
use ovms_auth::
  {
  decide,
  origin_matches,
  AuthError,
  Caller,
  };
use ovms_core::Principal;
use rmcp::
  {
  ErrorData as McpError,
  RoleServer,
  ServerHandler,
  model::
    {
    CallToolRequestParams,
    CallToolResponse,
    CallToolResult,
    ContentBlock,
    Implementation,
    JsonObject,
    ListToolsResult,
    PaginatedRequestParams,
    ServerCapabilities,
    ServerConfig,
    Tool,
    ToolAnnotations,
    },
  service::RequestContext,
  transport::streamable_http_server::
    {
    session::never::NeverSessionManager,
    StreamableHttpServerConfig,
    StreamableHttpService,
    },
  };
use serde_json::
  {
  json,
  Map,
  Value,
  };

use crate::call::
  {
  prepare,
  CallMeta,
  };
use crate::handle::
  {
  decide_problem,
  invoke,
  Ctx,
  };
use crate::ops::operation;
use crate::problem::
  {
  forbidden,
  internal,
  method_not_allowed,
  not_found,
  unauthorized,
  };
use crate::router::
  {
  host_without_port,
  problem_response,
  request_scheme,
  ClientIp,
  ConnParts,
  HttpSnapshot,
  McpSettings,
  RawBody,
  RequestSecure,
  };
use crate::state::HttpServices;

/// How often a waiting tool (an action or the raw console) re-reads the
/// command state (`vehicle.command.get`, SPEC §32 M7). The wait itself
/// ends at the earlier of submission plus `command_wait_seconds` and
/// request start plus `handler_timeout_seconds` minus 2, and
/// never sleeps past that moment.
const POLL_MS: u64 = 100;

/// The wait bound of one request, taken at the top of [`serve`]:
/// request start plus the handler timeout minus 2 — `None` when the
/// timeout is off (`0`). The timeout is read live, so a reload applies to
/// new requests.
#[derive(Clone, Copy)]
struct McpStart
  {
  cap: Option<tokio::time::Instant>,
  }

/// One argument of one tool: the JSON-schema members and the checks the
/// schema promises (`additionalProperties: false`, `required`, ranges and a
/// `description` on every property — SPEC §32 M6).
struct Arg
  {
  name: &'static str,
  description: &'static str,
  ty: Ty,
  required: bool,
  /// Inclusive range: integers for `Ty::Int`, characters for `Ty::Str`.
  min: Option<i64>,
  max: Option<i64>,
  /// Allowed words for a string argument (an enum in the schema).
  values: &'static [&'static str],
  /// A value that may hold neither a comma nor a control character: the
  /// vehicle PIN (SPEC §32 M6), whose command code hides the whole
  /// parameter (SPEC §7.4).
  plain: bool,
  /// A value that may hold no control character, but may hold a comma:
  /// the raw console command (SPEC §32 M7). REST keeps its own
  /// rule; this only narrows the MCP tool.
  no_controls: bool,
  }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ty
  {
  Str,
  Int,
  Bool,
  }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind
  {
  /// A read tool: the key needs `read`, which the endpoint already checked.
  Read,
  /// A named action: listed and callable only with `command` as well (M6).
  Action,
  /// The raw console: `[mcp] raw_console` and `command` (M7).
  Console,
  }

struct ToolDef
  {
  name: &'static str,
  /// The operation the tool runs (`handle::invoke` id, SPEC §32 M5).
  operation: &'static str,
  kind: Kind,
  /// The command code an action sends through `vehicle.commands.create`.
  code: u32,
  args: &'static [&'static Arg],
  /// The rmcp tool definition: name, description, input schema, annotations.
  tool: Tool,
  }

/// Builds one argument's JSON-schema property.
fn property(arg: &Arg) -> Value
  {
  let mut schema = json!(
    {
    "description": arg.description,
    });
  match arg.ty
    {
    Ty::Str =>
      {
      schema["type"] = json!("string");
      if let Some(min) = arg.min
        {
        schema["minLength"] = json!(min);
        }
      if let Some(max) = arg.max
        {
        schema["maxLength"] = json!(max);
        }
      if !arg.values.is_empty()
        {
        schema["enum"] = json!(arg.values);
        }
      }
    Ty::Int =>
      {
      schema["type"] = json!("integer");
      if let Some(min) = arg.min
        {
        schema["minimum"] = json!(min);
        }
      if let Some(max) = arg.max
        {
        schema["maximum"] = json!(max);
        }
      }
    Ty::Bool =>
      {
      schema["type"] = json!("boolean");
      }
    }
  schema
  }

/// Builds the tool's input schema: an object with `additionalProperties:
/// false`, the required list, and one described property per argument.
fn input_schema(args: &[&Arg]) -> JsonObject
  {
  let mut properties = Map::new();
  let mut required = Vec::new();
  for arg in args
    {
    properties.insert(arg.name.to_string(), property(arg));
    if arg.required
      {
      required.push(arg.name.to_string());
      }
    }
  let mut schema = Map::new();
  schema.insert("type".to_string(), json!("object"));
  schema.insert("properties".to_string(), Value::Object(properties));
  schema.insert("additionalProperties".to_string(), json!(false));
  schema.insert("required".to_string(), json!(required));
  schema
  }

/// The shared argument rows. Constants, so the static tool table can name
/// them; `read` is what the endpoint itself required (`mcp.post`, SPEC
/// §32 M3).
const VEHICLE_ARG: Arg = Arg
  {
  name: "vehicle_id",
  description: "The vehicle's id.",
  ty: Ty::Str,
  required: true,
  min: Some(1),
  max: Some(32),
  values: &[],
  plain: false,
  no_controls: false,
  };

const PREFIX_ARG: Arg = Arg
  {
  name: "prefix",
  description: "Only metrics whose name starts with this prefix.",
  ty: Ty::Str,
  required: false,
  min: None,
  max: None,
  values: &[],
  plain: false,
  no_controls: false,
  };

const LIMIT_ARG: Arg = Arg
  {
  name: "limit",
  description: "Page size, 1 to 1000 (default 100).",
  ty: Ty::Int,
  required: false,
  min: Some(1),
  max: Some(1000),
  values: &[],
  plain: false,
  no_controls: false,
  };

const CURSOR_ARG: Arg = Arg
  {
  name: "cursor",
  description: "The next_cursor of the previous page.",
  ty: Ty::Str,
  required: false,
  min: None,
  max: None,
  values: &[],
  plain: false,
  no_controls: false,
  };

const HISTORY_TYPE_ARG: Arg = Arg
  {
  name: "type",
  description: "Only history rows of this record type.",
  ty: Ty::Str,
  required: false,
  min: None,
  max: None,
  values: &[],
  plain: false,
  no_controls: false,
  };

const FROM_ARG: Arg = Arg
  {
  name: "from",
  description: "Only rows at or after this RFC 3339 time.",
  ty: Ty::Str,
  required: false,
  min: None,
  max: None,
  values: &[],
  plain: false,
  no_controls: false,
  };

const TO_ARG: Arg = Arg
  {
  name: "to",
  description: "Only rows before this RFC 3339 time.",
  ty: Ty::Str,
  required: false,
  min: None,
  max: None,
  values: &[],
  plain: false,
  no_controls: false,
  };

const ORDER_ARG: Arg = Arg
  {
  name: "order",
  description: "Row order: asc (default) or desc.",
  ty: Ty::Str,
  required: false,
  min: None,
  max: None,
  values: &["asc", "desc"],
  plain: false,
  no_controls: false,
  };

const COMMAND_ID_ARG: Arg = Arg
  {
  name: "command_id",
  description: "The command's UUID.",
  ty: Ty::Str,
  required: true,
  min: Some(1),
  max: Some(64),
  values: &[],
  plain: false,
  no_controls: false,
  };

const MODE_ARG: Arg = Arg
  {
  name: "mode",
  description: "The charge mode: standard, storage, range or performance.",
  ty: Ty::Str,
  required: true,
  min: None,
  max: None,
  values: &["standard", "storage", "range", "performance"],
  plain: false,
  no_controls: false,
  };

const AMPS_ARG: Arg = Arg
  {
  name: "amps",
  description: "The charge current in amperes, 1 to 255.",
  ty: Ty::Int,
  required: true,
  min: Some(1),
  max: Some(255),
  values: &[],
  plain: false,
  no_controls: false,
  };

const CLIMATE_ARG: Arg = Arg
  {
  name: "on",
  description: "true turns the climate control on, false turns it off.",
  ty: Ty::Bool,
  required: true,
  min: None,
  max: None,
  values: &[],
  plain: false,
  no_controls: false,
  };

const PIN_ARG: Arg = Arg
  {
  name: "pin",
  description: "The vehicle's PIN, 1 to 32 characters, no comma and no control character.",
  ty: Ty::Str,
  required: true,
  min: Some(1),
  max: Some(32),
  values: &[],
  plain: true,
  no_controls: false,
  };

const COMMAND_ARG: Arg = Arg
  {
  name: "command",
  description: "The console command to send, 1 to 512 characters, no control character.",
  ty: Ty::Str,
  required: true,
  min: Some(1),
  max: Some(512),
  values: &[],
  plain: false,
  no_controls: true,
  };

/// The `limit` of `list_notifications`: 1 to 200, default 50, as the
/// operation itself bounds it (`note_limit`, contract `NotificationLimit`).
const NOTE_LIMIT_ARG: Arg = Arg
  {
  name: "limit",
  description: "Page size, 1 to 200 (default 50).",
  ty: Ty::Int,
  required: false,
  min: Some(1),
  max: Some(200),
  values: &[],
  plain: false,
  no_controls: false,
  };

/// Leaks one argument list for the static table: the schemas and the
/// handler read it for the life of the process.
fn leaked(args: Vec<&'static Arg>) -> &'static [&'static Arg]
  {
  Box::leak(args.into_boxed_slice())
  }

/// The static tool table (SPEC §32 M6). One row per tool; every handler
/// (list, get, call) reads it.
static TOOLS: LazyLock<Vec<ToolDef>> = LazyLock::new(|| vec![
  // `vehicles.list` is cursor paged like every other list (SPEC §8.2):
  // `limit` 1 to 1000, default 100.
  read_tool("list_vehicles", "vehicles.list", "List the vehicles the API key may see.", leaked(vec![
    &LIMIT_ARG,
    &CURSOR_ARG,
    ])),
  read_tool("get_vehicle", "vehicle.get", "One vehicle's row, its connection state included.", leaked(vec![&VEHICLE_ARG])),
  read_tool("get_metrics", "vehicle.metrics.list", "The vehicle's live metrics.", leaked(vec![
    &VEHICLE_ARG,
    &PREFIX_ARG,
    &LIMIT_ARG,
    &CURSOR_ARG,
    ])),
  // `vehicle.notifications.list` bounds `limit` at 1 to 200, default 50,
  // tighter than the other lists (`note_limit`).
  read_tool("list_notifications", "vehicle.notifications.list", "The vehicle's notifications, newest first.", leaked(vec![
    &VEHICLE_ARG,
    &NOTE_LIMIT_ARG,
    &CURSOR_ARG,
    ])),
  read_tool("get_history_summary", "vehicle.history.summary", "The stored history record types and counts.", leaked(vec![&VEHICLE_ARG])),
  read_tool("get_history", "vehicle.history.list", "The vehicle's stored history records, cursor paged.", leaked(vec![
    &VEHICLE_ARG,
    &HISTORY_TYPE_ARG,
    &FROM_ARG,
    &TO_ARG,
    &ORDER_ARG,
    &LIMIT_ARG,
    &CURSOR_ARG,
    ])),
  read_tool("get_command", "vehicle.command.get", "One command's state and output by its id.", leaked(vec![
    &VEHICLE_ARG,
    &COMMAND_ID_ARG,
    ])),
  action_tool("start_charge", "Start charging.", &[]),
  action_tool("stop_charge", "Stop charging.", &[]),
  // `action_tool` prepends `vehicle_id`; only the extra arguments go in.
  // The codes come from the one named-command table (SPEC §33.8); the four
  // HTTP-v2-only names of that table get no tool here (SPEC §33.8).
  action_tool("set_charge_mode", "Set the charge mode.", leaked(vec![&MODE_ARG])),
  action_tool("set_charge_current", "Set the maximum charge current.", leaked(vec![&AMPS_ARG])),
  action_tool("start_cooldown", "Start battery cooldown.", &[]),
  action_tool("set_climate", "Turn the vehicle's climate control on or off.", leaked(vec![&CLIMATE_ARG])),
  action_tool("wake_vehicle", "Wake the vehicle's module.", &[]),
  action_tool("lock_vehicle", "Lock the vehicle. The PIN is the vehicle's lock PIN.", leaked(vec![&PIN_ARG])),
  console_tool(),
]);

/// A read tool: `readOnlyHint` (SPEC §32 M9).
fn read_tool(name: &'static str, operation: &'static str, description: &'static str, args: &'static [&'static Arg]) -> ToolDef
  {
  let tool = Tool::new(name, description, input_schema(args))
    .with_annotations(ToolAnnotations::new().read_only(true));
  ToolDef
    {
    name,
    operation,
    kind: Kind::Read,
    code: 0,
    args,
    tool,
    }
  }

/// A named action through `vehicle.commands.create` (SPEC §32 M6). The code
/// comes from the one named-command table (SPEC §33.8); every vehicle tool
/// takes `vehicle_id`, so it is prepended here.
fn action_tool(name: &'static str, description: &'static str, extra: &[&'static Arg]) -> ToolDef
  {
  let code = crate::named::code_of(name).expect("every MCP action is a named command");
  let mut all = vec![&VEHICLE_ARG];
  all.extend_from_slice(extra);
  let args = leaked(all);
  let tool = Tool::new(name, description, input_schema(args))
    .with_annotations(ToolAnnotations::new().read_only(false));
  ToolDef
    {
    name,
    operation: "vehicle.commands.create",
    kind: Kind::Action,
    code,
    args,
    tool,
    }
  }

/// The raw console behind `[mcp] raw_console` (SPEC §32 M7): a text command,
/// `destructiveHint` (M9).
fn console_tool() -> ToolDef
  {
  let args = leaked(vec![&VEHICLE_ARG, &COMMAND_ARG]);
  let tool = Tool::new("run_console_command", "Send a raw console command to the vehicle's module. Destructive: the module runs the command as typed.", input_schema(args))
    .with_annotations(ToolAnnotations::new().read_only(false).destructive(true));
  ToolDef
    {
    name: "run_console_command",
    operation: "vehicle.commands.create",
    kind: Kind::Console,
    code: 0,
    args,
    tool,
    }
  }

/// The tool row of a name, or `None`.
fn find_tool(name: &str) -> Option<&'static ToolDef>
  {
  TOOLS.iter().find(|tool| tool.name == name)
  }

/// Whether this key sees the tool at all: the endpoint checked `read`
/// (`mcp.post`); actions also need `command`, the raw console additionally
/// the switch (SPEC §32 M6, M7). The real check stays in `invoke`.
fn listed(tool: &ToolDef, caller: &Caller, mcp: &McpSettings) -> bool
  {
  match tool.kind
    {
    Kind::Read => true,
    Kind::Action => has_command(caller),
    Kind::Console => mcp.raw_console && has_command(caller),
    }
  }

/// Whether the caller's key carries the `command` permission.
fn has_command(caller: &Caller) -> bool
  {
  caller.permissions.iter().any(|item| item == "command")
  }

/// The `-32602` the protocol answers with: unknown or unlisted tools and bad
/// arguments (SPEC §32 M8). `data` carries the operation's field errors
/// when the refusal came from `invoke`; the errors hold
/// pointers and sentences, never an argument value.
fn invalid_params(detail: impl std::fmt::Display, data: Option<Value>) -> McpError
  {
  McpError::invalid_params(detail.to_string(), data)
  }

/// An extension the handler cannot find. Unreachable when the router built
/// the request; the handler refuses rather than guess.
fn missing_state() -> McpError
  {
  McpError::internal_error("the request lost its context", None)
  }

/// Checks the arguments against the tool's schema. The MCP client gets the
/// protocol's invalid-params error (SPEC §32 M8).
fn check_arguments(tool: &ToolDef, arguments: &JsonObject) -> Result<(), McpError>
  {
  for name in arguments.keys()
    {
    if !tool.args.iter().any(|arg| arg.name == name)
      {
      return Err(invalid_params(format!("Unknown argument {name}."), None));
      }
    }
  for arg in tool.args
    {
    let Some(value) = arguments.get(arg.name)
    else
      {
      if arg.required
        {
        return Err(invalid_params(format!("The argument {} is required.", arg.name), None));
        }
      continue;
      };
    check_value(arg, value)?;
    }
  Ok(())
  }

/// One argument value against its schema row.
fn check_value(arg: &Arg, value: &Value) -> Result<(), McpError>
  {
  let bad = |detail: String| invalid_params(format!("The argument {} is not valid: {detail}", arg.name), None);
  match arg.ty
    {
    Ty::Str =>
      {
      let Some(text) = value.as_str()
      else
        {
        return Err(bad("expected a string".to_string()));
        };
      let chars = text.chars().count() as i64;
      if let Some(min) = arg.min
        && chars < min
        {
        return Err(bad(format!("at least {min} characters")));
        }
      if let Some(max) = arg.max
        && chars > max
        {
        return Err(bad(format!("at most {max} characters")));
        }
      if !arg.values.is_empty() && !arg.values.contains(&text)
        {
        return Err(bad(format!("one of {}", arg.values.join(", "))));
        }
      if arg.plain && (text.contains(',') || text.chars().any(|ch| ch.is_control()))
        {
        return Err(bad("no comma and no control character".to_string()));
        }
      // The raw console command holds no control character; a comma is
      // fine. REST keeps its own rule for text commands.
      if arg.no_controls && text.chars().any(|ch| ch.is_control())
        {
        return Err(bad("no control character".to_string()));
        }
      }
    Ty::Int =>
      {
      let Some(number) = value.as_i64()
      else
        {
        return Err(bad("expected an integer".to_string()));
        };
      if let Some(min) = arg.min
        && number < min
        {
        return Err(bad(format!("at least {min}")));
        }
      if let Some(max) = arg.max
        && number > max
        {
        return Err(bad(format!("at most {max}")));
        }
      }
    Ty::Bool =>
      {
      if !value.is_boolean()
        {
        return Err(bad("expected a boolean".to_string()));
        }
      }
    }
  Ok(())
  }

/// The `params` and `body` the tool's operation receives (SPEC §32 M5): a
/// read tool passes its arguments as the operation's parameters; an action
/// sends `vehicle.commands.create`'s code and CSV parameters; the console
/// sends a text command.
fn request_of(tool: &ToolDef, arguments: &JsonObject) -> (Value, Value)
  {
  match tool.kind
    {
    Kind::Read => (Value::Object(arguments.clone()), json!({})),
    Kind::Action => (json!({ "vehicle_id": arguments["vehicle_id"] }), json!(
      {
      "code": tool.code,
      "params": action_params(tool, arguments),
      })),
    Kind::Console => (json!({ "vehicle_id": arguments["vehicle_id"] }), json!(
      {
      "text": arguments["command"],
      })),
    }
  }

/// The CSV parameter string of one action (SPEC §32 M6). The one
/// named-command table turns the name into the parameters (SPEC §33.8);
/// the arguments were checked against the tool's schema above.
fn action_params(tool: &ToolDef, arguments: &JsonObject) -> String
  {
  // Codes 20-23 hide the whole parameter (SPEC §7.4), so the PIN travels
  // as the parameter and the log and audit redact it.
  crate::named::params_of(tool.name, arguments)
  }

/// A still-open command: its state and id, and the pointer to
/// `get_command` (SPEC §32 M7). Not an error: the command was accepted.
/// Two text items: the JSON of `structuredContent`, then the sentence.
fn pending_result(command: &Value, id: &str) -> CallToolResult
  {
  let text = format!("The command is still running. Call the get_command tool with command_id \"{id}\" to fetch its result.");
  let mut result = CallToolResult::success(vec![ContentBlock::text(command.to_string()), ContentBlock::text(text)]);
  result.structured_content = Some(command.clone());
  result
  }

/// A poll that failed: the command stands, but its state could
/// not be read. Not an error, and never a reason to send the command
/// again: the text says it was sent, and points at `get_command`.
fn unreadable_result(submitted: &Value, id: &str) -> CallToolResult
  {
  let text = format!("The command was sent (command_id \"{id}\"), but its state could not be read just now. Do not send it again: call the get_command tool with command_id \"{id}\" until it reports the result.");
  let mut result = CallToolResult::success(vec![ContentBlock::text(submitted.to_string()), ContentBlock::text(text)]);
  result.structured_content = Some(submitted.clone());
  result
  }

/// A finished command. A final state other than `completed` —
/// `failed` or `expired` (`ovms-core/src/model.rs`, `CommandState`) — is a
/// tool error with the same body; `completed` is a normal result.
fn command_result(body: Value) -> CallToolResult
  {
  if body.get("state").and_then(Value::as_str).is_some_and(|state| state == "failed" || state == "expired")
    {
    CallToolResult::structured_error(body)
    }
  else
    {
    CallToolResult::structured(body)
    }
  }

/// The moment a wait must end: the earlier of submission plus
/// `command_wait_seconds` and request start plus `handler_timeout_seconds`
/// minus 2 (SPEC §32 M7). A handler timeout of `0` leaves only the first
/// bound; a timeout of 1 or 2, and a wait of `0`, leave nothing — the
/// answer is the pending command at once.
fn wait_deadline(start: McpStart, wait_secs: u64) -> tokio::time::Instant
  {
  let mut deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs);
  if let Some(cap) = start.cap
    && cap < deadline
    {
    deadline = cap;
    }
  deadline
  }

/// Waits for a submitted command until the wait deadline, polling
/// `vehicle.command.get` through `invoke` (SPEC §32 M5, M7). A timed-out
/// wait never submits the command again: the id stays valid, and
/// `get_command` reaches the same command later. The wait stops early when
/// the request's rmcp cancellation token fires: the client dropped the
/// connection or cancelled the request (rmcp's `tower.rs` arms a
/// per-request token for exactly this, issue #857), or the server is
/// shutting down.
async fn await_command(ctx: &Ctx<'_>, caller: &Caller, ct: &CancellationToken, start: McpStart, submitted: &Value, vehicle_id: &str, wait_secs: u64) -> CallToolResult
  {
  let Some(id) = submitted.get("id").and_then(Value::as_str)
  else
    {
    return command_result(submitted.clone());
    };
  let params = json!({ "vehicle_id": vehicle_id, "command_id": id });
  let empty = json!({});
  let deadline = wait_deadline(start, wait_secs);
  loop
    {
    // The client went away (or cancelled the request): stop polling.
    if ct.is_cancelled()
      {
      return pending_result(submitted, id);
      }
    let body = match invoke(ctx, Some(caller), "vehicle.command.get", &params, &empty).await
      {
      Ok(answer) => answer.body,
      Err(_) =>
        {
        // The command read failed; the submit answer still names the id.
        return unreadable_result(submitted, id);
        }
      };
    if body.get("state").and_then(Value::as_str) != Some("pending")
      {
      return command_result(body);
      }
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    if left.is_zero()
      {
      return pending_result(&body, id);
      }
    // A poll interval would run past the deadline: sleep to the deadline
    // and answer the pending command without polling again.
    if left > Duration::from_millis(POLL_MS)
      {
      tokio::select!
        {
        _ = ct.cancelled() => return pending_result(submitted, id),
        _ = tokio::time::sleep(Duration::from_millis(POLL_MS)) =>
          {
          }
        }
      }
    else
      {
      tokio::select!
        {
        _ = ct.cancelled() => return pending_result(submitted, id),
        _ = tokio::time::sleep(left) => return pending_result(&body, id),
        }
      }
    }
  }

/// The MCP handler. It holds the server's version string, read once per
/// request when `serve` builds the service; the caller, the services, and
/// the settings of one request travel in the request's extensions (SPEC §32
/// M5), so no caller identity is ever stored in the service or shared.
struct McpHandler
  {
  /// The server's real version (`HttpServices::version`).
  version: Arc<String>,
  }

impl ServerHandler for McpHandler
  {
  /// The server's own description: tools, identity, and a sentence about
  /// the API keys (SPEC §32 M2).
  fn get_info(&self) -> ServerConfig
    {
    ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
      .with_server_info(Implementation::new("ovms-server-x", self.version.as_str()))
      .with_instructions("An OVMS vehicle server. Read tools answer vehicle state; action tools send commands when the API key allows them.")
    }

  /// One tool by name, straight from the table. rmcp's
  /// `tower.rs` calls it through a fresh service instance, with no request
  /// context, to read a tool's schema for the SEP-2243 `Mcp-Param-*`
  /// header checks (`tool_schema`) — so it must not decide access: the
  /// permission gating stays in `list_tools` and `call_tool`.
  fn get_tool(&self, name: &str) -> Option<Tool>
    {
    find_tool(name).map(|tool| tool.tool.clone())
    }

  /// `tools/list`: the table filtered by the key's permissions and the
  /// `[mcp] raw_console` switch (SPEC §32 M6, M7).
  async fn list_tools(&self, _request: Option<PaginatedRequestParams>, context: RequestContext<RoleServer>) -> Result<ListToolsResult, McpError>
    {
    let (caller, mcp) = identity_of(&context)?;
    let tools = TOOLS.iter().filter(|tool| listed(tool, caller, mcp)).map(|tool| tool.tool.clone()).collect();
    Ok(ListToolsResult::with_all_items(tools))
    }

  /// `tools/call`: one operation through `invoke` with the key's own
  /// `Caller` (SPEC §32 M5). Refused operations are tool results with
  /// `isError: true`; unknown or unlisted tools and bad arguments are the
  /// protocol's invalid-params error (M8).
  async fn call_tool(&self, request: CallToolRequestParams, context: RequestContext<RoleServer>) -> Result<CallToolResponse, McpError>
    {
    let (caller, mcp) = identity_of(&context)?;
    let (services, snap) = state_of(&context)?;
    let ct = context.ct.clone();
    let start = start_of(&context);
    let Some(tool) = find_tool(&request.name)
    else
      {
      return Err(invalid_params("The tool does not exist.", None));
      };
    if !listed(tool, caller, mcp)
      {
      return Err(invalid_params("The tool is not listed for this key.", None));
      }
    let arguments = request.arguments.unwrap_or_default();
    check_arguments(tool, &arguments)?;
    // The Ctx of this request only: services, snapshot, address, host —
    // the same front half REST builds (`entry_rest`).
    let ip = parts_ip(&context);
    let secure = parts_secure(&context);
    let host = parts_host(&context);
    let problem_cookie: crate::handle::ProblemCookie = Arc::new(std::sync::Mutex::new(None));
    let ctx = Ctx
      {
      services,
      snap,
      ip: &ip,
      secure,
      cookie: None,
      oidc_state: None,
      problem_cookie: &problem_cookie,
      user_agent: None,
      host: &host,
      unpaged: false,
      ws_peers: None,
      };
    let (params, body) = request_of(tool, &arguments);
    let (result, outcome) = match invoke(&ctx, Some(caller), tool.operation, &params, &body).await
      {
      Ok(answer) =>
        {
        // An action or the raw console waits for a pending
        // command within the two wait bounds (SPEC §32 M7); a read tool
        // answers at once — `get_command` too, whatever the command's
        // state.
        if tool.kind != Kind::Read
          && answer.body.get("state").and_then(Value::as_str) == Some("pending")
          {
          let wait = mcp.command_wait_seconds;
          let vehicle_id = arguments["vehicle_id"].as_str().unwrap_or("");
          let result = await_command(&ctx, caller, &ct, start, &answer.body, vehicle_id, wait).await;
          let outcome = if result.is_error == Some(true)
            {
            "error".to_string()
            }
          else if result.structured_content.as_ref().and_then(|body| body.get("state")).and_then(Value::as_str) == Some("pending")
            {
            "pending".to_string()
            }
          else
            {
            "ok".to_string()
            };
          (result, outcome)
          }
        else if tool.kind != Kind::Read
          {
          // A final state other than `completed` is a tool error with
          // the same body.
          let outcome = match answer.body.get("state").and_then(Value::as_str)
            {
            Some(state @ ("failed" | "expired")) => format!("error:{state}"),
            _ => "ok".to_string(),
            };
          (command_result(answer.body), outcome)
          }
        else
          {
          (CallToolResult::structured(answer.body), "ok".to_string())
          }
        }
      Err(problem) if problem.code == "validation" =>
        {
        // M8: bad arguments are the protocol's invalid-params error, with
        // the operation's field errors in `data`. The errors
        // carry pointers and sentences, never an argument value.
        let data = json!(problem.errors.iter().map(|item| json!({"pointer": item.pointer, "detail": item.detail})).collect::<Vec<_>>());
        return Err(invalid_params(problem.detail, Some(data)));
        }
      // M8: a refused operation is a tool result, not a protocol error.
      Err(problem) =>
        {
        let outcome = format!("error:{}", problem.code);
        (CallToolResult::structured_error(problem.json()), outcome)
        }
      };
    // SPEC §32 M10 (round brief): one DEBUG line per tool call, with the
    // user, the tool and the outcome. Never the arguments: `lock_vehicle`
    // carries a PIN (SPEC §13).
    let user = caller.principal.username().unwrap_or("-");
    tracing::debug!(target: "http", user, tool = tool.name, outcome, "mcp tool call");
    Ok(result.into())
    }
  }

/// The caller and the MCP settings of this request, read from the HTTP
/// parts rmcp put into the context's extensions. The caller comes from this
/// request only — never from the service or any shared state (SPEC §32 M5).
fn identity_of(context: &RequestContext<RoleServer>) -> Result<(&Caller, &McpSettings), McpError>
  {
  let parts = context.extensions.get::<http::request::Parts>().ok_or_else(missing_state)?;
  let caller = parts.extensions.get::<Caller>().ok_or_else(missing_state)?;
  let mcp = parts.extensions.get::<McpSettings>().ok_or_else(missing_state)?;
  Ok((caller, mcp))
  }

/// The request start and the handler-timeout cap of this request, taken at
/// the top of `serve`. A request that lost them (unreachable
/// through the router) waits on `command_wait_seconds` alone.
fn start_of(context: &RequestContext<RoleServer>) -> McpStart
  {
  context
    .extensions
    .get::<http::request::Parts>()
    .and_then(|parts| parts.extensions.get::<McpStart>().copied())
    .unwrap_or(McpStart
      {
      cap: None,
      })
  }

/// The services and the settings snapshot of this request.
fn state_of(context: &RequestContext<RoleServer>) -> Result<(&HttpServices, &HttpSnapshot), McpError>
  {
  let parts = context.extensions.get::<http::request::Parts>().ok_or_else(missing_state)?;
  let services = parts.extensions.get::<HttpServices>().ok_or_else(missing_state)?;
  let snap = parts.extensions.get::<HttpSnapshot>().ok_or_else(missing_state)?;
  Ok((services, snap))
  }

/// The client address after trusted-proxy processing (SPEC §14).
fn parts_ip(context: &RequestContext<RoleServer>) -> String
  {
  context
    .extensions
    .get::<http::request::Parts>()
    .map(|parts|
      {
      parts
        .extensions
        .get::<ClientIp>()
        .map(|ip| ip.0.to_string())
        .or_else(|| parts.extensions.get::<Arc<ConnParts>>().map(|parts| parts.peer.ip().to_string()))
        .unwrap_or_else(|| "127.0.0.1".to_string())
      })
    .unwrap_or_else(|| "127.0.0.1".to_string())
  }

/// The request's HTTPS verdict, computed by the `client_address` middleware.
fn parts_secure(context: &RequestContext<RoleServer>) -> bool
  {
  context
    .extensions
    .get::<http::request::Parts>()
    .and_then(|parts| parts.extensions.get::<RequestSecure>().map(|secure| secure.0))
    .unwrap_or(false)
  }

/// The request's host, without the port.
fn parts_host(context: &RequestContext<RoleServer>) -> String
  {
  context
    .extensions
    .get::<http::request::Parts>()
    .and_then(|parts| parts.headers.get(header::HOST).and_then(|value| value.to_str().ok()))
    .map(host_without_port)
    .unwrap_or("")
    .to_string()
  }

/// The endpoint (SPEC §32 M1): `POST /api/v2/mcp`. The router answers every
/// method but `POST` with `405` and honours `[mcp] enabled` with `404`
/// before anything else. The credential is an API key with `read` (M3);
/// the `Origin` rule is the WebSocket one (M4). The request goes to rmcp
/// with the already buffered body and the caller in its extensions.
pub(crate) async fn serve(settings: &Arc<dyn crate::router::HttpSettings>, tls: bool, services: HttpServices, request: axum::extract::Request) -> axum::response::Response
  {
  // The request start and the live handler timeout bound the
  // command wait (`McpStart`); the timeout is read per request, so a
  // reload applies to new requests (SPEC §32 M7).
  let started = tokio::time::Instant::now();
  let timeout = settings.handler_timeout_seconds();
  let cap = if timeout == 0
    {
    None
    }
  else
    {
    // A timeout of 1 or 2 makes the cap request start itself — already
    // past, so the wait ends at once.
    Some(started + Duration::from_secs(timeout.saturating_sub(2)))
    };
  let version = Arc::new(services.version.clone());
  let snap = settings.load();
  let mcp = settings.mcp();
  if !mcp.enabled
    {
    return problem_response(not_found("No such resource."), None);
    }
  if request.method() != Method::POST
    {
    return problem_response(method_not_allowed("POST".to_string()), None);
    }
  let raw = request.extensions().get::<RawBody>().map(|body| body.0.clone()).unwrap_or_default();
  // M3: the credential is a Bearer API key. A session cookie is ignored,
  // so a request without `Authorization` has no credential at all.
  if request.headers().get(header::AUTHORIZATION).is_none()
    {
    return problem_response(unauthorized("unauthenticated", "An API key with the read permission is required.", false), None);
    }
  let Some(op) = operation("mcp.post")
  else
    {
    return problem_response(internal(), None);
    };
  let prepared = match prepare(&services, CallMeta
    {
    headers: request.headers(),
    extensions: request.extensions(),
    method: request.method(),
    body_empty: raw.iter().all(|byte| byte.is_ascii_whitespace()),
    tls,
    }, op, &snap).await
    {
    Ok(prepared) => prepared,
    Err(problem) => return problem_response(problem, None),
    };
  let Some(caller) = prepared.caller
  else
    {
    return problem_response(unauthorized("unauthenticated", "An API key with the read permission is required.", false), None);
    };
  // O2, M3: API keys only. A JWT (or any other bearer credential) is 403.
  if !matches!(caller.principal, Principal::ApiKey { .. })
    {
    return problem_response(forbidden("forbidden", "The MCP endpoint accepts an API key only."), None);
    }
  // M3: a key without `read` is `insufficient_scope` — the same decision
  // every other operation's permission mapping makes.
  if let Err(err) = decide(&caller, "mcp.post")
    {
    let problem = match err
      {
      AuthError::InsufficientScope => crate::problem::insufficient_scope("read"),
      _ => decide_problem(err, "mcp.post"),
      };
    return problem_response(problem, None);
    }
  // M4: a present `Origin` must pass the WebSocket same-origin rule.
  if let Some(origin) = request.headers().get(header::ORIGIN)
    {
    let Ok(origin) = origin.to_str()
    else
      {
      return problem_response(forbidden("forbidden", "The Origin header does not match this server."), None);
      };
    let host = request.headers().get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or("");
    let peer = request.extensions().get::<Arc<ConnParts>>().map(|parts| parts.peer.ip());
    let scheme = request_scheme(tls, peer, &snap.trusted, request.headers());
    if origin.trim().is_empty() || !origin_matches(origin, &snap.public_url, scheme, host)
      {
      return problem_response(forbidden("forbidden", "The Origin header does not match this server."), None);
      }
    }
  // Hand rmcp a request whose body is the buffered body, and put the
  // caller and what `Ctx` needs into the extensions. The rmcp tower layer
  // injects these parts into the handler's context (tower.rs of rmcp:
  // "inject request part to extensions").
  let body_cap = usize::try_from(snap.body_bytes).unwrap_or(usize::MAX);
  let (mut parts, _) = request.into_parts();
  parts.extensions.insert(services);
  parts.extensions.insert(snap);
  parts.extensions.insert(mcp);
  parts.extensions.insert(caller);
  parts.extensions.insert(McpStart
    {
    cap,
    });
  let request = http::Request::from_parts(parts, axum::body::Body::from(raw));
  // M2: stateless, JSON answers, host allow-list off (the server checks
  // `Origin` itself), the server's own body cap. No session is kept.
  let config = StreamableHttpServerConfig::default()
    .with_legacy_session_mode(false)
    .with_json_response(true)
    .disable_allowed_hosts()
    .with_max_request_body_bytes(body_cap);
  // The handler carries the server's real version for `get_info`;
  // the factory builds a fresh one per request, as before.
  let service = StreamableHttpService::new(move || Ok(McpHandler
    {
    version: Arc::clone(&version),
    }), Arc::new(NeverSessionManager::default()), config);
  let response = tower::ServiceExt::oneshot(service, request).await.unwrap_or_else(|never| match never {});
  let (parts, body) = response.into_parts();
  axum::response::Response::from_parts(parts, axum::body::Body::new(body))
  }

#[cfg(test)]
mod table
  {
  /// SPEC §33.8: the four HTTP-v2-only names of the one named-command
  /// table get no MCP tool; the tool list of a `command` key proves it on
  /// the wire (`tests/mcp.rs`).
  #[test]
  fn mcp_tool_list_has_no_unlock_valet_or_homelink()
    {
    let tools: Vec<&str> = super::TOOLS.iter().map(|tool| tool.name).collect();
    for row in crate::named::TABLE.iter().filter(|row| row.http_v2_only)
      {
      assert!(!tools.contains(&row.name), "{} has no MCP tool", row.name);
      }
    }
  }
