// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! One certificate chain for every TLS listener. Reload replaces it for new handshakes.

use std::fs::File;
use std::io::BufReader;
use std::sync::
  {
  Arc,
  Once,
  };

use arc_swap::ArcSwap;
use rustls::pki_types::CertificateDer;
use rustls::server::
  {
  ClientHello,
  ResolvesServerCert,
  };
use rustls::sign::CertifiedKey;
use rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

use crate::config::Config;

/// The server certificate chain, swappable for new handshakes without
/// touching the running listeners.
pub struct HotCert
  {
  current: Arc<ArcSwap<CertifiedKey>>,
  }

impl HotCert
  {
  /// Load the chain and key from the config, and build the acceptor whose
  /// handshakes resolve their certificate through the hot slot.
  pub fn load(config: &Config) -> Result<(TlsAcceptor, Arc<HotCert>), String>
    {
    install_ring();
    let certified = read_certified(&config.tls.chain_file, &config.tls.key_file)?;
    let current = Arc::new(ArcSwap::from(certified));
    let hot = Arc::new(HotCert
      {
      current: current.clone(),
      });
    let server = server_config(Arc::new(Reload { current }))?;
    Ok((TlsAcceptor::from(Arc::new(server)), hot))
    }

  /// Read and check the certificate material without installing it. A reload
  /// prepares every piece before it applies any of them (review 4, F4).
  pub fn prepare(&self, config: &Config) -> Result<Arc<CertifiedKey>, String>
    {
    read_certified(&config.tls.chain_file, &config.tls.key_file)
    }

  /// Install material `prepare` already checked.
  pub fn install(&self, certified: Arc<CertifiedKey>)
    {
    self.current.store(certified);
    }
  }

/// The cert resolver that reads the hot slot on every handshake, so an
/// install takes effect from the next one.
struct Reload
  {
  current: Arc<ArcSwap<CertifiedKey>>,
  }

impl std::fmt::Debug for Reload
  {
  /// Debug shows only the type name: the resolver holds no printable
  /// certificate material.
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
    formatter.write_str("Reload")
    }
  }

impl ResolvesServerCert for Reload
  {
  /// Hand the current chain to rustls for this handshake.
  fn resolve(&self, _client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>>
    {
    Some(self.current.load_full())
    }
  }

/// ring is the crypto this server ships. It has no post-quantum key exchange, which
/// is why rustls marks the provider deprecated. TLS 1.2 stays on these suites.
#[allow(deprecated)]
pub(crate) fn ring_provider() -> rustls::crypto::CryptoProvider
  {
  rustls::crypto::ring::default_provider()
  }

/// A server config for TLS 1.2 and 1.3 with the given resolver and no
/// client certificate auth.
fn server_config(resolver: Arc<dyn ResolvesServerCert>) -> Result<ServerConfig, String>
  {
  let provider = Arc::new(ring_provider());
  let builder = ServerConfig::builder_with_provider(provider)
    .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
    .map_err(|err| err.to_string())?;
  Ok(builder.with_no_client_auth().with_cert_resolver(resolver))
  }

/// Parse the PEM chain and key into a `CertifiedKey`, with errors named
/// after the config key they came from.
fn read_certified(chain_file: &str, key_file: &str) -> Result<Arc<CertifiedKey>, String>
  {
  let chain = File::open(chain_file).map_err(|err| format!("tls.chain_file {chain_file}: {err}"))?;
  let certs = rustls_pemfile::certs(&mut BufReader::new(chain)).collect::<Result<Vec<CertificateDer<'static>>, _>>().map_err(|err| format!("tls.chain_file {chain_file}: {err}"))?;
  if certs.is_empty()
    {
    return Err(format!("tls.chain_file {chain_file}: no certificates"));
    }
  let key = File::open(key_file).map_err(|err| format!("tls.key_file {key_file}: {err}"))?;
  let key = rustls_pemfile::private_key(&mut BufReader::new(key)).map_err(|err| format!("tls.key_file {key_file}: {err}"))?.ok_or_else(|| format!("tls.key_file {key_file}: no private key"))?;
  let provider = ring_provider();
  let certified = CertifiedKey::from_der(certs, key, &provider).map_err(|err| format!("tls.key_file {key_file}: {err}"))?;
  Ok(Arc::new(certified))
  }

/// Install the ring crypto provider once, before the first config is built.
fn install_ring()
  {
  static ONCE: Once = Once::new();
  ONCE.call_once(||
    {
    let _ = ring_provider().install_default();
    });
  }
