// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The `ovms-loadgen` binary.

fn main()
  {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
  if let Err(err) = runtime.block_on(ovms_loadgen::cli::main(args))
    {
    eprintln!("loadgen: {err}");
    std::process::exit(1);
    }
  }
