// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! ovms-server-x. This round is the process, its config, logs, and listeners.

mod apiv2;
mod config;
mod democar;
mod sample;
pub mod import_perl;
#[cfg(feature = "forum")]
pub mod import_drupal_forum;
mod limits;
mod listen;
#[cfg(any(feature = "forum", feature = "support"))]
mod discuss;
mod log;
mod mp;
mod net;
mod server;
mod session;
mod stores;
mod tls;

pub use config::
  {
  Config,
  CoreBackend,
  EmailVerification,
  HistoryBackend,
  MailTransport,
  mock_endpoint_warnings,
  SmtpTls,
  };
pub use sample::
  {
  vehicle_slot,
  METRICS_TYPE,
  };
pub use server::
  {
  run,
  test_start,
  test_start_reloadable,
  Bound,
  Running,
  ServerHandle,
  };

/// Pin the auto-close sweep's clock (tests). `0` reads the wall clock.
#[cfg(feature = "support")]
pub fn pin_clock(ms: i64)
  {
  discuss::pin_clock(ms);
  }

/// The server version (SPEC §18), for example `5.0.1`: what the API, the log
/// and the MP clients get.
pub static VERSION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| version_base(env!("OVMS_SERVER_VERSION")));

/// The built feature names, in the order `--version` prints them (SPEC
/// §18, §26.1). Empty in the default build.
pub fn built_features() -> &'static [&'static str]
  {
  BUILT_FEATURES
  }

const BUILT_FEATURES: &[&str] =
  &[
  #[cfg(feature = "site")]
  "site",
  #[cfg(feature = "forum")]
  "forum",
  #[cfg(feature = "support")]
  "support",
  ];

/// The `--version` line: [`VERSION`] plus one ` +<name>` per built feature
/// (SPEC §18).
pub fn version_line() -> String
  {
  let mut line = VERSION.clone();
  for name in BUILT_FEATURES
    {
    line.push_str(" +");
    line.push_str(name);
    }
  line
  }

/// SPEC §18 (owner 2027-01-01). `git describe` prints the tag with its `v`
/// and, past a tag, `-<n>-g<hash>`. The printed version drops that `v`:
///
/// - a tagged commit is the tag without `v` (`v5.0.1` → `5.0.1`);
/// - commits after a tag keep the tag without `v` and the `-<n>-g<hash>`
///   (`v5.0.1-42-g37ea0e7` → `5.0.1-42-g37ea0e7`);
/// - no tag is `5.0.<build date>-g<hash>`;
/// - no git is `5.0.<build date>-unknown`.
///
/// `build.rs` stores `5.0.<date>-<describe>`, or `5.0.unknown-unknown` when
/// neither is known. A describe that is already a hash has no `v` to drop.
pub fn version_base(stored: &str) -> String
  {
  let Some(rest) = stored.strip_prefix("5.0.")
  else
    {
    return stored.to_string();
    };
  let Some((date, describe)) = rest.split_once('-')
  else
    {
    return stored.to_string();
    };
  if let Some(tag) = describe.strip_prefix('v')
    {
    return tag.to_string();
    }
  if describe == "unknown"
    {
    return format!("5.0.{date}-unknown");
    }
  format!("5.0.{date}-g{describe}")
  }

/// Install the logging pipeline. Idempotent. `run` installs it too;
/// installing it before the config loads means the startup WARNs of
/// `Config::load` — an ignored feature section (SPEC §12, §26.1) — reach
/// the log.
pub fn install_log()
  {
  log::install();
  }

#[cfg(test)]
mod version_tests
  {
  use super::
    {
    version_base,
    version_line,
    VERSION,
    };
  // Each feature combination reads it in its own branch below.
  #[allow(unused_imports)]
  use super::built_features;

  /// SPEC §18: `--version` prints the base version and appends one
  /// ` +<name>` per built feature, in that order. The test runs in both
  /// builds (default and `--features forum,support`) and asserts what each
  /// build prints.
  #[test]
  fn version_lists_built_features()
    {
    let line = version_line();
    let base = VERSION.clone();
    assert!(line.starts_with("5.0."), "{line}");
    assert!(line.starts_with(&base), "{line}");
    #[cfg(not(any(feature = "site", feature = "forum", feature = "support")))]
      {
      let empty: &[&str] = &[];
      assert_eq!(built_features(), empty, "the default build lists no features");
      assert_eq!(line, base, "the default build lists no features: {line}");
      }
    #[cfg(feature = "site")]
      {
      assert!(line.contains(" +site"), "{line}");
      }
    #[cfg(not(feature = "site"))]
      {
      assert!(!line.contains("site"), "{line}");
      }
    #[cfg(all(feature = "forum", not(feature = "site")))]
      {
      assert_eq!(built_features().first(), Some(&"forum"), "forum prints before the other features");
      }
    #[cfg(feature = "forum")]
      {
      assert!(line.contains(" +forum"), "{line}");
      }
    #[cfg(not(feature = "forum"))]
      {
      assert!(!line.contains("forum"), "{line}");
      }
    #[cfg(feature = "support")]
      {
      assert!(line.ends_with(" +support"), "{line}");
      }
    #[cfg(not(feature = "support"))]
      {
      assert!(!line.contains("support"), "{line}");
      }
    #[cfg(all(feature = "forum", feature = "support", not(feature = "site")))]
      {
      assert!(built_features().starts_with(&["forum", "support"][..]), "{:?}", built_features());
      }
    #[cfg(all(feature = "site", feature = "forum", feature = "support"))]
      {
      assert_eq!(built_features(), &["site", "forum", "support"][..]);
      assert!(line.ends_with(" +site +forum +support"), "{line}");
      }
    }

  /// SPEC §18: a tagged commit prints the tag without `v`.
  #[test]
  fn version_tagged_commit_drops_v()
    {
    assert_eq!(version_base("5.0.20270101-v5.0.1"), "5.0.1");
    assert_eq!(version_base("5.0.20261219-v5.0.20261218-rc1"), "5.0.20261218-rc1");
    }

  /// SPEC §18: commits after a tag keep the tag without `v` and `-<n>-g<hash>`.
  #[test]
  fn version_after_tag_keeps_distance_and_hash()
    {
    assert_eq!(version_base("5.0.20270102-v5.0.1-42-g37ea0e7"), "5.0.1-42-g37ea0e7");
    }

  /// SPEC §18: no tag prints `5.0.<build date>-g<hash>`.
  #[test]
  fn version_no_tag_uses_build_date_and_hash()
    {
    assert_eq!(version_base("5.0.20261219-37ea0e7"), "5.0.20261219-g37ea0e7");
    }

  /// SPEC §18: no git prints `5.0.<build date>-unknown`.
  #[test]
  fn version_no_git_is_unknown()
    {
    assert_eq!(version_base("5.0.20261219-unknown"), "5.0.20261219-unknown");
    assert_eq!(version_base("5.0.unknown-unknown"), "5.0.unknown-unknown");
    }
  }

#[cfg(test)]
mod limit_tests;

#[cfg(test)]
mod auth_warn_tests;

#[cfg(test)]
mod mqtt_ws_tests;

#[cfg(test)]
mod login_store_tests;

#[cfg(test)]
mod key_tests;

#[cfg(test)]
mod config_warn_tests;

/// Log one config error at ERROR on the `config` target, installing the
/// log first so it reaches stderr even before the config has loaded.
pub fn log_config_error(err: &str)
  {
  log::install();
  tracing::error!(target: "config", "{err}");
  }
