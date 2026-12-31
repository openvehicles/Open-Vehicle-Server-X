// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The one shared paced sender (SPEC §33.12). The admin broadcast hands it
//! its deliveries, and so does the unused-registration sweep (SPEC §33.13).
//! It sends at `limits.broadcast_pushes_per_minute`, and each delivery
//! reports its final result once to the sender that came with it.

use std::time::Duration;

use tokio::sync::mpsc;

use crate::queue::Push;
use crate::send::
  {
  Delivery,
  SendResult,
  };

type Item = (Delivery, Option<mpsc::UnboundedSender<SendResult>>);

/// The started paced sender.
pub struct Paced
  {
  tx: mpsc::UnboundedSender<Item>,
  }

impl Paced
  {
  /// Start the sender. One worker drains its own queue at the configured
  /// rate (SPEC §33.12).
  pub fn start(push: Push) -> Self
    {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(push, rx));
    Self
      {
      tx,
      }
    }

  /// Hand one delivery to the sender. The queue ends only when the server
  /// stops, and a delivery after that has nowhere to go.
  pub fn send(&self, delivery: Delivery, report: Option<mpsc::UnboundedSender<SendResult>>)
    {
    let _ = self.tx.send((delivery, report));
    }
  }

async fn run(push: Push, mut rx: mpsc::UnboundedReceiver<Item>)
  {
  while let Some((delivery, report)) = rx.recv().await
    {
    // `0` = no pacing. The rate is read for each delivery, so a reload
    // applies at once.
    let rate = push.current().broadcast_pushes_per_minute;
    if rate > 0
      {
      tokio::time::sleep(Duration::from_secs_f64(60.0 / rate as f64)).await;
      }
    push.submit_paced(delivery, report).await;
    }
  }
