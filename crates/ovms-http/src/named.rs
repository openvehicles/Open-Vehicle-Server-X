// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The named commands (SPEC §33.8): one table that turns a name into a
//! command code and parameters. The MCP tool table (SPEC §32) and
//! `vehicle.commands.create` both read it, so the two cannot drift apart.
//! Four names are HTTP v2 only and have no MCP tool. A named command is
//! sent as the code command of SPEC §7.4; the stored command and its views
//! show the code and the parameters, never the name.

use serde_json::
  {
  Map,
  Value,
  };

use crate::problem::validation;

/// The kind of one argument value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind
  {
  Int,
  Str,
  Bool,
  }

/// One argument of one name. The checks are those of the MCP tools
/// (SPEC §33.8): ranges for integers, lengths for strings, an enum where
/// the schema has one, and the PIN rule of the `lock_vehicle` tool.
struct Arg
  {
  name: &'static str,
  kind: Kind,
  /// Inclusive range for an integer, character count for a string.
  min: Option<i64>,
  max: Option<i64>,
  /// Allowed words for a string argument.
  values: &'static [&'static str],
  /// A value that may hold neither a comma nor a control character: the
  /// vehicle PIN, whose command code hides the whole parameter (SPEC §7.4).
  pin: bool,
  }

/// One row of the table.
pub(crate) struct Named
  {
  pub name: &'static str,
  pub code: u32,
  /// HTTP v2 only: the MCP tool table has no tool of this name (SPEC §33.8).
  #[cfg_attr(not(test), allow(dead_code))]
  pub http_v2_only: bool,
  args: &'static [Arg],
  }

const NONE: &[Arg] = &[];

const MODE: &[Arg] = &[Arg
  {
  name: "mode",
  kind: Kind::Str,
  min: None,
  max: None,
  values: &["standard", "storage", "range", "performance"],
  pin: false,
  }];

const AMPS: &[Arg] = &[Arg
  {
  name: "amps",
  kind: Kind::Int,
  min: Some(1),
  max: Some(255),
  values: &[],
  pin: false,
  }];

const CLIMATE: &[Arg] = &[Arg
  {
  name: "on",
  kind: Kind::Bool,
  min: None,
  max: None,
  values: &[],
  pin: false,
  }];

const PIN: &[Arg] = &[Arg
  {
  name: "pin",
  kind: Kind::Str,
  min: Some(1),
  max: Some(32),
  values: &[],
  pin: true,
  }];

const BUTTON: &[Arg] = &[Arg
  {
  name: "button",
  kind: Kind::Int,
  min: Some(1),
  max: Some(3),
  values: &[],
  pin: false,
  }];

/// The one table (SPEC §33.8). The order is the table of the SPEC.
pub(crate) static TABLE: &[Named] = &[
  Named
    {
    name: "start_charge",
    code: 11,
    http_v2_only: false,
    args: NONE,
    },
  Named
    {
    name: "stop_charge",
    code: 12,
    http_v2_only: false,
    args: NONE,
    },
  Named
    {
    name: "set_charge_mode",
    code: 10,
    http_v2_only: false,
    args: MODE,
    },
  Named
    {
    name: "set_charge_current",
    code: 15,
    http_v2_only: false,
    args: AMPS,
    },
  Named
    {
    name: "start_cooldown",
    code: 25,
    http_v2_only: false,
    args: NONE,
    },
  Named
    {
    name: "set_climate",
    code: 26,
    http_v2_only: false,
    args: CLIMATE,
    },
  Named
    {
    name: "wake_vehicle",
    code: 18,
    http_v2_only: false,
    args: NONE,
    },
  Named
    {
    name: "lock_vehicle",
    code: 20,
    http_v2_only: false,
    args: PIN,
    },
  Named
    {
    name: "unlock_vehicle",
    code: 22,
    http_v2_only: true,
    args: PIN,
    },
  Named
    {
    name: "valet_on",
    code: 21,
    http_v2_only: true,
    args: PIN,
    },
  Named
    {
    name: "valet_off",
    code: 23,
    http_v2_only: true,
    args: PIN,
    },
  Named
    {
    name: "homelink",
    code: 24,
    http_v2_only: true,
    args: BUTTON,
    },
  ];

/// The row of a name, or `None`.
pub(crate) fn named(name: &str) -> Option<&'static Named>
  {
  TABLE.iter().find(|row| row.name == name)
  }

/// The command code of a name, or `None`.
pub(crate) fn code_of(name: &str) -> Option<u32>
  {
  named(name).map(|row| row.code)
  }

/// The CSV parameter string of one name from its arguments. The arguments
/// are the caller's business: the MCP tools check them against their
/// schemas, `vehicle.commands.create` through [`resolve`].
pub(crate) fn params_of(name: &str, args: &Map<String, Value>) -> String
  {
  match name
    {
    // 0, 1, 3, 4 (SPEC §33.8).
    "set_charge_mode" => match args.get("mode").and_then(Value::as_str)
      {
      Some("storage") => "1".to_string(),
      Some("range") => "3".to_string(),
      Some("performance") => "4".to_string(),
      _ => "0".to_string(),
      },
    "set_charge_current" => args.get("amps").and_then(Value::as_i64).unwrap_or(0).to_string(),
    "set_climate" =>
      if args.get("on").and_then(Value::as_bool).unwrap_or(false)
        {
        "1".to_string()
        }
      else
        {
        "0".to_string()
        },
    // Codes 20-23 hide the whole parameter (SPEC §7.4), so the PIN travels
    // as the parameter and the log and audit redact it.
    "lock_vehicle" | "unlock_vehicle" | "valet_on" | "valet_off" => args.get("pin").and_then(Value::as_str).unwrap_or("").to_string(),
    // The MP wire is 0-based: the module takes the index after `C24,`
    // unchanged, the console subtracts one (SPEC §33.8).
    "homelink" => (args.get("button").and_then(Value::as_i64).unwrap_or(1) - 1).to_string(),
    _ => String::new(),
    }
  }

/// The code and parameters of a named command body (SPEC §33.8). An
/// unknown `name` is a `validation` error at `/name`; a missing, mistyped,
/// out-of-range or unexpected argument is one at `/args/<argument>`.
pub(crate) fn resolve(name: &str, args: Option<&Value>) -> Result<(u32, String), crate::problem::Problem>
  {
  let Some(row) = named(name)
    else
    {
    return Err(validation("/name", "Unknown command name."));
    };
  static EMPTY: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);
  let given = match args
    {
    None | Some(Value::Null) => &*EMPTY,
    Some(Value::Object(map)) => map,
    Some(_) => return Err(validation("/args", "Expected an object.")),
    };
  for key in given.keys()
    {
    if !row.args.iter().any(|arg| arg.name == key.as_str())
      {
      return Err(validation(&format!("/args/{key}"), "Unknown argument."));
      }
    }
  for arg in row.args
    {
    let Some(value) = given.get(arg.name)
      else
      {
      return Err(validation(&format!("/args/{}", arg.name), "Required."));
      };
    check_arg(arg, value)?;
    }
  Ok((row.code, params_of(name, given)))
  }

/// One argument value against its row (SPEC §33.8).
fn check_arg(arg: &Arg, value: &Value) -> Result<(), crate::problem::Problem>
  {
  let pointer = format!("/args/{}", arg.name);
  match arg.kind
    {
    Kind::Int =>
      {
      let Some(number) = value.as_i64()
        else
        {
        return Err(validation(&pointer, "Expected an integer."));
        };
      if let Some(min) = arg.min
        && number < min
        {
        return Err(validation(&pointer, format!("At least {min}.")));
        }
      if let Some(max) = arg.max
        && number > max
        {
        return Err(validation(&pointer, format!("At most {max}.")));
        }
      }
    Kind::Str =>
      {
      let Some(text) = value.as_str()
        else
        {
        return Err(validation(&pointer, "Expected a string."));
        };
      let count = text.chars().count() as i64;
      if let Some(min) = arg.min
        && count < min
        {
        return Err(validation(&pointer, format!("At least {min} characters.")));
        }
      if let Some(max) = arg.max
        && count > max
        {
        return Err(validation(&pointer, format!("At most {max} characters.")));
        }
      if !arg.values.is_empty() && !arg.values.contains(&text)
        {
        return Err(validation(&pointer, format!("One of {}.", arg.values.join(", "))));
        }
      if arg.pin && (text.contains(',') || text.chars().any(|ch| ch.is_control()))
        {
        return Err(validation(&pointer, "No comma and no control character."));
        }
      }
    Kind::Bool =>
      {
      if !value.is_boolean()
        {
        return Err(validation(&pointer, "Expected a boolean."));
        }
      }
    }
  Ok(())
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    code_of,
    params_of,
    resolve,
    TABLE,
    };
  use serde_json::
    {
    json,
    Value,
    };

  /// SPEC §33.8: every name, its exact code and its parameters.
  #[test]
  fn named_commands_map_to_the_expected_codes()
    {
    let code_params: Vec<(&str, u32, String)> = TABLE
      .iter()
      .map(|row|
        {
        let args = match row.name
          {
          "set_charge_mode" => json!({"mode": "storage"}),
          "set_charge_current" => json!({"amps": 20}),
          "set_climate" => json!({"on": true}),
          "lock_vehicle" | "unlock_vehicle" | "valet_on" | "valet_off" => json!({"pin": "1234"}),
          "homelink" => json!({"button": 3}),
          _ => json!({}),
          };
        let (code, params) = resolve(row.name, Some(&args)).expect("valid arguments");
        (row.name, code, params)
        })
      .collect();
    let expect: &[(&str, u32, &str)] = &[
      ("start_charge", 11, ""),
      ("stop_charge", 12, ""),
      ("set_charge_mode", 10, "1"),
      ("set_charge_current", 15, "20"),
      ("start_cooldown", 25, ""),
      ("set_climate", 26, "1"),
      ("wake_vehicle", 18, ""),
      ("lock_vehicle", 20, "1234"),
      ("unlock_vehicle", 22, "1234"),
      ("valet_on", 21, "1234"),
      ("valet_off", 23, "1234"),
      ("homelink", 24, "2"),
      ];
    assert_eq!(code_params.len(), expect.len(), "every name is in the table");
    for (got, (name, code, params)) in code_params.iter().zip(expect)
      {
      assert_eq!(got.0, *name, "order is the table of the SPEC");
      assert_eq!(got.1, *code, "{name}");
      assert_eq!(got.2, *params, "{name}");
      }
    // The remaining mapped values of the argument tables.
    assert_eq!(params_of("set_charge_mode", &serde_json::from_value::<serde_json::Map<String, Value>>(json!({"mode": "standard"})).unwrap()), "0");
    assert_eq!(params_of("set_charge_mode", &serde_json::from_value::<serde_json::Map<String, Value>>(json!({"mode": "range"})).unwrap()), "3");
    assert_eq!(params_of("set_charge_mode", &serde_json::from_value::<serde_json::Map<String, Value>>(json!({"mode": "performance"})).unwrap()), "4");
    assert_eq!(params_of("set_climate", &serde_json::from_value::<serde_json::Map<String, Value>>(json!({"on": false})).unwrap()), "0");
    assert_eq!(params_of("homelink", &serde_json::from_value::<serde_json::Map<String, Value>>(json!({"button": 1})).unwrap()), "0");
    assert_eq!(code_of("wake_vehicle"), Some(18));
    }

  /// SPEC §33.8: a missing argument, a bad value or an unknown name is a
  /// `validation` error with a pointer. The normal paths ran first.
  #[test]
  fn named_command_bad_args_have_a_pointer()
    {
    // The normal path of every refused case below: the same names accept
    // well-formed arguments.
    assert!(resolve("lock_vehicle", Some(&json!({"pin": "1234"}))).is_ok());
    assert!(resolve("start_charge", None).is_ok());
    assert!(resolve("start_charge", Some(&json!({}))).is_ok(), "a name with no argument takes an empty args");
    assert!(resolve("set_climate", Some(&json!({"on": true}))).is_ok());
    assert!(resolve("set_charge_current", Some(&json!({"amps": 20}))).is_ok());
    assert!(resolve("homelink", Some(&json!({"button": 2}))).is_ok());
    let pointer = |name: &str, args: Value|
      {
      let problem = resolve(name, Some(&args)).expect_err("refused");
      assert_eq!(problem.code, "validation", "{name}");
      assert_eq!(problem.status, 400, "{name}");
      problem.errors[0].pointer.clone()
      };
    // A missing required argument.
    assert_eq!(pointer("lock_vehicle", json!({})), "/args/pin");
    // A PIN with a comma.
    assert_eq!(pointer("lock_vehicle", json!({"pin": "12,34"})), "/args/pin");
    // An unknown name.
    {
      let problem = resolve("cooldown_now", None).expect_err("refused");
      assert_eq!(problem.errors[0].pointer, "/name");
    }
    // An argument the name does not take.
    assert_eq!(pointer("start_charge", json!({"pin": "1234"})), "/args/pin");
    assert_eq!(pointer("set_climate", json!({"on": true, "extra": 1})), "/args/extra");
    // A value out of range.
    assert_eq!(pointer("set_charge_current", json!({"amps": 0})), "/args/amps");
    assert_eq!(pointer("set_charge_current", json!({"amps": 256})), "/args/amps");
    // A homelink button outside 1 to 3, and a wrong type.
    assert_eq!(pointer("homelink", json!({"button": 0})), "/args/button");
    assert_eq!(pointer("homelink", json!({"button": "1"})), "/args/button");
    // `args` that is not an object.
    {
      let problem = resolve("start_charge", Some(&json!(5))).expect_err("refused");
      assert_eq!(problem.errors[0].pointer, "/args");
    }
    }
  }
