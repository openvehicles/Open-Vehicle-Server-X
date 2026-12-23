// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `ovms-loadgen`: load generator for the stage 4 (hardening) work.
//!
//! Two subcommands. `setup` provisions users, vehicles and API keys over
//! the public HTTP v2 REST API only, and writes every credential to
//! `<state>/credentials.json` (mode 0600, never printed). `run` drives MP
//! modules and apps, MQTT modules and apps, WS v2 subscribers and HTTP v1
//! pollers against the server, samples the server process, and writes
//! `<out>/<name>-<UTC stamp>.json` and `.md`.

pub mod backoff;
pub mod cli;
pub mod mariadb;
pub mod client;
pub mod credentials;
pub mod mqtt_client;
pub mod payload;
pub mod refusal;
pub mod report;
pub mod rest;
pub mod run;
pub mod scenario;
pub mod setup;
pub mod stats;
pub mod storm;
pub mod stamp;
pub mod v1_client;
pub mod ws_client;
