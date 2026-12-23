// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The mock OIDC issuer as a standalone process, for the e2e gate: the gate
//! spawns it, reads its URL from stdout, points `[[auth.oidc]]` at it, and
//! drives the sign-in flows through the real server.
//!
//! Usage: mock-oidc --port N --client-id ID [--client-secret SECRET]
//! [--apple-team TEAM --apple-key-id KID]
//! with port 0 picking a free one. The URL is printed on stdout once the
//! listener is bound. `--apple-team` together with `--apple-key-id` turns
//! the Apple mode on (stage 8): the token endpoint then accepts only the
//! ES256 client-secret JWT signed with the fixed Apple test key.

use ovms_mockoidc::{MockApple, MockConfig, MockIssuer};

#[tokio::main]
/// Parse the CLI flags, start the issuer, print its URL, and park.
async fn main()
  {
  let args: Vec<String> = std::env::args().collect();
  let mut port = 0_u16;
  let mut client_id = String::new();
  let mut client_secret = None;
  let mut apple = None;
  let mut index = 0;
  while index < args.len()
    {
    match args[index].as_str()
      {
      "--port" =>
        {
        index += 1;
        port = args.get(index).and_then(|value| value.parse().ok()).unwrap_or(0);
        }
      "--client-id" =>
        {
        index += 1;
        client_id = args.get(index).cloned().unwrap_or_default();
        }
      "--client-secret" =>
        {
        index += 1;
        client_secret = args.get(index).cloned();
        }
      "--apple-team" =>
        {
        index += 1;
        let team_id = args.get(index).cloned().unwrap_or_default();
        apple = Some(MockApple
          {
          team_id,
          key_id: String::new(),
          });
        }
      "--apple-key-id" =>
        {
        index += 1;
        if let Some(configured) = &mut apple
          {
          configured.key_id = args.get(index).cloned().unwrap_or_default();
          }
        }
      _ => (),
      }
    index += 1;
    }
  let issuer = MockIssuer::start(MockConfig
    {
    port,
    client_id,
    client_secret,
    apple,
    })
    .await
    .expect("the mock issuer starts");
  println!("mock-oidc listening on {}", issuer.issuer_url());
  use std::io::Write;
  let _ = std::io::stdout().flush();
  // Stay alive until the gate kills the process.
  loop
    {
    tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
  }
