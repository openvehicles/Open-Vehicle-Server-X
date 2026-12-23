// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The SMTP relay transport, built with lettre. The connection is opened
//! per send; a relay that is down fails the send with a WARN, it does not
//! block the server.

use lettre::transport::smtp::
  {
  authentication::Credentials,
  client::{Tls, TlsParameters},
  AsyncSmtpTransport,
  };

use crate::
  {
  MailError,
  MailSettings,
  TlsKind,
  };

/// Build the relay transport from the mail settings: host, port, TLS mode,
/// and credentials when a username is configured.
pub fn build(settings: &MailSettings, password: &str) -> Result<AsyncSmtpTransport<lettre::Tokio1Executor>, MailError>
  {
  let mut builder = AsyncSmtpTransport::<lettre::Tokio1Executor>::builder_dangerous(settings.smtp_host.clone()).port(settings.smtp_port);
  builder = match settings.smtp_tls
    {
    TlsKind::None => builder.tls(Tls::None),
    TlsKind::Starttls => builder.tls(Tls::Required(tls_parameters(&settings.smtp_host)?)),
    TlsKind::Tls => builder.tls(Tls::Wrapper(tls_parameters(&settings.smtp_host)?)),
    };
  if !settings.username.is_empty()
    {
    builder = builder.credentials(Credentials::new(settings.username.clone(), password.to_string()));
    }
  Ok(builder.build())
  }

/// TLS parameters for the relay's hostname, for STARTTLS or a wrapper.
fn tls_parameters(domain: &str) -> Result<TlsParameters, MailError>
  {
  TlsParameters::new(domain.to_string())
    .map_err(|err| MailError::Config(format!("tls for {domain}: {err}")))
  }