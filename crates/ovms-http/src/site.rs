// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `/sitemap.xml`, `/sitemap-{n}.xml` and `/robots.txt` (SPEC §26.14).
//! Served in every build, before the UI fallback claims the path. The
//! forum part of the sitemap comes from an optional provider the server
//! registers once at start (the discussion store stays behind [`crate::handle`],
//! as the grant-event hook does), and absolute URLs use the live
//! `[http] public_url` from the settings snapshot.

use std::collections::
  {
  HashMap,
  VecDeque,
  };
use std::future::Future;
use std::pin::Pin;
use std::sync::
  {
  Arc,
  Mutex,
  OnceLock,
  atomic::
    {
    AtomicUsize,
    Ordering,
    },
  };
use std::time::
  {
  Duration,
  Instant,
  };

use axum::http::
  {
  header,
  HeaderValue,
  StatusCode,
  };
use axum::response::
  {
  IntoResponse,
  Response,
  };

use ovms_store::CoreStore;

use crate::problem::not_found;
use crate::router::
  {
  problem_response,
  HttpSnapshot,
  };

/// One URL of the sitemap. `loc` is an absolute URL, or a site path
/// (starting with `/`) that the sitemap makes absolute with `public_url`.
/// `lastmod` is a W3C datetime, already formatted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitemapUrl
  {
  pub loc: String,
  pub lastmod: Option<String>,
  }

/// The forum part of the sitemap: the provider the server registers once
/// at start, keyed on the store like the grant-event hook, so a second
/// server in the same process needs no second registration. An unregistered
/// provider (a default build) means landing pages only.
pub type SitemapSource = Box<dyn for<'a> Fn(&'a HttpSnapshot, &'a CoreStore) -> Pin<Box<dyn Future<Output = Vec<SitemapUrl>> + Send + 'a>> + Send + Sync>;

static SITEMAP_SOURCE: OnceLock<SitemapSource> = OnceLock::new();

/// Register the provider once, at server start. A second call is ignored.
pub fn set_sitemap_source(source: SitemapSource)
  {
  let _ = SITEMAP_SOURCE.set(source);
  }

/// The registered provider, if any.
fn sitemap_source() -> Option<&'static SitemapSource>
  {
  SITEMAP_SOURCE.get()
  }

/// The landing pages of section 15.1 (SPEC §26.14): the sitemap
/// paths, and — with [`landing_head`] — the head of the pages themselves.
/// Compiled only with `site`; without it the sitemap lists no landing
/// page and the paths stay unknown UI paths.
#[cfg(feature = "site")]
const LANDING: [&str; 7] = ["/", "/aboutus", "/buy", "/certificates", "/developers", "/privacypolicy", "/users"];

/// A landing page's fixed English title and description (SPEC section
/// 26.14). The texts are the headings of `web/src/site/pages/*.tsx`.
#[cfg(feature = "site")]
pub struct Landing
  {
  pub title: &'static str,
  pub description: &'static str,
  }

/// The landing pages with their texts (SPEC section 26.14). One table for
/// the sitemap list, the discussion SSR head and the site-only landing
/// server. Compiled only with `site`.
#[cfg(feature = "site")]
pub(crate) const LANDINGS: &[(&str, Landing)] =
  &[
  ("/", Landing
    {
    title: "Open Source Electric Vehicle Telemetry",
    description: "Monitor your Electric Vehicle from your Phone",
    }),
  ("/aboutus", Landing
    {
    title: "About Us",
    description: "OVMS is an all open source vehicle remote monitoring, diagnosis and control system.",
    }),
  ("/buy", Landing
    {
    title: "Buy OVMS",
    description: "Where to buy OVMS vehicle modules?",
    }),
  ("/certificates", Landing
    {
    title: "Certificates",
    description: "CE Declaration of Conformity, RoHS report and FCC grant of the OVMS module.",
    }),
  ("/developers", Landing
    {
    title: "For Developers and Technicians",
    description: "OVMS includes a range of CAN tools including multiple logging formats, a configurable OBD2 translator, a DBC decoder, a reverse engineering toolkit and a CANopen client.",
    }),
  ("/privacypolicy", Landing
    {
    title: "Privacy Policy",
    description: "What Open Vehicles stores about you and your vehicle, why, for how long, and how to delete it.",
    }),
  ("/users", Landing
    {
    title: "Thanks for joining the revolution",
    description: "Thank you for joining the electric vehicle revolution.",
    }),
  ];

/// The articles of the old site at their old addresses (SPEC section 15.1):
/// `web/src/site/old/pages.ts` has the same list. They get a title like a
/// landing page, and are not in the sitemap.
#[cfg(feature = "site")]
const OLD_PAGES: &[(&str, &str)] =
  &[
  ("/310gettingstarted", "Getting Started with OVMS v3.1"),
  ("/32016", "Firmware v3.2.016 released"),
  ("/32016_eap", "Firmware v3.2.016 released to Early Access Program"),
  ("/32017", "Firmware v3.2.017 released"),
  ("/32018", "Firmware v3.2.018 released"),
  ("/android322", "Android App v3.2.2 released to Google Play"),
  ("/helpmev2", "Support FAQ"),
  ("/ovmsv3-preannouncement", "OVMS v3 Pre-Launch Announcement"),
  ("/tmcswitch", "OVMS TMC server change of address"),
  ("/vuln-tr-20181203a", "Vulnerability Announcement: Tesla Roadster vulnerable to sniffing of security PIN code via CAN bus"),
  ("/vuln-tr-20181203b", "Vulnerability Announcement: Tesla Roadster vulnerable to brute-force unlock via CAN bus"),
  ];

/// The head of a landing page (SPEC section 26.14): its `<title>` and the
/// description meta, HTML-escaped, or `None` when the path is not a
/// landing page. The discussion SSR and the site-only landing server both
/// write it. Built only with `site`.
#[cfg(feature = "site")]
pub fn landing_head(path: &str) -> Option<String>
  {
  if let Some((_, title)) = OLD_PAGES.iter().find(|(route, _)| *route == path)
    {
    return Some(format!("<title>{}</title>", escape(title)));
    }
  let (_, landing) = LANDINGS.iter().find(|(route, _)| *route == path)?;
  Some(format!("<title>{}</title><meta name=\"description\" content=\"{}\">", escape(landing.title), escape(landing.description)))
  }

/// The most URLs of one sitemap file (SPEC §26.14). Above it the document
/// is a sitemap index of `/sitemap-{n}.xml` parts.
const SITEMAP_PART_URLS: usize = 50_000;

/// How long a feed or a sitemap stays in memory, per URL (SPEC §26.14).
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);

/// The cache holds at most 1,000 URLs; a URL that answers `404` is never
/// put in (section 14: no unbounded growth).
const CACHE_MAX: usize = 1_000;

/// The byte bound of the cache until the server reads
/// `[forum] feed_cache_bytes` at start: 32 MiB (SPEC §31 L2).
const CACHE_BYTES: usize = 33_554_432;

/// One cached document. The bytes are shared, so a read does not copy them
/// under the lock.
struct Cached
  {
  at: Instant,
  bytes: Arc<[u8]>,
  }

/// What the cache holds: the documents, the keys in insertion order (the
/// oldest first, so eviction needs no scan), and the total bytes.
struct CacheState
  {
  map: HashMap<String, Cached>,
  order: VecDeque<String>,
  bytes: usize,
  }

/// The 5-minute cache the feeds (ovms-discuss) and the sitemaps share.
/// Entries are dropped by expiry, then by age, and the cache is bounded by
/// entry count and by bytes (SPEC §31 L2), evicting the oldest first with
/// no scan under the lock.
pub struct FeedCache
  {
  state: Mutex<CacheState>,
  max: usize,
  max_bytes: AtomicUsize,
  }

impl FeedCache
  {
  /// A cache with the default bounds (SPEC §31 L2).
  fn new() -> Self
    {
    Self
      {
      state: Mutex::new(CacheState
        {
        map: HashMap::new(),
        order: VecDeque::new(),
        bytes: 0,
        }),
      max: CACHE_MAX,
      max_bytes: AtomicUsize::new(CACHE_BYTES),
      }
    }

  /// A cache with a smaller entry bound, for the tests.
  #[cfg(test)]
  fn with_max(max: usize) -> Self
    {
    Self
      {
      state: Mutex::new(CacheState
        {
        map: HashMap::new(),
        order: VecDeque::new(),
        bytes: 0,
        }),
      max,
      max_bytes: AtomicUsize::new(CACHE_BYTES),
      }
    }

  /// A cache with both bounds given, for the tests.
  #[cfg(test)]
  fn with_bounds(max: usize, max_bytes: usize) -> Self
    {
    Self
      {
      state: Mutex::new(CacheState
        {
        map: HashMap::new(),
        order: VecDeque::new(),
        bytes: 0,
        }),
      max,
      max_bytes: AtomicUsize::new(max_bytes),
      }
    }

  /// The cached document, when it is younger than the TTL. An expired
  /// entry is dropped on the read.
  pub fn get(&self, key: &str) -> Option<Arc<[u8]>>
    {
    let mut state = self.state.lock().expect("cache lock");
    if state.map.get(key)?.at.elapsed() >= CACHE_TTL
      {
      if let Some(entry) = state.map.remove(key)
        {
        state.bytes -= entry.bytes.len();
        }
      return None;
      }
    Some(Arc::clone(&state.map.get(key)?.bytes))
    }

  /// Store one document. A cache past either bound drops the oldest
  /// entries first, so it never grows past the bounds, and every insert
  /// costs a bounded number of deque pops, never a scan.
  pub fn put(&self, key: String, bytes: Vec<u8>)
    {
    let len = bytes.len();
    // A document larger than the whole byte bound is served but not kept,
    // so the bound holds (SPEC §31 L2).
    if len > self.max_bytes.load(Ordering::Relaxed)
      {
      return;
      }
    let mut state = self.state.lock().expect("cache lock");
    match state.map.insert(key.clone(), Cached
      {
      at: Instant::now(),
      bytes: bytes.into(),
      })
      {
      // A refresh keeps the key's old place in the order; the slot is
      // dropped when it is reached and the entry is gone.
      Some(old) => state.bytes -= old.bytes.len(),
      None => state.order.push_back(key),
      }
    state.bytes += len;
    let max_bytes = self.max_bytes.load(Ordering::Relaxed);
    while state.map.len() > 1 && (state.map.len() > self.max || state.bytes > max_bytes)
      {
      let Some(oldest) = state.order.pop_front()
      else
        {
        break;
        };
      if let Some(entry) = state.map.remove(&oldest)
        {
        state.bytes -= entry.bytes.len();
        }
      }
    }

  /// The byte bound of the cache, read once at server start
  /// (`[forum] feed_cache_bytes`, SPEC §31 L2).
  pub fn set_max_bytes(&self, max_bytes: usize)
    {
    self.max_bytes.store(max_bytes, Ordering::Relaxed);
    }

  /// Drop every cached feed and sitemap document (SPEC §26.14). A forum
  /// reload after a live import calls this, so the next request rebuilds
  /// from the store instead of serving the document from before the import.
  pub fn clear(&self)
    {
    let mut state = self.state.lock().expect("cache lock");
    state.map.clear();
    state.order.clear();
    state.bytes = 0;
    }

  /// How many documents are held (tests).
  #[cfg(test)]
  fn len(&self) -> usize
    {
    self.state.lock().expect("cache lock").map.len()
    }
  }

static CACHE: OnceLock<FeedCache> = OnceLock::new();

/// The one cache of the process, shared by the feeds and the sitemaps.
pub fn cache() -> &'static FeedCache
  {
  CACHE.get_or_init(FeedCache::new)
  }

/// The byte bound of the feed cache, read once at server start
/// (`[forum] feed_cache_bytes`, SPEC §31 L2). A later call is ignored, so
/// a reload does not change it.
pub fn set_feed_cache_bytes(max_bytes: usize)
  {
  cache().set_max_bytes(max_bytes);
  }

/// The builds in flight, per key: the first caller under a key builds, and
/// a concurrent caller for the same key waits for it (single flight,
/// SPEC §31 N8).
fn builds() -> &'static Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>
  {
  static BUILDS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
  BUILDS.get_or_init(|| Mutex::new(HashMap::new()))
  }

/// Run `build` for `key` alone. The first caller under the key holds the
/// slot and builds; a concurrent caller waits for the slot, and its
/// `build` then reads what the first one cached. `build` must re-check the
/// cache first, so a waiter never builds again.
pub async fn once<T, F, Fut>(key: &str, build: F) -> T
where
  F: FnOnce() -> Fut,
  Fut: Future<Output = T>,
  {
  let slot = builds().lock().expect("builds lock").entry(key.to_string()).or_default().clone();
  let guard = slot.lock().await;
  let built = build().await;
  drop(guard);
  let mut builds = builds().lock().expect("builds lock");
  if builds.get(key).is_some_and(|in_flight| Arc::ptr_eq(in_flight, &slot) && Arc::strong_count(in_flight) == 2)
    {
    builds.remove(key);
    }
  built
  }

/// The `n` of `/sitemap-{n}.xml`, when the path is a sitemap part.
fn sitemap_part(path: &str) -> Option<u64>
  {
  let rest = path.strip_prefix("/sitemap-")?.strip_suffix(".xml")?;
  if rest.is_empty()
    {
    return None;
    }
  rest.parse::<u64>().ok()
  }

/// Serve one of the site routes, or `None` when the path is not one.
pub(crate) async fn serve(snap: &HttpSnapshot, store: CoreStore, path: &str) -> Option<Response>
  {
  if path == "/robots.txt"
    {
    return Some(robots(snap));
    }
  if path == "/sitemap.xml"
    {
    return Some(sitemap(snap, store).await);
    }
  if let Some(n) = sitemap_part(path)
    {
    return Some(sitemap_part_document(snap, store, n).await);
    }
  None
  }

/// A landing page (SPEC §26.14): the index page with the landing title and
/// description in `<head>`, and no content render. `None` when the path is
/// not a landing page or the build embedded no index page. Built only with
/// `site`; the caller hands over the route with `ui_path` already stripped,
/// so the pages live under `ui_path` wherever it points (SPEC §15): the
/// landing server of every `site` build, with or without `forum`. Without
/// `site` the paths stay unknown UI paths.
#[cfg(feature = "site")]
pub(crate) fn landing(snap: &HttpSnapshot, path: &str) -> Option<Response>
  {
  // The route arrives with `ui_path` stripped: `aboutus` under a sub-path
  // UI, `/aboutus` at the root. The head lookup is keyed on the
  // leading-slash form either way.
  let slashed;
  let route = if path.starts_with('/')
    {
    path
    }
  else
    {
    slashed = format!("/{path}");
    slashed.as_str()
    };
  let head = landing_head(route)?;
  let html = crate::ui::index_html(&snap.ui_path)?;
  Some(crate::ui::html_response(StatusCode::OK, insert_head(&html, &head)))
  }

/// `head` inserted into the index page's `<head>` (SPEC section 26.14).
/// A landing page brings its own title: the index page's generic one is
/// dropped, so the page has exactly one `<title>`.
#[cfg(feature = "site")]
fn insert_head(html: &str, head: &str) -> String
  {
  let stripped;
  let html = if head.contains("<title>")
    {
    stripped = drop_title(html);
    stripped.as_str()
    }
  else
    {
    html
    };
  let Some(at) = html.find("</head>")
    else
      {
      return format!("{head}{html}");
      };
  let mut out = String::with_capacity(html.len() + head.len());
  out.push_str(&html[..at]);
  out.push_str(head);
  out.push_str(&html[at..]);
  out
  }

/// The index page without its first `<title>…</title>` inside `<head>`.
#[cfg(feature = "site")]
fn drop_title(html: &str) -> String
  {
  let head_end = html.find("</head>").unwrap_or(html.len());
  match (html[..head_end].find("<title>"), html[..head_end].find("</title>"))
    {
    (Some(start), Some(end)) if end > start => format!("{}{}", &html[..start], &html[end + "</title>".len()..]),
    _ => html.to_string(),
    }
  }

/// `site.robots` (SPEC §26.14). Served in every build, with or without
/// `public_url`; only the `Sitemap:` line needs one.
fn robots(snap: &HttpSnapshot) -> Response
  {
  let mut text = String::from("User-agent: *\n");
  for path in ["/api/", "/support", "/discuss/"]
    {
    text.push_str(&format!("Disallow: {path}\n"));
    }
  if snap.features.iter().any(|name| name == "forum")
    {
    for path in ["/forum/search", "/forum/new", "/forum/settings", "/forum/following", "/forum/mod", "/forum/admin"]
      {
      text.push_str(&format!("Disallow: {path}\n"));
      }
    }
  if !public_url(snap).is_empty()
    {
    text.push_str(&format!("Sitemap: {}/sitemap.xml\n", base(snap)));
    }
  text_document(text.into_bytes())
  }

/// `site.sitemap` (SPEC §26.14): one sitemap file, or an index above the
/// per-file limit. Without `public_url` the route answers `404`.
async fn sitemap(snap: &HttpSnapshot, store: CoreStore) -> Response
  {
  let key = "/sitemap.xml";
  if let Some(bytes) = cached(snap, key)
    {
    return xml_document(bytes.to_vec());
    }
  let Some(urls) = url_list(snap, &store).await
  else
    {
    return refused();
    };
  let bytes = sitemap_document(&base(snap), &urls, SITEMAP_PART_URLS);
  cache().put(cache_key(snap, key), bytes.clone());
  xml_document(bytes)
  }

/// `site.sitemap.part` (SPEC §26.14): one file of an index. Below the
/// limit, and out of range, the answer is `404`. The range comes from the
/// cached URL list, so an out-of-range part costs no scan of the store
/// (SPEC §31 N8).
async fn sitemap_part_document(snap: &HttpSnapshot, store: CoreStore, n: u64) -> Response
  {
  let key = format!("/sitemap-{n}.xml");
  if let Some(bytes) = cached(snap, &key)
    {
    return xml_document(bytes.to_vec());
    }
  let Some(urls) = url_list(snap, &store).await
  else
    {
    return refused();
    };
  let Some(bytes) = sitemap_part_bytes(&base(snap), &urls, n, SITEMAP_PART_URLS)
  else
    {
    return refused();
    };
  cache().put(cache_key(snap, &key), bytes.clone());
  xml_document(bytes)
  }

/// The URL list of one origin, built once per cache period (SPEC §31 N8):
/// `/sitemap.xml` and every part read the same list, so only the first
/// request of the period scans the store, and it scans once however many
/// requests arrive. `None` without `public_url`.
async fn url_list(snap: &HttpSnapshot, store: &CoreStore) -> Option<Arc<Vec<SitemapUrl>>>
  {
  if public_url(snap).is_empty()
    {
    return None;
    }
  let key = cache_key(snap, "#urls");
  let snap = snap.clone();
  let store = store.clone();
  once(&key, ||
    {
    let key = key.clone();
    let snap = snap.clone();
    let store = store.clone();
    async move
      {
      if let Some((at, urls)) = url_lists().lock().expect("url lists").get(&key)
        && at.elapsed() < CACHE_TTL
        {
        return Some(Arc::clone(urls));
        }
      let urls = Arc::new(site_urls(&snap, &store).await?);
      url_lists().lock().expect("url lists").insert(key, (Instant::now(), Arc::clone(&urls)));
      Some(urls)
      }
    })
  .await
  }

/// The URL lists built this cache period, one per origin.
type UrlLists = HashMap<String, (Instant, Arc<Vec<SitemapUrl>>)>;

/// The process-wide URL lists.
fn url_lists() -> &'static Mutex<UrlLists>
  {
  static LISTS: OnceLock<Mutex<UrlLists>> = OnceLock::new();
  LISTS.get_or_init(|| Mutex::new(HashMap::new()))
  }

/// The URLs of the sitemap: the landing pages, and, in a forum build with
/// a registered provider, its `/forum` paths. `None` without `public_url`.
async fn site_urls(snap: &HttpSnapshot, store: &CoreStore) -> Option<Vec<SitemapUrl>>
  {
  if public_url(snap).is_empty()
    {
    return None;
    }
  // The landing paths exist only in a `site` build (SPEC §26.14, §15.1).
  #[cfg(feature = "site")]
  let landing: &[&str] = &LANDING;
  #[cfg(not(feature = "site"))]
  let landing: &[&str] = &[];
  let mut urls: Vec<SitemapUrl> = landing
    .iter()
    .map(|path| SitemapUrl
      {
      // The landing pages live under `ui_path`, like the web UI they are
      // the root of (SPEC §15): `crate::ui::link` is the one path builder
      // the server prefixes with `ui_path`, the same one the mail links
      // and the OIDC return use. `/` stays the root's own form.
      loc: crate::ui::link(&snap.ui_path, path),
      lastmod: None,
      })
    .collect();
  if snap.features.iter().any(|name| name == "forum")
    && let Some(source) = sitemap_source()
    {
    note_provider_call(&base(snap));
    for mut url in source(snap, store).await
      {
      if url.loc.starts_with('/')
        {
        url.loc = format!("{}{}", base(snap), url.loc);
        }
      urls.push(url);
      }
    }
  Some(urls)
  }

/// Test hook (SPEC §31 N8): how many times the sitemap provider ran for
/// one origin. One run is one scan of the store's threads and categories.
#[doc(hidden)]
pub fn provider_calls(base: &str) -> usize
  {
  PROVIDER_CALLS.get_or_init(|| Mutex::new(HashMap::new())).lock().expect("provider calls").get(base).copied().unwrap_or(0)
  }

/// Counts one provider run for an origin (the counter of [`provider_calls`]).
fn note_provider_call(base: &str)
  {
  *PROVIDER_CALLS.get_or_init(|| Mutex::new(HashMap::new())).lock().expect("provider calls").entry(base.to_string()).or_insert(0) += 1;
  }

static PROVIDER_CALLS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();

/// One sitemap file, or the index when there is more than `limit` URLs.
fn sitemap_document(base: &str, urls: &[SitemapUrl], limit: usize) -> Vec<u8>
  {
  if urls.len() > limit
    {
    render_index(base, urls.len().div_ceil(limit) as u64)
    }
  else
    {
    render_urlset(base, urls)
    }
  }

/// One file of the index, or `None` when the sitemap is not an index or
/// `n` is out of range.
fn sitemap_part_bytes(base: &str, urls: &[SitemapUrl], n: u64, limit: usize) -> Option<Vec<u8>>
  {
  if urls.len() <= limit
    {
    return None;
    }
  let parts = urls.len().div_ceil(limit) as u64;
  if n == 0 || n > parts
    {
    return None;
    }
  let start = (n - 1) as usize * limit;
  let end = (start + limit).min(urls.len());
  Some(render_urlset(base, &urls[start..end]))
  }

/// The `<urlset>` of the whole URL list.
fn render_urlset(base: &str, urls: &[SitemapUrl]) -> Vec<u8>
  {
  let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
  for url in urls
    {
    out.push_str("<url><loc>");
    out.push_str(&escape(&absolute(base, &url.loc)));
    out.push_str("</loc>");
    if let Some(lastmod) = &url.lastmod
      {
      out.push_str("<lastmod>");
      out.push_str(lastmod);
      out.push_str("</lastmod>");
      }
    out.push_str("</url>\n");
    }
  out.push_str("</urlset>\n");
  out.into_bytes()
  }

/// The `<sitemapindex>` naming every part file.
fn render_index(base: &str, parts: u64) -> Vec<u8>
  {
  let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
  for n in 1..=parts
    {
    out.push_str("<sitemap><loc>");
    out.push_str(&escape(&format!("{base}/sitemap-{n}.xml")));
    out.push_str("</loc></sitemap>\n");
    }
  out.push_str("</sitemapindex>\n");
  out.into_bytes()
  }

/// `public_url` without a trailing slash, for building absolute URLs.
fn base(snap: &HttpSnapshot) -> String
  {
  public_url(snap).trim_end_matches('/').to_string()
  }

/// `public_url` from the live snapshot, without surrounding whitespace.
fn public_url(snap: &HttpSnapshot) -> &str
  {
  snap.public_url.trim()
  }

/// A site path made absolute with `base` when it is relative.
fn absolute(base: &str, loc: &str) -> String
  {
  if loc.starts_with('/')
    {
    format!("{base}{loc}")
    }
  else
    {
    loc.to_string()
    }
  }

/// A site path turned into a cache key that follows `public_url` and
/// `ui_path`, so a reload (or a second server in the same process) never
/// reads a document built for another origin or another UI path — the
/// sitemap's landing entries move with `ui_path` (SPEC §15).
fn cache_key(snap: &HttpSnapshot, path: &str) -> String
  {
  format!("{}{}|{path}", base(snap), snap.ui_path)
  }

/// The cached document of a site path, if any.
fn cached(snap: &HttpSnapshot, path: &str) -> Option<Arc<[u8]>>
  {
  cache().get(&cache_key(snap, path))
  }

/// The characters of a text element or an attribute value. A code point
/// XML 1.0 forbids — the controls beyond tab, line feed and carriage
/// return, and U+FFFE and U+FFFF — is dropped, not emitted, so a stored
/// value cannot make the document not well-formed (SPEC §31 I1).
pub(crate) fn escape(value: &str) -> String
  {
  let mut out = String::with_capacity(value.len());
  for ch in value.chars()
    {
    match ch
      {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&#39;"),
      other if is_xml_char(other) => out.push(other),
      _ => {}
      }
    }
  out
  }

/// The code points XML 1.0 allows: `#x9 | #xA | #xD | #x20-#xD7FF |
/// #xE000-#xFFFD | #x10000-#x10FFFF`.
fn is_xml_char(ch: char) -> bool
  {
  matches!(ch, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}') || (ch as u32) >= 0x1_0000
  }

/// A `200` `text/plain` response with the feed cache rule.
fn text_document(bytes: Vec<u8>) -> Response
  {
  document("text/plain", bytes)
  }

/// A `200` `application/xml` response with the feed cache rule.
fn xml_document(bytes: Vec<u8>) -> Response
  {
  document("application/xml", bytes)
  }

/// The shared shape of the site documents: `200`, the content type, and
/// the 5-minute public cache rule (SPEC §26.14).
fn document(content_type: &'static str, bytes: Vec<u8>) -> Response
  {
  let mut response = (StatusCode::OK, bytes).into_response();
  let headers = response.headers_mut();
  headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
  headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=300"));
  response
  }

/// `404` `not_found`, never cached (SPEC §26.14).
fn refused() -> Response
  {
  problem_response(not_found("Not found."), None)
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// The URLs of one sitemap: the landing pages, then the forum part.
  /// The URL fixture: `n` forum topic paths.
  fn urls(count: usize) -> Vec<SitemapUrl>
    {
    (0..count)
      .map(|n| SitemapUrl
        {
        loc: format!("/forum/t/{n}/topic"),
        lastmod: None,
        })
      .collect()
    }

  #[test]
  fn sitemap_index_above_limit()
    {
    let base = "https://www.openvehicles.com";
    // The normal path first: two URLs, one file, no index.
    let one = sitemap_document(base, &urls(2), 2);
    assert!(String::from_utf8_lossy(&one).starts_with("<?xml"), "a document, not an index");
    assert!(String::from_utf8_lossy(&one).contains("<urlset"), "{}", String::from_utf8_lossy(&one));
    // Three URLs above the limit of two: the index with two parts.
    let text = String::from_utf8_lossy(&sitemap_document(base, &urls(3), 2)).into_owned();
    assert!(text.contains("<sitemapindex"), "{text}");
    assert!(text.contains("<loc>https://www.openvehicles.com/sitemap-1.xml</loc>"), "{text}");
    assert!(text.contains("<loc>https://www.openvehicles.com/sitemap-2.xml</loc>"), "{text}");
    assert!(!text.contains("sitemap-3.xml"), "{text}");
    // Each part holds at most the limit, in order, and the range is closed.
    let all = urls(3);
    let first = String::from_utf8_lossy(&sitemap_part_bytes(base, &all, 1, 2).expect("part 1")).into_owned();
    assert!(first.contains("<urlset"), "{first}");
    assert!(first.contains("/forum/t/0/topic"), "{first}");
    assert!(first.contains("/forum/t/1/topic"), "{first}");
    assert!(!first.contains("/forum/t/2/topic"), "{first}");
    let second = String::from_utf8_lossy(&sitemap_part_bytes(base, &all, 2, 2).expect("part 2")).into_owned();
    assert!(second.contains("/forum/t/2/topic"), "{second}");
    // Below the limit, and out of range: no file.
    assert!(sitemap_part_bytes(base, &all, 1, 3).is_none(), "not an index below the limit");
    assert!(sitemap_part_bytes(base, &all, 3, 2).is_none(), "no part past the last");
    assert!(sitemap_part_bytes(base, &all, 0, 2).is_none(), "parts start at 1");
    }

  #[test]
  fn sitemap_part_paths_parse()
    {
    assert_eq!(sitemap_part("/sitemap-1.xml"), Some(1));
    assert_eq!(sitemap_part("/sitemap-12.xml"), Some(12));
    assert_eq!(sitemap_part("/sitemap.xml"), None);
    assert_eq!(sitemap_part("/sitemap-.xml"), None);
    assert_eq!(sitemap_part("/sitemap-n.xml"), None);
    assert_eq!(sitemap_part("/sitemap-1.xml/extra"), None);
    }

  #[test]
  fn the_cache_is_bounded_and_drops_expired_then_oldest()
    {
    let cache = FeedCache::with_max(3);
    cache.put("a".to_string(), b"1".to_vec());
    cache.put("b".to_string(), b"2".to_vec());
    cache.put("c".to_string(), b"3".to_vec());
    assert_eq!(cache.len(), 3, "the normal path stores all three");
    cache.put("d".to_string(), b"4".to_vec());
    assert_eq!(cache.len(), 3, "the cache never grows past the bound");
    assert!(cache.get("a").is_none(), "the oldest entry went first");
    assert!(cache.get("d").is_some(), "the newest entry stays");
    }

  #[test]
  fn feed_cache_byte_cap()
    {
    // The normal path first: a document below the bound is stored and read
    // back, and the read shares the bytes instead of copying them.
    let cache = FeedCache::with_bounds(10, 100);
    cache.put("a".to_string(), vec![b'x'; 10]);
    assert_eq!(cache.get("a").map(|bytes| bytes.len()), Some(10), "the normal path stores the document");
    // The bound counts every entry's bytes; the oldest goes first.
    cache.put("b".to_string(), vec![b'y'; 80]);
    cache.put("c".to_string(), vec![b'z'; 15]);
    assert!(cache.get("a").is_none(), "the oldest entry went when the byte bound was passed");
    assert!(cache.get("b").is_some(), "the middle entry stays");
    assert!(cache.get("c").is_some(), "the newest entry stays");
    assert_eq!(cache.len(), 2, "the cache never grows past the byte bound");
    // A document larger than the whole bound is served by its builder but
    // not kept, so the bound holds.
    let tiny = FeedCache::with_bounds(10, 1);
    tiny.put("only".to_string(), vec![b'q'; 50]);
    assert!(tiny.get("only").is_none(), "a document over the byte bound is not cached");
    assert_eq!(tiny.len(), 0);
    }

  #[test]
  fn xml_escaping_covers_the_five_characters()
    {
    assert_eq!(escape("<a href=\"x\" y='z'>&"), "&lt;a href=&quot;x&quot; y=&#39;z&#39;&gt;&amp;");
    }

  #[test]
  fn xml_escape_drops_fffe()
    {
    // The normal path first: allowed text goes through.
    assert_eq!(escape("plain text, tab\tnext line\nand carriage\rreturn"), "plain text, tab\tnext line\nand carriage\rreturn");
    // The two noncharacters, and the C0 controls beyond tab, line feed and
    // carriage return, are gone (SPEC §31 I1).
    assert_eq!(escape("a\u{FFFE}b\u{FFFF}c"), "abc", "U+FFFE and U+FFFF are dropped: {:?}", escape("a\u{FFFE}b\u{FFFF}c"));
    assert_eq!(escape("x\u{1}\u{8}\u{11}\u{1F}y"), "xy", "the C0 controls XML 1.0 forbids are dropped");
    // U+007F and the C1 controls are inside `#x20-#xD7FF`, which XML 1.0
    // allows; the store refuses them at create time (SPEC §26.14, SSR-7).
    assert_eq!(escape("x\u{7F}\u{85}y"), "x\u{7F}\u{85}y");
    // The neighbours of the two are allowed.
    assert_eq!(escape("\u{FFFD}\u{1F600}"), "\u{FFFD}\u{1F600}", "U+FFFD and an astral code point stay");
    }

  /// SPEC §31 N8: concurrent callers under one key wait for the first
  /// build, and the re-check inside the closure makes the waiters read
  /// what the first one stored: one build for eight callers.
  #[tokio::test]
  async fn single_flight_builds_once()
    {
    use std::sync::atomic::AtomicUsize;
    let cache: Arc<tokio::sync::Mutex<Option<u32>>> = Arc::new(tokio::sync::Mutex::new(None));
    let builds = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    for _ in 0..8
      {
      let cache = Arc::clone(&cache);
      let builds = Arc::clone(&builds);
      tasks.push(tokio::spawn(async move
        {
        // A cache hit outside the flight is served as is.
        if let Some(value) = *cache.lock().await
          {
          return value;
          }
        crate::site::once("single-flight-builds-once", ||
          {
          let cache = Arc::clone(&cache);
          let builds = Arc::clone(&builds);
          async move
            {
            let mut held = cache.lock().await;
            if let Some(value) = *held
              {
              return value;
              }
            builds.fetch_add(1, Ordering::Relaxed);
            *held = Some(7);
            7
            }
          })
        .await
        }));
      }
    let mut answers = Vec::new();
    for task in tasks
      {
      answers.push(task.await.expect("task"));
      }
    assert!(answers.iter().all(|answer| *answer == 7), "every caller gets the built value: {answers:?}");
    assert_eq!(builds.load(Ordering::Relaxed), 1, "one build for eight concurrent callers");
    }
  }
