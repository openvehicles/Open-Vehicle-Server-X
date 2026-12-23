// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! SPEC §13 lines. The level table is swapped in place on reload, and the
//! per-target (component, vehicle, user) overrides apply per line.

use std::collections::HashMap;
use std::io::
  {
  Write,
  };
use std::sync::
  {
  atomic::
    {
    AtomicU64,
    Ordering,
    },
  Arc,
  Mutex,
  Once,
  OnceLock,
  };
use std::time::
  {
  Duration,
  Instant,
  SystemTime,
  UNIX_EPOCH,
  };

use arc_swap::ArcSwap;
use governor::
  {
  Quota,
  RateLimiter,
  };
use tokio::task_local;
use ovms_auth::ExpiryLru;
use tracing::
  {
  Subscriber,
  field::
    {
    Field,
    Visit,
    },
  span::
    {
    Attributes,
    Record,
    },
  };
use tracing_subscriber::layer::
  {
  Context,
  Layer,
  SubscriberExt,
  };
use tracing_subscriber::registry::LookupSpan;

use crate::config::
  {
  ComponentLevels,
  Config,
  LogFormat,
  LogLevel,
  };

const COMPONENTS: &[&str] =
  &[
  "server",
  "config",
  "core",
  "store",
  "history",
  "auth",
  "v2",
  "mqtt",
  "http",
  "ws",
  "push",
  "mail",
  "democar",
  "discuss",
  ];

task_local!
  {
  static LOCAL: LogLocal;
  }

/// The per-task logging state: the live settings and, when set, the buffer
/// a request collects its own lines into.
#[derive(Clone)]
pub struct LogLocal
  {
  pub settings: Arc<ArcSwap<LogSettings>>,
  pub capture: Option<Arc<Mutex<Vec<String>>>>,
  }

/// One snapshot of the log configuration: the global level and format, plus
/// the per-component, per-vehicle and per-user overrides (SPEC §13).
#[derive(Clone, Debug)]
pub struct LogSettings
  {
  pub level: tracing::Level,
  pub format: LogFormat,
  pub component: HashMap<String, tracing::Level>,
  pub vehicle: HashMap<String, tracing::Level>,
  pub user: HashMap<String, tracing::Level>,
  }

/// The span context a log line reports: the connection, the subject, and
/// whether the subject was authenticated.
#[derive(Default, Clone)]
struct SpanFields
  {
  conn: Option<String>,
  vehicle: Option<String>,
  user: Option<String>,
  authenticated: Option<bool>,
  }

impl LogSettings
  {
  /// Build the settings from one config load.
  pub fn from_config(config: &Config) -> Self
    {
    Self
      {
      level: to_tracing(config.log.level),
      format: config.log.format,
      component: component_map(&config.log.component),
      vehicle: config.log.vehicle.iter().map(|(id, level)| (id.clone(), to_tracing(level.level))).collect(),
      user: config.log.user.iter().map(|(name, level)| (name.clone(), to_tracing(level.level))).collect(),
      }
    }

  /// The level a line gets: the vehicle override, then the user override,
  /// then the component, then the global level. The `?` that marks an
  /// unauthenticated subject is stripped before the lookup.
  pub fn resolve(&self, component: &str, vehicle: Option<&str>, user: Option<&str>) -> tracing::Level
    {
    if let Some(id) = vehicle.map(strip_claim)
      && let Some(level) = self.vehicle.get(id)
      {
      return *level;
      }
    if let Some(name) = user.map(strip_claim)
      && let Some(level) = self.user.get(name)
      {
      return *level;
      }
    if let Some(level) = self.component.get(component)
      {
      return *level;
      }
    self.level
    }
  }

/// Install the panic hook and the global tracing subscriber, once. The
/// `OvmsLayer` below does all the filtering and formatting.
pub fn install()
  {
  static ONCE: Once = Once::new();
  ONCE.call_once(||
    {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info|
      {
      let payload = info.payload().downcast_ref::<&str>().copied().or_else(|| info.payload().downcast_ref::<String>().map(String::as_str)).unwrap_or("panic");
      let location = info.location().map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column())).unwrap_or_default();
      let message = ovms_core::escape_peer_text(&format!("{payload} {location}"));
      let line = format!("{} ERROR server - - panic {message}", format_time(SystemTime::now()));
      let mut out = std::io::stdout().lock();
      let _ = writeln!(out, "{line}");
      previous(info);
      }));
    let subscriber = tracing_subscriber::registry().with(OvmsLayer);
    let _ = tracing::subscriber::set_global_default(subscriber);
    });
  }

/// Run a future under per-task log settings and capture buffer (SPEC §13:
/// per-connection overrides and the captured request log).
pub async fn scope<F: std::future::Future>(local: LogLocal, future: F) -> F::Output
  {
  LOCAL.scope(local, future).await
  }

/// One rate-limited warning held back until its key's minute passes or the
/// entry is swept: what to emit and how many lines it stood for.
struct Pending
  {
  count: u64,
  at: Instant,
  component: &'static str,
  message: String,
  }

const LOG_MAP_CAP: usize = 4_096;

/// E9 (SPEC \u00a714, review SCL-10): the governor's own sweep runs every 32nd
/// `warn_limited` call, not on every call.
static LIMITED_CHECKS: AtomicU64 = AtomicU64::new(0);

/// Record one warning under `key`, rate limited: repeated warnings for the
/// same key collapse to one emitted line plus a count (SPEC §13). Swept and
/// evicted entries first flush the counts they were holding back.
pub fn warn_limited(component: &'static str, key: &str, message: &str)
  {
  let now = Instant::now();
  let expiry = now + Duration::from_secs(60);
  let name = key.to_string();
  let mut counts = limited_counts().lock().expect("log rate counts");
  // E9 (review SCL-10): the expired rows leave first \u2014 their counts are
  // still emitted \u2014 then the least recently used one makes room. The map is
  // an `ExpiryLru`, so no step scans the whole map.
  let expired = counts.expire(now);
  let evicted = if counts.contains_key(&name)
    {
    Vec::new()
    }
  else
    {
    counts.admit(&name, LOG_MAP_CAP, now)
    };
  let entry = match counts.get_mut(&name, now)
    {
    Some(entry) => entry,
    None =>
      {
      counts.put(name.clone(), Pending
        {
        count: 0,
        at: now,
        component,
        message: message.to_string(),
        }, now, expiry);
      counts.get_mut(&name, now).expect("the entry was just inserted")
      }
    };
  entry.count += 1;
  entry.at = now;
  entry.component = component;
  entry.message = message.to_string();
  let suppressed = limited().check_key(&key.to_string()).is_err();
  let shown = if suppressed
    {
    None
    }
  else
    {
    counts.remove(&name).map(|item| (item.component, item.message, item.count))
    };
  drop(counts);
  if LIMITED_CHECKS.fetch_add(1, Ordering::Relaxed).is_multiple_of(32)
    {
    limited().retain_recent();
    }
  if let Some((component, message, count)) = shown
    {
    emit_limited(component, &message, count);
    }
  for (_, item) in expired
    {
    emit_limited(item.component, &item.message, item.count);
    }
  for (_, item) in evicted
    {
    emit_limited(item.component, &item.message, item.count);
    }
  }

/// Emit one rate-limited warning on the component's target, with the count
/// of suppressed lines it stood for.
fn emit_limited(component: &str, message: &str, shown: u64)
  {
  let message = ovms_core::escape_log_message(message);
  match component
    {
    "v2" => tracing::warn!(target: "v2", "{message} count={shown}"),
    "http" => tracing::warn!(target: "http", "{message} count={shown}"),
    "mqtt" => tracing::warn!(target: "mqtt", "{message} count={shown}"),
    "config" => tracing::warn!(target: "config", "{message} count={shown}"),
    _ => tracing::warn!(target: "server", "{message} count={shown}"),
    }
  }

/// Render one log line in the configured text or JSON format (SPEC §13),
/// escaping the peer, subject and message fields.
pub(crate) fn format_record(time: &str, level: &str, component: &str, conn: &str, subject: &str, message: &str, format: LogFormat) -> String
  {
  let conn = ovms_core::escape_peer_text(conn);
  let subject = ovms_core::escape_peer_text(subject);
  let message = ovms_core::escape_log_message(message);
  match format
    {
    LogFormat::Text =>
      {
      // SEC0-9: the subject is a username, and a Drupal name may hold a
      // space or a double quote. Quoted, the line keeps its field
      // positions for line-oriented parsers (fail2ban, grep); a double
      // quote inside is written `\"`.
      let subject = if subject.contains(' ') || subject.contains('"')
        {
        format!("\"{}\"", subject.replace('"', "\\\""))
        }
        else
        {
        subject
        };
      format!("{time} {level} {component} {conn} {subject} {message}")
      }
    LogFormat::Json =>
      {
      let (peer, proto) = split_conn(&conn);
      serde_json::json!(
        {
        "time": time,
        "level": level,
        "component": component,
        "conn": conn,
        "peer": peer,
        "proto": proto,
        "subject": subject,
        "message": message,
        }
      )
        .to_string()
      }
    }
  }

/// The whole tracing pipeline: it filters events against the live settings,
/// folds the span fields into the line, and writes the rendered line.
struct OvmsLayer;

impl<S> Layer<S> for OvmsLayer
where
  S: Subscriber + for<'lookup> LookupSpan<'lookup>,
  {
  /// Every callsite is "sometimes": `enabled` decides per event from the
  /// live settings, so a reload applies without a callsite rebuild.
  fn register_callsite(&self, _metadata: &'static tracing::Metadata<'static>) -> tracing::subscriber::Interest
    {
    tracing::subscriber::Interest::sometimes()
    }

  /// Whether a callsite passes right now: known target, level within the
  /// resolved limit (span-level checks always pass).
  fn enabled(&self, metadata: &tracing::Metadata<'_>, ctx: Context<'_, S>) -> bool
    {
    allows(metadata, fields_from(&ctx))
    }

  /// Store the span's `conn`/`vehicle`/`user`/`authenticated` fields and
  /// attach the task's capture buffer, if any, for the events inside it.
  fn on_new_span(&self, attrs: &Attributes<'_>, id: &tracing::Id, ctx: Context<'_, S>)
    {
    let mut fields = SpanFields::default();
    attrs.record(&mut FieldVisit(&mut fields));
    if let Some(span) = ctx.span(id)
      {
      span.extensions_mut().insert(fields);
      if let Ok(Some(capture)) = LOCAL.try_with(|local| local.capture.clone())
        {
        span.extensions_mut().insert(LogCapture(capture));
        }
      }
    }

  /// Fold later span records into the field set kept for that span.
  fn on_record(&self, id: &tracing::Id, values: &Record<'_>, ctx: Context<'_, S>)
    {
    let Some(span) = ctx.span(id)
    else
      {
      return;
      };
    let mut extensions = span.extensions_mut();
    if let Some(fields) = extensions.get_mut::<SpanFields>()
      {
      values.record(&mut FieldVisit(fields));
      }
    }

  /// Format and write one event line from the span fields and the live
  /// settings, and feed the task's capture buffer when it is not taken
  /// directly at line level.
  fn on_event(&self, event: &tracing::Event<'_>, ctx: Context<'_, S>)
    {
    let fields = fields_from(&ctx);
    if !allows(event.metadata(), fields.clone())
      {
      return;
      }
    let mut message = String::new();
    event.record(&mut MsgVisit(&mut message));
    if message.is_empty()
      {
      message = event.metadata().name().to_string();
      }
    let settings = current_settings();
    let component = event.metadata().target();
    let conn = fields.conn.clone().unwrap_or_else(|| "-".to_string());
    let subject = subject_of(&fields);
    let line = format_record(&format_time(SystemTime::now()), event.metadata().level().as_str(), component, &conn, &subject, &message, settings.format);
    write_line(&line);
    if LOCAL.try_with(|local| local.capture.clone()).ok().flatten().is_none()
      {
      let Some(current) = ctx.lookup_current()
      else
        {
        return;
        };
      for span in current.scope().from_root()
        {
        if let Some(capture) = span.extensions().get::<LogCapture>()
          {
          capture.0.lock().expect("log capture").push(line);
          break;
          }
        }
      }
    }
  }

/// The buffer a span collects the lines emitted inside it into (the
/// HTTP request log).
struct LogCapture(Arc<Mutex<Vec<String>>>);

/// The filter behind `enabled` (and the resolve of `warn_limited`):
/// unknown targets are off; events need their level within the resolved
/// limit for their component, vehicle and user.
fn allows(metadata: &tracing::Metadata<'_>, fields: SpanFields) -> bool
  {
  if !COMPONENTS.contains(&metadata.target())
    {
    return false;
    }
  if metadata.is_span()
    {
    return true;
    }
  let settings = current_settings();
  let max = settings.resolve(metadata.target(), fields.vehicle.as_deref(), fields.user.as_deref());
  *metadata.level() <= max
  }

/// Merge the `conn`/`vehicle`/`user`/`authenticated` fields up the current
/// span stack; the nearest span that sets a field wins.
fn fields_from<S>(ctx: &Context<'_, S>) -> SpanFields
where
  S: Subscriber + for<'lookup> LookupSpan<'lookup>,
  {
  let mut merged = SpanFields::default();
  let Some(current) = ctx.lookup_current()
  else
    {
    return merged;
    };
  let spans: Vec<_> = current.scope().from_root().collect();
  for span in spans.into_iter().rev()
    {
    if let Some(fields) = span.extensions().get::<SpanFields>()
      {
      merged.fill_from(fields);
      }
    }
  merged
  }

impl SpanFields
  {
  /// Fill any field this set still lacks from `other` (a nearer span).
  fn fill_from(&mut self, other: &SpanFields)
    {
    if self.conn.is_none()
      {
      self.conn.clone_from(&other.conn);
      }
    if self.vehicle.is_none()
      {
      self.vehicle.clone_from(&other.vehicle);
      }
    if self.user.is_none()
      {
      self.user.clone_from(&other.user);
      }
    if self.authenticated.is_none()
      {
      self.authenticated = other.authenticated;
      }
    }
  }

/// Collects a span's context fields as they are recorded.
struct FieldVisit<'a>(&'a mut SpanFields);

impl Visit for FieldVisit<'_>
  {
  /// Capture the `conn`, `vehicle` and `user` span fields.
  fn record_str(&mut self, field: &Field, value: &str)
    {
    match field.name()
      {
      "conn" => self.0.conn = Some(value.to_string()),
      "vehicle" => self.0.vehicle = Some(value.to_string()),
      "user" => self.0.user = Some(value.to_string()),
      "message" =>
        {
        }
      _ =>
        {
        }
      }
    }

  /// Capture the `authenticated` flag, which marks unauthenticated subjects.
  fn record_bool(&mut self, field: &Field, value: bool)
    {
    if field.name() == "authenticated"
      {
      self.0.authenticated = Some(value);
      }
    }

  /// Same as `record_str` for the context fields when they were recorded as
  /// Debug values.
  fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug)
    {
    if matches!(field.name(), "conn" | "vehicle" | "user") && self.0.conn.is_none()
      {
      let text = format!("{value:?}");
      let text = text.trim_matches('"').to_string();
      match field.name()
        {
        "conn" => self.0.conn = Some(text),
        "vehicle" => self.0.vehicle = Some(text),
        "user" => self.0.user = Some(text),
        _ =>
          {
          }
        }
      }
    }
  }

/// Collects the event's `message` field.
struct MsgVisit<'a>(&'a mut String);

impl Visit for MsgVisit<'_>
  {
  /// Take only the `message` field.
  fn record_str(&mut self, field: &Field, value: &str)
    {
    self.record(field, value);
    }

  /// Same as `record_str` for Debug values.
  fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug)
    {
    self.record(field, &format!("{value:?}"));
    }
  }

impl MsgVisit<'_>
  {
  /// Keep the `message` field, redacted; other fields are span context.
  fn record(&mut self, field: &Field, value: &str)
    {
    if field.name() != "message"
      {
      return;
      }
    let value = ovms_core::redact_value(field.name(), value);
    *self.0 = value.into_owned();
    }
  }

/// The subject column of the line: the vehicle id, `u:<user>`, or both,
/// with `?` after an unauthenticated subject; `-` when neither is known.
fn subject_of(fields: &SpanFields) -> String
  {
  let mark = if fields.authenticated == Some(false)
    {
    "?"
    }
  else
    {
    ""
    };
  match (&fields.vehicle, &fields.user)
    {
    (None, None) => "-".to_string(),
    (Some(vehicle), None) => format!("{vehicle}{mark}"),
    (None, Some(user)) => format!("u:{user}{mark}"),
    (Some(vehicle), Some(user)) => format!("{vehicle}/u:{user}{mark}"),
    }
  }

static PROCESS: OnceLock<Arc<ArcSwap<LogSettings>>> = OnceLock::new();

/// Install the process-wide settings handle, used outside any `scope`
/// (early startup, and tasks that run without a connection).
pub fn publish_settings(settings: Arc<ArcSwap<LogSettings>>)
  {
  let _ = PROCESS.set(settings);
  }

/// The active settings: the task's `scope` first, then the process handle,
/// then the default config.
fn current_settings() -> LogSettings
  {
  if let Ok(settings) = LOCAL.try_with(|local| local.settings.load_full())
    {
    return settings.as_ref().clone();
    }
  if let Some(settings) = PROCESS.get()
    {
    return settings.load_full().as_ref().clone();
    }
  LogSettings::from_config(&Config::default())
  }

/// Write one finished line to stdout (flushed) and to the task's capture
/// buffer, if any.
fn write_line(line: &str)
  {
  let mut out = std::io::stdout().lock();
  let _ = writeln!(out, "{line}");
  let _ = out.flush();
  let _ = LOCAL.try_with(|local|
    {
    if let Some(capture) = &local.capture
      {
      capture.lock().expect("log capture").push(line.to_string());
      }
    });
  }

/// Split a `#N@peer/proto` conn into the JSON `peer` and `proto` fields;
/// `-` or a foreign shape yields neither.
fn split_conn(conn: &str) -> (Option<String>, Option<String>)
  {
  if conn == "-"
    {
    return (None, None);
    }
  let Some((head, proto)) = conn.rsplit_once('/')
  else
    {
    return (None, None);
    };
  let Some((_, peer)) = head.split_once('@')
  else
    {
    return (None, None);
    };
  (Some(peer.to_string()), Some(proto.to_string()))
  }

/// Drop the trailing `?` that marks an unauthenticated subject, so an
/// override matches the plain name.
fn strip_claim(value: &str) -> &str
  {
  value.strip_suffix('?').unwrap_or(value)
  }

/// Turn the per-component config levels into a target-name map for
/// `resolve`; unset components fall through to the global level.
fn component_map(levels: &ComponentLevels) -> HashMap<String, tracing::Level>
  {
  let mut map = HashMap::new();
  let pairs =
    [
    ("server", levels.server),
    ("config", levels.config),
    ("core", levels.core),
    ("store", levels.store),
    ("history", levels.history),
    ("auth", levels.auth),
    ("v2", levels.v2),
    ("mqtt", levels.mqtt),
    ("http", levels.http),
    ("ws", levels.ws),
    ("push", levels.push),
    ("mail", levels.mail),
    ("democar", levels.democar),
    ("discuss", levels.server),
    ];
  for (name, level) in pairs
    {
    if let Some(level) = level
      {
      map.insert(name.to_string(), to_tracing(level));
      }
    }
  map
  }

/// Map a config log level onto its tracing level.
fn to_tracing(level: LogLevel) -> tracing::Level
  {
  match level
    {
    LogLevel::Error => tracing::Level::ERROR,
    LogLevel::Warn => tracing::Level::WARN,
    LogLevel::Info => tracing::Level::INFO,
    LogLevel::Debug => tracing::Level::DEBUG,
    LogLevel::Trace => tracing::Level::TRACE,
    }
  }

/// The time field of every log line (SPEC §13): UTC, RFC 3339 with
/// milliseconds, no external time crate.
pub fn format_time(time: SystemTime) -> String
  {
  let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
  let secs = duration.as_secs();
  let millis = duration.subsec_millis();
  let days = i64::try_from(secs / 86_400).unwrap_or(0);
  let tod = secs % 86_400;
  let (year, month, day) = civil_from_days(days);
  let hour = tod / 3600;
  let minute = (tod % 3600) / 60;
  let second = tod % 60;
  format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
  }

/// Days since the epoch to `(year, month, day)` in the proleptic Gregorian
/// calendar (Howard Hinnant's civil-from-days algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32)
  {
  let z = days + 719_468;
  let era = if z >= 0
    {
    z
    }
  else
    {
    z - 146_096
    }
    / 146_097;
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
  let mut year = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = doy - (153 * mp + 2) / 5 + 1;
  let month = if mp < 10
    {
    mp + 3
    }
  else
    {
    mp - 9
    };
  if month <= 2
    {
    year += 1;
    }
  (year, month as u32, day as u32)
  }

type Keyed = RateLimiter<String, governor::state::keyed::DefaultKeyedStateStore<String>, governor::clock::DefaultClock>;

/// The keyed rate limiter behind `warn_limited`: one line per key per
/// minute (SPEC §13).
fn limited() -> &'static Keyed
  {
  static LIMIT: OnceLock<Keyed> = OnceLock::new();
  LIMIT.get_or_init(||
    {
    let burst = std::num::NonZeroU32::new(1).expect("1");
    RateLimiter::keyed(Quota::per_minute(burst))
    })
  }

/// The per-key warning counts rate limiting holds back, with each key's
/// pending `Pending` entry.
fn limited_counts() -> &'static Mutex<ExpiryLru<String, Pending>>
  {
  static COUNTS: OnceLock<Mutex<ExpiryLru<String, Pending>>> = OnceLock::new();
  COUNTS.get_or_init(|| Mutex::new(ExpiryLru::new()))
  }

#[cfg(test)]
mod tests
  {
  use std::sync::
    {
    Arc,
    Mutex,
    };
  use std::time::
    {
    Duration,
    UNIX_EPOCH,
    };

  use arc_swap::ArcSwap;

  use super::
    {
    format_record,
    format_time,
    install,
    scope,
    warn_limited,
    LogLocal,
    LogSettings,
    };
  use crate::config::
    {
    Config,
    LogFormat,
    LogLevel,
    };

  #[test]
  fn line_text_and_json()
    {
    assert_eq!(format_time(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    assert_eq!(format_time(UNIX_EPOCH + Duration::from_millis(1007)), "1970-01-01T00:00:01.007Z");
    let text = format_record("1970-01-01T00:00:00.000Z", "INFO", "server", "-", "-", "hello", LogFormat::Text);
    assert_eq!(text, "1970-01-01T00:00:00.000Z INFO server - - hello");
    let conn = "#412@203.0.113.9:51122/mp-c";
    let json = format_record("1970-01-01T00:00:00.000Z", "INFO", "v2", conn, "DEMO?", "hello", LogFormat::Json);
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["time"], "1970-01-01T00:00:00.000Z");
    assert_eq!(value["level"], "INFO");
    assert_eq!(value["component"], "v2");
    assert_eq!(value["conn"], conn);
    assert_eq!(value["peer"], "203.0.113.9:51122");
    assert_eq!(value["proto"], "mp-c");
    assert_eq!(value["subject"], "DEMO?");
    assert_eq!(value["message"], "hello");
    let cut = format_record("1970-01-01T00:00:00.000Z", "INFO", "v2", "bad\nid", "veh\nicle", "ok", LogFormat::Text);
    assert!(cut.contains("bad\\x0Aid"), "{cut}");
    assert!(cut.contains("veh\\x0Aicle"), "{cut}");
    assert!(!cut.contains('\n'), "{cut}");
    let absent = format_record("1970-01-01T00:00:00.000Z", "INFO", "server", "-", "-", "x", LogFormat::Json);
    let value: serde_json::Value = serde_json::from_str(&absent).unwrap();
    assert!(value["peer"].is_null());
    assert!(value["proto"].is_null());
    }

  /// SEC0-9: the text format quotes a subject that holds a space or a
  /// double quote (a quote inside is written `\"`), so the line keeps its
  /// field positions for line-oriented parsers. A plain subject is
  /// unchanged, and the JSON format is untouched.
  #[test]
  fn text_log_quotes_subject_with_space()
    {
    let line = format_record("1970-01-01T00:00:00.000Z", "WARN", "mqtt", "#1@203.0.113.9:1/mqtt", "u:john smith?", "authentication failed", LogFormat::Text);
    assert_eq!(line, "1970-01-01T00:00:00.000Z WARN mqtt #1@203.0.113.9:1/mqtt \"u:john smith?\" authentication failed");
    let quoted = format_record("1970-01-01T00:00:00.000Z", "INFO", "v2", "-", "u:a\"b", "hello", LogFormat::Text);
    assert_eq!(quoted, "1970-01-01T00:00:00.000Z INFO v2 - \"u:a\\\"b\" hello");
    let plain = format_record("1970-01-01T00:00:00.000Z", "INFO", "v2", "-", "DEMO?", "hello", LogFormat::Text);
    assert_eq!(plain, "1970-01-01T00:00:00.000Z INFO v2 - DEMO? hello");
    let json = format_record("1970-01-01T00:00:00.000Z", "INFO", "v2", "-", "u:john smith", "hello", LogFormat::Json);
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["subject"], "u:john smith", "the JSON format is unchanged");
    }

  #[test]
  fn level_resolution_order()
    {
    let mut config = Config::default();
    config.log.level = LogLevel::Error;
    config.log.component.v2 = Some(LogLevel::Warn);
    config.log.user.insert("demo".to_string(), crate::config::SubjectLevel { level: LogLevel::Info });
    config.log.vehicle.insert("DEMO".to_string(), crate::config::SubjectLevel { level: LogLevel::Debug });
    let settings = LogSettings::from_config(&config);
    assert_eq!(settings.resolve("v2", Some("DEMO"), Some("demo")), tracing::Level::DEBUG);
    assert_eq!(settings.resolve("v2", Some("DEMO?"), Some("demo")), tracing::Level::DEBUG);
    assert_eq!(settings.resolve("v2", None, Some("demo")), tracing::Level::INFO);
    assert_eq!(settings.resolve("v2", None, None), tracing::Level::WARN);
    assert_eq!(settings.resolve("http", None, None), tracing::Level::ERROR);
    }

  #[tokio::test]
  async fn hot_swap_and_subject_mark()
    {
    install();
    let capture = Arc::new(Mutex::new(Vec::new()));
    let mut config = Config::default();
    config.log.level = LogLevel::Info;
    let settings = Arc::new(ArcSwap::from_pointee(LogSettings::from_config(&config)));
    let local = LogLocal
      {
      settings: settings.clone(),
      capture: Some(capture.clone()),
      };
    scope(local, async
      {
      let span = tracing::info_span!(target: "v2", "connection", conn = "#1@127.0.0.1:1/mp-c", vehicle = "DEMO", authenticated = false);
      let _entered = span.enter();
      tracing::debug!(target: "v2", "hidden");
      config_debug(&settings);
      tracing::debug!(target: "v2", "shown");
      }).await;
    let lines = capture.lock().unwrap().clone();
    assert!(lines.iter().all(|line| !line.contains("hidden")), "{lines:?}");
    let shown = lines.iter().find(|line| line.contains("shown")).expect("shown");
    assert!(shown.contains(" DEBUG v2 #1@127.0.0.1:1/mp-c DEMO? "), "{shown}");
    }

  /// Test helper: flip the live settings to debug level and rebuild the
  /// callsite interest cache, as a reload would.
  fn config_debug(settings: &ArcSwap<LogSettings>)
    {
    let mut config = Config::default();
    config.log.level = LogLevel::Debug;
    settings.store(Arc::new(LogSettings::from_config(&config)));
    tracing::callsite::rebuild_interest_cache();
    }

  #[test]
  fn rate_limit_keeps_one_line_and_a_count()
    {
    install();
    let capture = Arc::new(Mutex::new(Vec::new()));
    let settings = Arc::new(ArcSwap::from_pointee(LogSettings::from_config(&Config::default())));
    let local = LogLocal
      {
      settings,
      capture: Some(capture.clone()),
      };
    let key = format!("test-{}", std::process::id());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(scope(local, async
      {
      warn_limited("server", &key, "refused");
      warn_limited("server", &key, "refused");
      warn_limited("server", &key, "refused");
      }));
    let lines: Vec<_> = capture.lock().unwrap().iter().filter(|line| line.contains(&key) || line.contains("refused")).cloned().collect();
    let matched: Vec<_> = lines.iter().filter(|line| line.contains("refused")).collect();
    assert_eq!(matched.len(), 1, "{lines:?}");
    assert!(matched[0].contains("count=1"), "{matched:?}");
    }
  }
