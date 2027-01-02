// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `/sitemap.xml`, `/sitemap-{n}.xml` and `/robots.txt` (SPEC §26.14).
//! Served in every build; each negative test proves its normal path first.

use std::path::PathBuf;
use std::sync::
  {
  Arc,
  Mutex,
  RwLock,
  };

use ovms_auth::{Auth, AuthLimits};
use ovms_core::{Core, CoreLimits};
use ovms_http::
  {
  router,
  set_sitemap_source,
  App,
  SitemapUrl,
  };
use ovms_store::
  {
  CoreStore,
  Engine,
  HistoryStore,
  };
use tower::ServiceExt;

/// The snapshot behind a lock, so a test can change `public_url` and the
/// built features the way a reload or a feature set does.
struct Switch(RwLock<ovms_http::HttpSnapshot>);

impl ovms_http::HttpSettings for Switch
  {
  /// The fixed snapshot.
  fn load(&self) -> ovms_http::HttpSnapshot
    {
    self.0.read().expect("lock").clone()
    }
  }

impl Switch
  {
  }

struct Temp(PathBuf);

impl Drop for Temp
  {
  /// Removes the temp directory when the lab ends.
  fn drop(&mut self)
    {
    let _ = std::fs::remove_dir_all(&self.0);
    }
  }

/// The forum part a test installs, keyed by `public_url` so parallel labs
/// never see each other's URLs.
static TEST_URLS: Mutex<Vec<(String, Vec<SitemapUrl>)>> = Mutex::new(Vec::new());

/// Registers the sitemap provider the suite serves its URLs from.
fn install_test_source()
  {
  static ONCE: std::sync::Once = std::sync::Once::new();
  ONCE.call_once(||
    {
    set_sitemap_source(Box::new(|snap, _store|
      {
      let key = snap.public_url.clone();
      Box::pin(async move
        {
        TEST_URLS
          .lock()
          .expect("urls")
          .iter()
          .find(|(name, _)| *name == key)
          .map(|(_, urls)| urls.clone())
          .unwrap_or_default()
        })
      }));
    });
  }

/// Plants the forum URLs the test provider serves, keyed by origin.
fn set_test_urls(public_url: &str, urls: Vec<SitemapUrl>)
  {
  let mut all = TEST_URLS.lock().expect("urls");
  all.retain(|(name, _)| *name != public_url);
  all.push((public_url.to_string(), urls));
  }

/// The landing URLs the build itself adds to every sitemap: seven with
/// `site`, none without it.
fn landing_url_count() -> usize
  {
  if cfg!(feature = "site")
    {
    7
    }
  else
    {
    0
    }
  }

struct Lab
  {
  _temp: Temp,
  app: App,
  }

/// Every lab carries its own `public_url`, so the 5-minute cache never
/// hands one test's document to another.
async fn lab(public_url: &str, features: &[&str]) -> Lab
  {
  lab_at(public_url, "/", features).await
  }

/// A lab whose web UI lives under a sub-path `[http] ui_path` (SPEC §15).
async fn lab_at(public_url: &str, ui_path: &str, features: &[&str]) -> Lab
  {
  static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let dir = std::env::temp_dir().join(format!("ovms-site-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp");
  let url = format!("sqlite:{}", dir.join("core.db").display());
  let (store, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("sqlite");
  let history = HistoryStore::none();
  let core = Core::open(store.clone(), history.clone(), CoreLimits::default()).await.expect("core");
  let auth = Auth::open(store.clone(), core.clone(), &dir.join("data.key"), &dir.join("jwt.key"), &dir.join("initial-admin-password"), AuthLimits
    {
    hash: ovms_auth::HashLimits
      {
      permits: 4,
      waiters: 16,
      wait: std::time::Duration::from_secs(5),
      },
    login: ovms_auth::LoginLimits
      {
      failures_per_minute: 100,
      per_ip_per_minute: 100,
      ..Default::default()
      },
    ..Default::default()
    })
    .await
    .expect("auth");
  let mail = ovms_mail::Mailer::open(&ovms_mail::MailSettings
    {
    from: "OVMS <ovms@ovms.test>".to_string(),
    transport: ovms_mail::TransportKind::Sink,
    smtp_host: String::new(),
    smtp_port: 25,
    smtp_tls: ovms_mail::TlsKind::None,
    username: String::new(),
    password_file: String::new(),
    sink_dir: dir.join("mail-sink"),
    max_per_minute: 60,
    })
    .expect("mail");
  let reload = ovms_http::ReloadHook::new();
  reload.install(|| Ok(()));
  let services = ovms_http::HttpServices
    {
    kernel: core.clone(),
    auth,
    store: store.clone(),
    history,
    mail,
    push: ovms_push::handle(),
    push_gate: ovms_http::MinuteGate::new(),
    registration_gate: ovms_http::HourGate::new(),
    reset_gate: ovms_http::HourGate::new(),
    totp_gate: ovms_http::MinuteGate::new(),
    notify_gate: ovms_http::MinuteGate::new(),
    ceremony_gate: ovms_http::MinuteGate::new(),
    push_resend_gate: ovms_http::HourGate::new(),
    push_register_gate: ovms_http::MinuteGate::new(),
    reload,
    version: "5.0.20261220-test".to_string(),
    boot: "boot-test".to_string(),
    started_at: ovms_store::unix_ms(),
    mp: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    http: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    ws: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    mqtt_hand: ovms_http::MqttHand::new(),
    ws_board: ovms_http::WsBoard::new(),
    mqtt_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    mqtt_tls_port: Arc::new(std::sync::atomic::AtomicU16::new(0)),
    v1_sessions: ovms_http::V1Sessions::new(),
    };
  let switch = Arc::new(Switch(RwLock::new(snapshot(public_url, ui_path, features))));
  let app = router(switch.clone(), false, services);
  Lab
    {
    _temp: Temp(dir),
    app,
    }
  }

/// The settings snapshot with the public URL, UI path and features given.
fn snapshot(public_url: &str, ui_path: &str, features: &[&str]) -> ovms_http::HttpSnapshot
  {
  ovms_http::HttpSnapshot
    {
    body_bytes: 65_536,
    body_seconds: 30,
    redirect_to_https: false,
    public_url: public_url.to_string(),
    public_name: "OVMS Server".to_string(),
    cors_origins: Vec::new(),
    trusted: Vec::new(),
    features: features.iter().map(|name| name.to_string()).collect(),
    ui_path: ui_path.to_string(),
    ..ovms_http::HttpSnapshot::default()
    }
  }

/// A GET or HEAD through the full middleware stack: status, content type,
/// cache control and the body as text.
async fn request(lab: &Lab, method: &str, path: &str) -> (u16, String, String, String)
  {
  let request = http::Request::builder()
    .method(method)
    .uri(path)
    .body(axum::body::Body::empty())
    .expect("request");
  let response = lab.app.axum().oneshot(request).await.expect("response");
  let status = response.status().as_u16();
  let content_type = response.headers().get(http::header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).map(str::to_string).unwrap_or_default();
  let cache_control = response.headers().get(http::header::CACHE_CONTROL).and_then(|value| value.to_str().ok()).map(str::to_string).unwrap_or_default();
  let bytes = axum::body::to_bytes(response.into_body(), 4 * 1_048_576).await.expect("body");
  (status, content_type, cache_control, String::from_utf8_lossy(&bytes).into_owned())
  }

/// SPEC §26.14: in a `site` build the sitemap lists the six landing
/// pages and nothing else; the document is not an index, so no part file
/// exists. Without `site` there is no landing URL at all
/// (`sitemap_has_no_landing_urls_without_site`).
#[cfg(feature = "site")]
#[tokio::test]
async fn sitemap_lists_landing_pages_default_build()
  {
  let lab = lab("http://site-landing.test", &[]).await;
  let (status, content_type, cache_control, body) = request(&lab, "GET", "/sitemap.xml").await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(content_type, "application/xml", "{content_type}");
  assert_eq!(cache_control, "public, max-age=300", "{cache_control}");
  assert!(body.starts_with("<?xml"), "{body}");
  assert!(body.contains("<urlset"), "{body}");
  for path in ["/", "/aboutus", "/buy", "/certificates", "/developers", "/privacypolicy", "/users"]
    {
    assert!(body.contains(&format!("<loc>http://site-landing.test{path}</loc>")), "{path}: {body}");
    }
  assert!(!body.contains("/forum"), "a default build lists no forum URL: {body}");
  // The normal path first; then the refusals: not an index, out of range.
  for part in ["/sitemap-1.xml", "/sitemap-2.xml", "/sitemap-9.xml"]
    {
    let (status, _, _, body) = request(&lab, "GET", part).await;
    assert_eq!(status, 404, "{part}: {body}");
    }
  }

/// SPEC §26.14 (round x11): without `site` the sitemap lists no landing
/// URL. This build has no forum either, so the document is the valid
/// empty urlset the operation answers.
#[cfg(not(feature = "site"))]
#[tokio::test]
async fn sitemap_has_no_landing_urls_without_site()
  {
  let lab = lab("http://site-nolanding.test", &[]).await;
  let (status, content_type, _, body) = request(&lab, "GET", "/sitemap.xml").await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(content_type, "application/xml", "{content_type}");
  assert!(body.starts_with("<?xml"), "{body}");
  assert!(body.contains("<urlset"), "{body}");
  for path in ["/", "/aboutus", "/buy", "/certificates", "/developers", "/privacypolicy", "/users"]
    {
    assert!(!body.contains(&format!("<loc>http://site-nolanding.test{path}</loc>")), "{path}: {body}");
    }
  assert!(!body.contains("<url>"), "a build without site and forum lists nothing: {body}");
  }

/// Round x11: in a `site` build the landing paths get the landing head.
/// Here no discussion SSR route claims them, as in a build without
/// `forum`: the site-only landing server serves them.
#[cfg(feature = "site")]
#[tokio::test]
async fn aboutus_gets_the_landing_head_with_site()
  {
  let lab = lab("http://site-landing-head.test", &[]).await;
  let (status, content_type, _, body) = request(&lab, "GET", "/aboutus").await;
  assert_eq!(status, 200, "{body}");
  assert!(content_type.starts_with("text/html"), "{content_type}");
  assert!(body.contains("<title>About Us</title>"), "{body}");
  assert!(body.contains("name=\"description\""), "{body}");
  assert_eq!(body.matches("<title>").count(), 1, "the landing title replaces the index's own: {body}");
  // An article of the old site keeps its address and title.
  let (status, _, _, body) = request(&lab, "GET", "/32018").await;
  assert_eq!(status, 200, "{body}");
  assert!(body.contains("<title>Firmware v3.2.018 released</title>"), "{body}");
  }

/// Round x8 (SPEC §15, §26.14): with a sub-path `ui_path` the landing
/// pages are served under it, with their heads and the `<base href>` the
/// page's links resolve through, and the sitemap's landing entries carry
/// the same prefix. The absolute paths are outside the UI. The normal
/// path (the root UI) is `aboutus_gets_the_landing_head_with_site` and
/// `sitemap_lists_landing_pages_default_build`.
#[cfg(feature = "site")]
#[tokio::test]
async fn landing_pages_serve_under_subpath_ui_path()
  {
  let lab = lab_at("http://site-subpath.test", "/app/", &[]).await;
  for (path, title) in
    [
    ("/app/", "Open Source Electric Vehicle Telemetry"),
    ("/app/aboutus", "About Us"),
    ("/app/buy", "Buy OVMS"),
    ("/app/developers", "For Developers and Technicians"),
    ("/app/users", "Thanks for joining the revolution"),
    ]
    {
    let (status, content_type, _, body) = request(&lab, "GET", path).await;
    assert_eq!(status, 200, "{path}: {body}");
    assert!(content_type.starts_with("text/html"), "{path}: {content_type}");
    assert!(body.contains(&format!("<title>{title}</title>")), "{path}: {body}");
    assert!(body.contains("<base href=\"/app/\">"), "{path}: {body}");
    }
  // Outside `ui_path` the landing paths do not exist.
  let (status, _, _, body) = request(&lab, "GET", "/aboutus").await;
  assert_eq!(status, 404, "{body}");
  assert!(!body.contains("<title>About Us"), "{body}");
  // The sitemap's landing entries follow the same prefix.
  let (status, _, _, body) = request(&lab, "GET", "/sitemap.xml").await;
  assert_eq!(status, 200, "{body}");
  for path in ["/app/", "/app/aboutus", "/app/buy", "/app/certificates", "/app/developers", "/app/privacypolicy", "/app/users"]
    {
    assert!(body.contains(&format!("<loc>http://site-subpath.test{path}</loc>")), "{path}: {body}");
    }
  assert!(!body.contains("<loc>http://site-subpath.test/aboutus</loc>"), "no bare landing path: {body}");
  }

/// Round x11: without `site` the landing paths are unknown UI paths —
/// `/aboutus` serves the index page with its default head.
#[cfg(not(feature = "site"))]
#[tokio::test]
async fn aboutus_serves_the_default_head_without_site()
  {
  let lab = lab("http://site-nolanding.test", &[]).await;
  let (status, content_type, _, body) = request(&lab, "GET", "/aboutus").await;
  assert_eq!(status, 200, "the index page is still served: {body}");
  assert!(content_type.starts_with("text/html"), "{content_type}");
  assert!(!body.contains("<title>About Us"), "no landing title: {body}");
  assert!(!body.contains("id=\"ovms-ssr\""), "{body}");
  }

/// SPEC §26.14: in a forum build the sitemap lists `/forum`, the
/// categories and the threads, each thread with `lastmod` = `last_post_at`
/// as W3C datetime.
#[tokio::test]
async fn sitemap_lists_forum_with_lastmod()
  {
  install_test_source();
  set_test_urls("http://site-forum.test", vec![
    SitemapUrl { loc: "/forum".to_string(), lastmod: None },
    SitemapUrl { loc: "/forum/c/charging".to_string(), lastmod: None },
    SitemapUrl { loc: "/forum/t/7/battery-questions".to_string(), lastmod: Some("2026-12-20T08:45:00Z".to_string()) },
    ]);
  let lab = lab("http://site-forum.test", &["forum"]).await;
  let (status, _, _, body) = request(&lab, "GET", "/sitemap.xml").await;
  assert_eq!(status, 200, "{body}");
  assert!(body.contains("<loc>http://site-forum.test/forum</loc>"), "{body}");
  assert!(body.contains("<loc>http://site-forum.test/forum/c/charging</loc>"), "{body}");
  assert!(body.contains("<loc>http://site-forum.test/forum/t/7/battery-questions</loc>"), "{body}");
  assert!(body.contains("<lastmod>2026-12-20T08:45:00Z</lastmod>"), "{body}");
  // Threads are in `id` order; the provider's order is kept.
  let forum = body.find("<loc>http://site-forum.test/forum</loc>").expect("forum");
  let thread = body.find("<loc>http://site-forum.test/forum/t/7/").expect("thread");
  assert!(forum < thread, "the index comes before the threads: {body}");
  }

/// SPEC §26.14: with more than 50,000 URLs `/sitemap.xml` is a sitemap
/// index; below it a part answers `404`. (The index itself, at a lowered
/// limit, is `sitemap_index_above_limit` in `src/site.rs`.)
#[tokio::test]
async fn sitemap_part_above_limit()
  {
  install_test_source();
  // 50,001 URLs in all: the provider's threads plus the landing pages —
  // six of them with `site`, none without it. The index has two parts,
  // the second holding one URL.
  let mut urls = Vec::new();
  for n in 0..50_001 - landing_url_count()
    {
    urls.push(SitemapUrl { loc: format!("/forum/t/{n}/topic"), lastmod: None });
    }
  set_test_urls("http://site-index.test", urls);
  let lab = lab("http://site-index.test", &["forum"]).await;
  let (status, _, _, body) = request(&lab, "GET", "/sitemap.xml").await;
  assert_eq!(status, 200, "{body}");
  assert!(body.contains("<sitemapindex"), "{body}");
  assert!(body.contains("<loc>http://site-index.test/sitemap-1.xml</loc>"), "{body}");
  assert!(body.contains("<loc>http://site-index.test/sitemap-2.xml</loc>"), "{body}");
  let (status, _, _, body) = request(&lab, "GET", "/sitemap-1.xml").await;
  assert_eq!(status, 200, "{body}");
  assert!(body.contains("<urlset"), "{body}");
  assert_eq!(body.matches("<url>").count(), 50_000, "the first part is full");
  let (status, _, _, body) = request(&lab, "GET", "/sitemap-2.xml").await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(body.matches("<url>").count(), 1, "the second part holds the rest");
  let (status, _, _, body) = request(&lab, "GET", "/sitemap-3.xml").await;
  assert_eq!(status, 404, "no part past the last: {body}");
  }

/// SPEC §31 N8: the URL list is built once per cache period, and an
/// out-of-range part answers from it, so no request but the first scans
/// the store. The provider's runs are the scan; the test counts them.
#[tokio::test]
async fn sitemap_out_of_range_no_scan()
  {
  install_test_source();
  // 50,001 URLs in all: the provider's threads plus the landing pages —
  // six of them with `site`, none without it. The sitemap is an index
  // with two parts, the second holding one URL.
  let mut urls = Vec::new();
  for n in 0..50_001 - landing_url_count()
    {
    urls.push(SitemapUrl { loc: format!("/forum/t/{n}/topic"), lastmod: None });
    }
  set_test_urls("http://site-noscan.test", urls);
  let lab = lab("http://site-noscan.test", &["forum"]).await;
  // The normal path first: part 1 exists and answers 200, and building it
  // ran the provider exactly once.
  let (status, _, _, body) = request(&lab, "GET", "/sitemap-1.xml").await;
  assert_eq!(status, 200, "{body}");
  assert!(body.contains("<urlset"), "{body}");
  assert_eq!(ovms_http::site::provider_calls("http://site-noscan.test"), 1, "the first part built the URL list once");
  // A second valid part reads the same list.
  let (status, _, _, body) = request(&lab, "GET", "/sitemap-2.xml").await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(ovms_http::site::provider_calls("http://site-noscan.test"), 1, "the second part read the cached list");
  // Out-of-range parts answer 404 from the cached list, however often and
  // however far out of range, with no further scan.
  for n in ["3", "4", "99999", "18446744073709551615"]
    {
    let (status, _, _, _) = request(&lab, "GET", &format!("/sitemap-{n}.xml")).await;
    assert_eq!(status, 404, "/sitemap-{n}.xml");
    }
  assert_eq!(ovms_http::site::provider_calls("http://site-noscan.test"), 1, "the 404s came from the cached index");
  // The index itself is served from the same list.
  let (status, _, _, body) = request(&lab, "GET", "/sitemap.xml").await;
  assert_eq!(status, 200, "{body}");
  assert!(body.contains("<sitemapindex"), "{body}");
  assert_eq!(ovms_http::site::provider_calls("http://site-noscan.test"), 1, "the index read the cached list");
  }

/// SPEC §26.14: `robots.txt` in a default build and in a forum build.
#[tokio::test]
async fn robots_txt_default_and_forum()
  {
  let default_lab = lab("http://site-robots.test", &[]).await;
  let (status, content_type, cache_control, body) = request(&default_lab, "GET", "/robots.txt").await;
  assert_eq!(status, 200, "{body}");
  assert_eq!(content_type, "text/plain", "{content_type}");
  assert_eq!(cache_control, "public, max-age=300", "{cache_control}");
  assert!(body.starts_with("User-agent: *\n"), "{body}");
  for path in ["/api/", "/support", "/discuss/"]
    {
    assert!(body.contains(&format!("Disallow: {path}\n")), "{path}: {body}");
    }
  assert!(!body.contains("/forum/"), "a default build disallows no forum path: {body}");
  assert_eq!(body.lines().last().unwrap_or(""), "Sitemap: http://site-robots.test/sitemap.xml", "{body}");
  // The forum build adds its six paths.
  let forum_lab = lab("http://site-robots-forum.test", &["forum"]).await;
  let (status, _, _, body) = request(&forum_lab, "GET", "/robots.txt").await;
  assert_eq!(status, 200, "{body}");
  for path in ["/forum/search", "/forum/new", "/forum/settings", "/forum/following", "/forum/mod", "/forum/admin"]
    {
    assert!(body.contains(&format!("Disallow: {path}\n")), "{path}: {body}");
    }
  assert_eq!(body.lines().last().unwrap_or(""), "Sitemap: http://site-robots-forum.test/sitemap.xml", "{body}");
  }

/// SPEC §26.14: without `[http] public_url` the `Sitemap:` line is omitted
/// and the file is still served.
#[tokio::test]
async fn robots_without_public_url_omits_sitemap()
  {
  let lab = lab("", &[]).await;
  let (status, _, _, body) = request(&lab, "GET", "/robots.txt").await;
  assert_eq!(status, 200, "the normal path first: {body}");
  assert!(body.contains("Disallow: /api/\n"), "{body}");
  assert!(!body.contains("Sitemap:"), "{body}");
  }

/// SPEC §26.14: without `[http] public_url` the sitemap answers `404`.
#[tokio::test]
async fn sitemap_without_public_url_404()
  {
  let lab = lab("", &[]).await;
  let (status, _, _, body) = request(&lab, "GET", "/sitemap.xml").await;
  assert_eq!(status, 404, "{body}");
  }

/// SPEC §26.14: the routes answer `GET` and `HEAD` only.
#[tokio::test]
async fn site_routes_answer_get_and_head_only()
  {
  let lab = lab("http://site-methods.test", &[]).await;
  // The normal path first: GET answers, and HEAD answers with the GET
  // status and headers and an empty body.
  for path in ["/sitemap.xml", "/robots.txt"]
    {
    let (status, content_type, _, _) = request(&lab, "HEAD", path).await;
    assert_eq!(status, 200, "{path}");
    assert!(!content_type.is_empty(), "{path}: HEAD carries the GET headers");
    }
  // A POST is not one of the two methods.
  let request = http::Request::builder().method("POST").uri("/robots.txt").body(axum::body::Body::empty()).expect("request");
  let response = lab.app.axum().oneshot(request).await.expect("response");
  assert_eq!(response.status(), 405, "POST on a GET and HEAD route");
  }
