// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Argument parsing by hand (`clap` is not in `Cargo.lock`) and the two
//! subcommands.

use crate::scenario::Scenario;
use std::path::PathBuf;

pub enum Command
  {
  Setup
    {
    scenario: PathBuf,
    state: PathBuf,
    admin_password_file: Option<PathBuf>,
    },
  Run
    {
    scenario: PathBuf,
    state: PathBuf,
    out: PathBuf,
    pid: Option<u32>,
    pid_file: Option<PathBuf>,
    },
  MariadbCreate
    {
    target: PathBuf,
    server_config: PathBuf,
    out: PathBuf,
    },
  MariadbDrop
    {
    target: PathBuf,
    name: String,
    },
  }

const USAGE: &str = "usage:
  ovms-loadgen setup --scenario <file.toml> --state <dir> [--admin-password-file <path>]
  ovms-loadgen run   --scenario <file.toml> --state <dir> --out <dir> (--pid <server pid> | --pid-file <path>)
  ovms-loadgen mariadb create --target <local-mariadb.toml> --server-config <server-load.toml> --out <server.toml>
  ovms-loadgen mariadb drop --target <local-mariadb.toml> --name <database>";

pub fn parse(args: &[String]) -> Result<Command, String>
  {
  let Some(sub) = args.first() else
    {
    return Err(USAGE.to_string());
    };
  let rest = &args[1..];
  match sub.as_str()
    {
    "setup" =>
      {
      let scenario = flag(rest, "--scenario")?;
      let state = flag(rest, "--state")?;
      let admin_password_file = opt_flag(rest, "--admin-password-file")?.map(PathBuf::from);
      extra(rest, &["--scenario", "--state", "--admin-password-file"])?;
      Ok(Command::Setup
        {
        scenario,
        state,
        admin_password_file,
        })
      }
    "run" =>
      {
      let scenario = flag(rest, "--scenario")?;
      let state = flag(rest, "--state")?;
      let out = flag(rest, "--out")?;
      let pid = match opt_flag(rest, "--pid")?
        {
        Some(text) => Some(text.parse::<u32>().map_err(|err| format!("--pid: {err}"))?),
        None => None,
        };
      let pid_file = opt_flag(rest, "--pid-file")?.map(PathBuf::from);
      if pid.is_some() && pid_file.is_some()
        {
        return Err("--pid and --pid-file are exclusive".to_string());
        }
      extra(rest, &["--scenario", "--state", "--out", "--pid", "--pid-file"])?;
      Ok(Command::Run
        {
        scenario,
        state,
        out,
        pid,
        pid_file,
        })
      }
    "mariadb" =>
      {
      let Some(action) = rest.first() else
        {
        return Err(format!("mariadb needs create or drop\n{USAGE}"));
        };
      let rest = &rest[1..];
      match action.as_str()
        {
        "create" =>
          {
          let target = flag(rest, "--target")?;
          let server_config = flag(rest, "--server-config")?;
          let out = flag(rest, "--out")?;
          extra(rest, &["--target", "--server-config", "--out"])?;
          Ok(Command::MariadbCreate
            {
            target,
            server_config,
            out,
            })
          }
        "drop" =>
          {
          let target = flag(rest, "--target")?;
          let name = flag_value(rest, "--name")?;
          extra(rest, &["--target", "--name"])?;
          Ok(Command::MariadbDrop
            {
            target,
            name,
            })
          }
        other => Err(format!("unknown mariadb action {other:?}\n{USAGE}")),
        }
      }
    other => Err(format!("unknown subcommand {other:?}\n{USAGE}")),
    }
  }

fn flag(args: &[String], name: &str) -> Result<PathBuf, String>
  {
  let mut items = args.iter();
  while let Some(item) = items.next()
    {
    if item == name
      {
      return items.next().map(PathBuf::from).ok_or_else(|| format!("{name} needs a value"));
      }
    }
  Err(format!("{name} is required\n{USAGE}"))
  }

fn flag_value(args: &[String], name: &str) -> Result<String, String>
  {
  let mut items = args.iter();
  while let Some(item) = items.next()
    {
    if item == name
      {
      return items.next().cloned().ok_or_else(|| format!("{name} needs a value"));
      }
    }
  Err(format!("{name} is required\n{USAGE}"))
  }

fn opt_flag(args: &[String], name: &str) -> Result<Option<String>, String>
  {
  let mut items = args.iter();
  while let Some(item) = items.next()
    {
    if item == name
      {
      let value = items.next().ok_or_else(|| format!("{name} needs a value"))?;
      return Ok(Some(value.clone()));
      }
    }
  Ok(None)
  }

fn extra(args: &[String], known: &[&str]) -> Result<(), String>
  {
  let mut items = args.iter();
  while let Some(item) = items.next()
    {
    if known.contains(&item.as_str())
      {
      let _ = items.next();
      continue;
      }
    return Err(format!("unexpected argument {item:?}\n{USAGE}"));
    }
  Ok(())
  }

pub async fn execute(command: Command) -> Result<(), String>
  {
  match command
    {
    Command::MariadbCreate
      {
      target,
      server_config,
      out,
      } =>
      {
      let name = crate::mariadb::create(&target, &server_config, &out).await?;
      println!("{name}");
      Ok(())
      }
    Command::MariadbDrop
      {
      target,
      name,
      } =>
      {
      crate::mariadb::drop(&target, &name).await?;
      println!("dropped {name}");
      Ok(())
      }
    Command::Setup
      {
      scenario,
      state,
      admin_password_file,
      } =>
      {
      let scenario = Scenario::load(&scenario)?;
      let (_, outcome) = crate::setup::setup(&scenario, &state, admin_password_file.as_deref()).await?;
      println!(
        "setup {}: users created {}, kept {}; vehicles created {}, kept {}; api keys created {}; credentials in {}",
        scenario.name,
        outcome.users_created,
        outcome.users_kept,
        outcome.vehicles_created,
        outcome.vehicles_kept,
        outcome.keys_created,
        state.join("credentials.json").display()
        );
      Ok(())
      }
    Command::Run
      {
      scenario,
      state,
      out,
      pid,
      pid_file,
      } =>
      {
      let scenario = Scenario::load(&scenario)?;
      let report = crate::run::run(&scenario, &state, &out, pid, pid_file).await?;
      match report.cold_start.ms
        {
        Some(ms) => println!("cold start: {} ms (all {} established)", ms, report.cold_start.target),
        None => println!("cold start: not reached (established {}/{} of target)", report.cold_start.established, report.cold_start.target),
        }
      if report.storm.detected
        {
        let storm = &report.storm;
        let when = |stamp: Option<u64>|
          {
          match (storm.start_ms, stamp)
            {
            (Some(start), Some(at)) => format!("{} ms after the drop", at.saturating_sub(start)),
            _ => "not reached".to_string(),
            }
          };
        println!("storm: drop at {} ms, pre-storm {}; 95 % {}; 100 % {}", storm.start_ms.unwrap_or(0), storm.pre_total, when(storm.t95_ms), when(storm.t100_ms));
        println!("storm: 0x03/unavailable answers {}, pre-auth refusals {}", storm.refused_unavailable_total, storm.pre_auth_refusals_total);
        if let Some(another) = storm.another_at_ms
          {
          println!("another storm at {} ms", another);
          }
        println!("{}", crate::report::acceptance(&report));
        }
      for kind in &report.kinds
        {
        println!(
          "{}: target {}, established {}, refused {}, disconnects {}, connect p99 {} ms, latency p50/p99 {}/{} ms, steady p50/p99 {}/{} ms",
          kind.kind,
          kind.target,
          kind.snapshot.established,
          kind.snapshot.refusals,
          kind.snapshot.disconnects,
          option(&kind.snapshot.connect_ms.p99),
          option(&kind.snapshot.latency_ms.p50),
          option(&kind.snapshot.latency_ms.p99),
          option(&kind.snapshot.steady_ms.p50),
          option(&kind.snapshot.steady_ms.p99),
          );
        if !kind.snapshot.http_status.is_empty()
          {
          let statuses: Vec<String> = kind.snapshot.http_status.iter().map(|row| format!("{}:{}", row.status, row.count)).collect();
          println!("{}: responses {}, 429 {}, relogins after 401 {}, statuses {}", kind.kind, kind.snapshot.latency_samples, kind.snapshot.status_count(429), kind.snapshot.relogins_after_401, statuses.join(" "));
          }
        }
      let stamp = report.started_at.clone();
      println!("wrote {} and {}.md", out.join(format!("{}-{stamp}.json", scenario.name)).display(), out.join(format!("{}-{stamp}", scenario.name)).display());
      Ok(())
      }
    }
  }

fn option(value: &Option<u32>) -> String
  {
  value.map(|value| value.to_string()).unwrap_or_else(|| "n/a".to_string())
  }

pub async fn main(args: Vec<String>) -> Result<(), String>
  {
  execute(parse(&args)?).await
  }
