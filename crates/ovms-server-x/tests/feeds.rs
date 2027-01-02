// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The RSS feeds, the sitemap and robots of a forum build (SPEC §26.14),
//! end to end over HTTP. Each negative test proves its normal path first.
//! The default build has no feed routes; the sitemap and robots of a
//! default build are `crates/ovms-http/tests/site.rs`.

#[cfg(feature = "forum")]
mod feeds
  {
  use std::path::PathBuf;
  use std::sync::atomic::
    {
    AtomicU64,
    Ordering,
    };

  use ovms_server_x::
    {
    test_start,
    Config,
    };

  use ovms_store::
    {
    NewCategory,
    NewPost,
    NewThread,
    PostKind,
    ThreadKind,
    TicketStatus,
    unix_ms,
    };

  /// Every lab carries its own `public_url`: the 5-minute cache keys each
  /// document by it, so parallel tests never read each other's feeds.
  fn config(dir: &std::path::Path, public_url: &str) -> Config
    {
    let mut config = Config::default();
    config.server.data_dir = dir.display().to_string();
    config.v2.listen.clear();
    config.v2.tls_listen.clear();
    config.mqtt.listen.clear();
    config.mqtt.tls_listen.clear();
    config.http.listen = "127.0.0.1:0".to_string();
    config.http.tls_listen.clear();
    config.tls.chain_file.clear();
    config.tls.key_file.clear();
    config.limits.http_connections = 100;
    config.limits.per_address_connections = 100;
    config.limits.per_address_per_second = 1000;
    config.limits.pre_auth_per_listener = 100;
    config.limits.hash_wait_seconds = 30;
    config.mail.transport = ovms_server_x::MailTransport::Sink;
    config.mail.from = "OVMS <ovms@ovms.test>".to_string();
    config.auth.email_verification = ovms_server_x::EmailVerification::Off;
    config.mail.sink_dir = dir.join("mail").display().to_string();
    config.http.public_url = public_url.to_string();
    config
    }

  struct Lab
    {
    server: ovms_server_x::Running,
    http: std::net::SocketAddr,
    public_url: String,
    }

  /// A fresh scratch directory for one test.
  fn scratch() -> PathBuf
    {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("ovms-feeds-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
    }

  /// A running forum server whose feeds are keyed to `public_url`.
  async fn lab(public_url: &str) -> Lab
    {
    let dir = scratch();
    let server = test_start(config(&dir, public_url)).await.expect("start");
    let http = server.bound.http.expect("http");
    Lab
      {
      server,
      http,
      public_url: public_url.to_string(),
      }
    }

  /// A lab whose web UI lives under a sub-path `[http] ui_path` (SPEC §15).
  #[cfg(feature = "site")]
  async fn lab_at(public_url: &str, ui_path: &str) -> Lab
    {
    let dir = scratch();
    let mut cfg = config(&dir, public_url);
    cfg.http.ui_path = ui_path.to_string();
    let server = test_start(cfg).await.expect("start");
    let http = server.bound.http.expect("http");
    Lab
      {
      server,
      http,
      public_url: public_url.to_string(),
      }
    }

  struct Hit
    {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
    }

  /// One raw HTTP/1.1 call over a fresh connection, with extra headers.
  async fn request(lab: &Lab, method: &str, path: &str, headers: &[(&str, &str)]) -> Hit
    {
    let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n", lab.http.port());
    for (name, value) in headers
      {
      head.push_str(&format!("{name}: {value}\r\n"));
      }
    head.push_str("Connection: close\r\n\r\n");
    use tokio::io::
      {
      AsyncReadExt,
      AsyncWriteExt,
      };
    stream.write_all(head.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
    let status = head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
    let headers = head.lines().skip(1)
      .filter_map(|line| line.split_once(':'))
      .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
      .collect();
    Hit
      {
      status,
      headers,
      body: body.to_string(),
      }
    }

  /// The value of the header, `""` when it is absent.
  fn header<'a>(hit: &'a Hit, name: &str) -> &'a str
    {
    hit.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or("")
    }

  /// A top-level forum category.
  async fn category(lab: &Lab, slug: &str)
    {
    lab.server.handle.core().discuss().add_category(&NewCategory
      {
      parent_id: None,
      slug: slug.to_string(),
      title: slug.to_string(),
      description: String::new(),
      position: 0,
      read_only: false,
      legacy_tid: None,
      }).await.expect("category");
    }

  /// A forum thread with one post, seeded straight into the store: the
  /// feeds read the store the operations write.
  async fn thread(lab: &Lab, category_id: i64, title: &str, slug: &str, body: &str, created_at: i64) -> ovms_store::Thread
    {
    lab.server.handle.core().discuss().create_thread(&NewThread
      {
      kind: ThreadKind::Forum,
      category_id: Some(category_id),
      title: title.to_string(),
      slug: slug.to_string(),
      author_id: None,
      author_name: "Ada Lovelace".to_string(),
      created_at,
      pinned: false,
      locked: false,
      hidden: false,
      status: None,
      vehicle_key: None,
      body: body.to_string(),
      reviewed: None,
      legacy_nid: None,
      support_access: None,
      }).await.expect("thread")
    }

  /// A ticket thread with an open status, seeded straight into the store.
  async fn ticket(lab: &Lab, title: &str, created_at: i64) -> ovms_store::Thread
    {
    lab.server.handle.core().discuss().create_thread(&NewThread
      {
      kind: ThreadKind::Ticket,
      category_id: None,
      title: title.to_string(),
      slug: "help-me".to_string(),
      author_id: None,
      author_name: "Ticket Owner".to_string(),
      created_at,
      pinned: false,
      locked: false,
      hidden: false,
      status: Some(TicketStatus::Open),
      vehicle_key: None,
      body: "A ticket body.".to_string(),
      reviewed: None,
      legacy_nid: None,
      support_access: None,
      }).await.expect("ticket")
    }

  /// A reply post by a second author, seeded straight into the store.
  async fn reply(lab: &Lab, thread_id: i64, body: &str, created_at: i64) -> ovms_store::Post
    {
    lab.server.handle.core().discuss().add_post(&NewPost
      {
      thread_id,
      kind: PostKind::Post,
      author_id: None,
      author_name: "Grace Hopper".to_string(),
      body: body.to_string(),
      event: None,
      created_at,
      reviewed: None,
      legacy_cid: None,
      }).await.expect("post")
    }

  /// The offset of `marker`, panicking when it is absent.
  fn position_of(body: &str, marker: &str) -> usize
    {
    body.find(marker).unwrap_or_else(|| panic!("{marker} is in the feed: {body}"))
    }

  /// SPEC §26.14: the site feed is RSS 2.0, lists the newest 50 visible
  /// threads newest first, with absolute links, `dc:creator`, RFC 822
  /// `pubDate` and the rendered post HTML. It answers `GET` and `HEAD`,
  /// takes no credential and ignores `Authorization`.
  #[tokio::test]
  async fn feed_site_lists_newest_threads()
    {
    let lab = lab("http://feeds-site.test").await;
    category(&lab, "charging").await;
    let now = unix_ms();
    let hour = 60 * 60 * 1000;
    let old = thread(&lab, 1, "Alter Ladestopp", "alter-ladestopp", "Erste Zeile.\r\n\r\nZweite Zeile mit **Kursiv**.\r\n", now - 3 * hour).await;
    let newer = thread(&lab, 1, "充电桩 early stop", "charging-early-stop", "Line one.\r\n\r\nLine two with a `code` span.\r\n", now - 2 * hour).await;
    let newest = thread(&lab, 1, "Café stops at 80 %", "cafe-stops-at-80", "Line one.\r\n\r\n- a list\r\n- of two\r\n", now - hour).await;
    let hit = request(&lab, "GET", "/forum/rss.xml", &[]).await;
    assert_eq!(hit.status, 200, "{}", hit.body);
    assert_eq!(header(&hit, "content-type"), "application/rss+xml; charset=utf-8", "{}", header(&hit, "content-type"));
    assert_eq!(header(&hit, "cache-control"), "public, max-age=300", "{}", header(&hit, "cache-control"));
    let body = &hit.body;
    assert!(body.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"), "{body}");
    assert!(body.contains("<rss version=\"2.0\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">"), "{body}");
    assert!(body.contains("<title>Forums – Open Vehicles</title>"), "{body}");
    assert!(body.contains(&format!("<link>{}/forum</link>", lab.public_url)), "{body}");
    assert_eq!(body.matches("<item>").count(), 3, "{body}");
    // Newest first, by `created_at`.
    let first = position_of(body, "Café stops at 80 %");
    let second = position_of(body, "充电桩 early stop");
    let third = position_of(body, "Alter Ladestopp");
    assert!(first < second && second < third, "newest first: {body}");
    // Absolute links and guids of the thread path.
    assert!(body.contains(&format!("<link>{}/forum/t/{}/cafe-stops-at-80</link>", lab.public_url, newest.id)), "{body}");
    assert!(body.contains(&format!("<guid>{}/forum/t/{}/cafe-stops-at-80</guid>", lab.public_url, newest.id)), "{body}");
    // `dc:creator`, RFC 822 `pubDate`, rendered post HTML as escaped text.
    assert!(body.contains("<dc:creator>Ada Lovelace</dc:creator>"), "{body}");
    assert!(body.contains("+0000</pubDate>"), "{body}");
    assert!(body.contains("<description>&lt;p&gt;Line one.&lt;/p&gt;"), "{body}");
    assert!(body.contains("Zweite Zeile mit &lt;strong&gt;Kursiv&lt;/strong&gt;"), "{body}");
    assert!(body.contains("&lt;li&gt;"), "{body}");
    // No credential is needed and `Authorization` is ignored.
    let with_key = request(&lab, "GET", "/forum/rss.xml", &[("Authorization", "Bearer not-a-key"), ("Cookie", "ovms_session=not-a-session")]).await;
    assert_eq!(with_key.status, 200, "{}", with_key.body);
    assert_eq!(with_key.body, *body, "every caller gets the same document");
    // The old thread renders its CRLF Markdown, not its source.
    assert!(body.contains("alter-ladestopp"), "{body}");
    let _ = (old, newer);
    // SPEC §26.12, §30 D15 (stage 7 round x5): the feed carries no
    // gravatar.com URL and no email hash.
    assert!(!body.contains("gravatar.com"), "{body}");
    assert!(!has_hash(body), "{body}");
    }

/// Whether the text carries a run of 64 hex characters: an email SHA-256
/// (SPEC §26.12, §30 D15: no hash may leave the server).
fn has_hash(text: &str) -> bool
  {
  let bytes = text.as_bytes();
  (0..bytes.len().saturating_sub(63)).any(|start| bytes[start..start + 64].iter().all(|byte| byte.is_ascii_hexdigit()))
  }

  /// SPEC §26.14: hidden content, deleted content and ticket content never
  /// appear; a deleted post leaves the thread feed, its thread stays.
  #[tokio::test]
  async fn feed_excludes_hidden_deleted_and_tickets()
    {
    let lab = lab("http://feeds-exclude.test").await;
    category(&lab, "mixed").await;
    let now = unix_ms();
    let visible = thread(&lab, 1, "Visible topic", "visible-topic", "Visible body.", now).await;
    let hidden = thread(&lab, 1, "Hidden topic", "hidden-topic", "Hidden body.", now).await;
    lab.server.handle.core().discuss().set_flags(hidden.id, false, false, true).await.expect("hide");
    let ticket = ticket(&lab, "Ticket topic", now).await;
    // A thread whose second post is deleted directly in the store
    // (migration 0016): the thread stays, the post does not.
    let mixed = thread(&lab, 1, "Mixed topic", "mixed-topic", "First post.", now).await;
    let removed = reply(&lab, mixed.id, "A deleted reply.", now).await;
    lab.server.handle.core().discuss().set_post_deleted_direct(removed.id, Some(now), None).await.expect("delete");
    // A whole thread deleted directly leaves every list.
    let gone = thread(&lab, 1, "Gone topic", "gone-topic", "Gone body.", now).await;
    lab.server.handle.core().discuss().set_thread_deleted_direct(gone.id, Some(now), None).await.expect("delete");
    let hit = request(&lab, "GET", "/forum/rss.xml", &[]).await;
    assert_eq!(hit.status, 200, "the normal path first: {}", hit.body);
    assert!(hit.body.contains("Visible topic"), "{}", hit.body);
    assert!(hit.body.contains("Mixed topic"), "the thread of a deleted post stays: {}", hit.body);
    for marker in ["Hidden topic", "Ticket topic", "Gone topic"]
      {
      assert!(!hit.body.contains(marker), "{marker} never appears: {}", hit.body);
      }
    // The thread feed of the mixed thread holds one post, not the tombstone.
    let feed = request(&lab, "GET", &format!("/forum/t/{}/rss.xml", mixed.id), &[]).await;
    assert_eq!(feed.status, 200, "{}", feed.body);
    assert_eq!(feed.body.matches("<item>").count(), 1, "{}", feed.body);
    assert!(!feed.body.contains("A deleted reply."), "{}", feed.body);
    assert!(feed.body.contains("First post."), "{}", feed.body);
    let _ = (visible, ticket);
    }

  /// SPEC §26.14: a category feed lists that category only, not its
  /// sub-categories or another category.
  #[tokio::test]
  async fn feed_category_only_that_category()
    {
    let lab = lab("http://feeds-category.test").await;
    category(&lab, "left").await;
    category(&lab, "right").await;
    let now = unix_ms();
    thread(&lab, 1, "Left topic", "left-topic", "Left body.", now).await;
    thread(&lab, 2, "Right topic", "right-topic", "Right body.", now).await;
    let hit = request(&lab, "GET", "/forum/c/left/rss.xml", &[]).await;
    assert_eq!(hit.status, 200, "{}", hit.body);
    assert!(hit.body.contains("<title>left – Open Vehicles</title>"), "{}", hit.body);
    assert!(hit.body.contains(&format!("<link>{}/forum/c/left</link>", lab.public_url)), "{}", hit.body);
    assert!(hit.body.contains("Left topic"), "{}", hit.body);
    assert!(!hit.body.contains("Right topic"), "{}", hit.body);
    }

  /// SPEC §26.14: the thread feed lists the newest 50 visible posts,
  /// newest first, each titled `Re: <title>` and linked with `?post=`.
  #[tokio::test]
  async fn feed_thread_lists_posts()
    {
    let lab = lab("http://feeds-thread.test").await;
    category(&lab, "posts").await;
    let now = unix_ms();
    let started = thread(&lab, 1, "Post order topic", "post-order-topic", "The first post.", now).await;
    let first = reply(&lab, started.id, "The second post.", now + 1).await;
    let second = reply(&lab, started.id, "The third post.", now + 2).await;
    let hit = request(&lab, "GET", &format!("/forum/t/{}/rss.xml", started.id), &[]).await;
    assert_eq!(hit.status, 200, "{}", hit.body);
    assert!(hit.body.contains("<title>Post order topic – Open Vehicles</title>"), "{}", hit.body);
    // Every visible post, the first post included: three items, newest first.
    assert_eq!(hit.body.matches("<item>").count(), 3, "{}", hit.body);
    let first_marker = format!("?post={}</guid>", second.id);
    let second_marker = format!("?post={}</guid>", first.id);
    let first_at = position_of(&hit.body, &first_marker);
    let second_at = position_of(&hit.body, &second_marker);
    assert!(first_at < second_at, "newest post first: {}", hit.body);
    assert!(hit.body.contains("<title>Re: Post order topic</title>"), "{}", hit.body);
    assert!(hit.body.contains(&format!("<link>{}/forum/t/{}/post-order-topic?post={}</link>", lab.public_url, started.id, second.id)), "{}", hit.body);
    assert!(hit.body.contains("<dc:creator>Grace Hopper</dc:creator>"), "{}", hit.body);
    }

  /// SPEC §26.14: an unknown category is `404`, and a `404` is not cached.
  #[tokio::test]
  async fn feed_unknown_category_404()
    {
    let lab = lab("http://feeds-unknown.test").await;
    category(&lab, "real").await;
    let now = unix_ms();
    thread(&lab, 1, "Real topic", "real-topic", "Real body.", now).await;
    let known = request(&lab, "GET", "/forum/c/real/rss.xml", &[]).await;
    assert_eq!(known.status, 200, "the normal path first: {}", known.body);
    let hit = request(&lab, "GET", "/forum/c/missing/rss.xml", &[]).await;
    assert_eq!(hit.status, 404, "{}", hit.body);
    assert!(hit.body.contains("not_found"), "{}", hit.body);
    // A second miss answers the same `404`: nothing was cached.
    let again = request(&lab, "GET", "/forum/c/missing/rss.xml", &[]).await;
    assert_eq!(again.status, 404, "{}", again.body);
    }

  /// SPEC §26.14: a hidden thread is `404` on its feed, a visible one is not.
  #[tokio::test]
  async fn feed_hidden_thread_404()
    {
    let lab = lab("http://feeds-hidden.test").await;
    category(&lab, "hide").await;
    let now = unix_ms();
    let visible = thread(&lab, 1, "Open topic", "open-topic", "Open body.", now).await;
    let hidden = thread(&lab, 1, "Covered topic", "covered-topic", "Covered body.", now).await;
    lab.server.handle.core().discuss().set_flags(hidden.id, false, false, true).await.expect("hide");
    let ok = request(&lab, "GET", &format!("/forum/t/{}/rss.xml", visible.id), &[]).await;
    assert_eq!(ok.status, 200, "the normal path first: {}", ok.body);
    let hit = request(&lab, "GET", &format!("/forum/t/{}/rss.xml", hidden.id), &[]).await;
    assert_eq!(hit.status, 404, "{}", hit.body);
    }

  /// SPEC §26.14: a title with markup and a post with `]]>` produce
  /// well-formed XML: everything is escaped, nothing is CDATA.
  #[tokio::test]
  async fn feed_escapes_markup()
    {
    let lab = lab("http://feeds-escape.test").await;
    category(&lab, "escape").await;
    let now = unix_ms();
    thread(&lab, 1, "<script>&\"'x", "script-title", "Before ]]> after & <here>.", now).await;
    let hit = request(&lab, "GET", "/forum/rss.xml", &[]).await;
    assert_eq!(hit.status, 200, "{}", hit.body);
    let body = hit.body;
    assert!(body.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"), "{body}");
    // No raw markup reaches the document.
    assert!(!body.contains("<script>"), "{body}");
    assert!(!body.contains("]]>"), "{body}");
    // The escaped forms do. The rendered HTML is escaped once more, so the
    // description round-trips to the exact HTML.
    assert!(body.contains("<title>&lt;script&gt;&amp;&quot;&#39;x</title>"), "{body}");
    assert!(body.contains("<description>&lt;p&gt;Before ]]&amp;gt; after &amp;amp; &amp;lt;here&amp;gt;.&lt;/p&gt;</description>"), "{body}");
    }

  /// SPEC §26.14: without `[http] public_url` every feed answers `404`.
  #[tokio::test]
  async fn feed_without_public_url_404()
    {
    let lab = lab("").await;
    category(&lab, "quiet").await;
    let now = unix_ms();
    let started = thread(&lab, 1, "Quiet topic", "quiet-topic", "Quiet body.", now).await;
    for path in ["/forum/rss.xml".to_string(), "/forum/c/quiet/rss.xml".to_string(), format!("/forum/t/{}/rss.xml", started.id)]
      {
      let hit = request(&lab, "GET", &path, &[]).await;
      assert_eq!(hit.status, 404, "{path}: {}", hit.body);
      }
    }

  /// The feed cache is one per process: a test that clears it (as a reload
  /// does) and the test that proves an entry is kept must not overlap.
  static CACHE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

  /// SPEC §26.14: each feed is kept in memory for 5 minutes, per URL. A
  /// thread stored after the first answer is not yet listed by the second.
  #[tokio::test]
  async fn feed_cached_five_minutes()
    {
    let _cache = CACHE_LOCK.lock().await;
    let lab = lab("http://feeds-cache.test").await;
    category(&lab, "cached").await;
    let now = unix_ms();
    thread(&lab, 1, "Early topic", "early-topic", "Early body.", now).await;
    let first = request(&lab, "GET", "/forum/rss.xml", &[]).await;
    assert_eq!(first.status, 200, "the normal path first: {}", first.body);
    assert!(first.body.contains("Early topic"), "{}", first.body);
    // A second thread enters the store before the window is over.
    thread(&lab, 1, "Late topic", "late-topic", "Late body.", now + 1).await;
    let second = request(&lab, "GET", "/forum/rss.xml", &[]).await;
    assert_eq!(second.status, 200, "{}", second.body);
    assert!(second.body.contains("Early topic"), "{}", second.body);
    assert!(!second.body.contains("Late topic"), "the cached document is served: {}", second.body);
    // A different URL has its own entry.
    let other = request(&lab, "GET", "/forum/c/cached/rss.xml", &[]).await;
    assert_eq!(other.status, 200, "{}", other.body);
    assert!(other.body.contains("Late topic"), "an uncached URL is built fresh: {}", other.body);
    }

  /// SPEC §26.14: the sitemap of a forum build lists the landing pages
  /// (a `site` build only, round x11), `/forum`, every category and every
  /// visible thread with `lastmod` = `last_post_at`; hidden, deleted and
  /// ticket threads are never listed.
  #[tokio::test]
  async fn sitemap_lists_forum_with_lastmod()
    {
    let lab = lab("http://feeds-sitemap.test").await;
    category(&lab, "index").await;
    let now = unix_ms();
    let indexed = thread(&lab, 1, "Indexed topic", "indexed-topic", "Indexed body.", now).await;
    let hidden = thread(&lab, 1, "Dark topic", "dark-topic", "Dark body.", now).await;
    lab.server.handle.core().discuss().set_flags(hidden.id, false, false, true).await.expect("hide");
    let gone = thread(&lab, 1, "Erased topic", "erased-topic", "Erased body.", now).await;
    lab.server.handle.core().discuss().set_thread_deleted_direct(gone.id, Some(now), None).await.expect("delete");
    ticket(&lab, "Secret ticket", now).await;
    // `lastmod` follows `last_post_at`, set here so the value is exact.
    let stamp = 1_797_756_300_000; // 2026-12-20T08:45:00Z
    lab.server.handle.core().discuss().set_thread_last_post_at(indexed.id, stamp).await.expect("lastmod");
    let hit = request(&lab, "GET", "/sitemap.xml", &[]).await;
    assert_eq!(hit.status, 200, "{}", hit.body);
    assert_eq!(header(&hit, "content-type"), "application/xml", "{}", hit.body);
    assert_eq!(header(&hit, "cache-control"), "public, max-age=300", "{}", hit.body);
    let body = &hit.body;
    assert!(body.contains("<urlset"), "{body}");
    // The landing pages are listed only in a `site` build (round x11).
    #[cfg(feature = "site")]
    for path in ["/", "/aboutus", "/buy", "/certificates", "/developers", "/privacypolicy", "/users"]
      {
      assert!(body.contains(&format!("<loc>{lab}{path}</loc>", lab = lab.public_url)), "{path}: {body}");
      }
    #[cfg(not(feature = "site"))]
    for path in ["/", "/aboutus", "/buy", "/certificates", "/developers", "/privacypolicy", "/users"]
      {
      assert!(!body.contains(&format!("<loc>{}{path}</loc>", lab.public_url)), "{path}: {body}");
      }
    assert!(body.contains(&format!("<loc>{}/forum</loc>", lab.public_url)), "{body}");
    assert!(body.contains(&format!("<loc>{}/forum/c/index</loc>", lab.public_url)), "{body}");
    assert!(body.contains(&format!("<loc>{}/forum/t/{}/indexed-topic</loc>", lab.public_url, indexed.id)), "{body}");
    assert!(body.contains("<lastmod>2026-12-20T08:45:00Z</lastmod>"), "{body}");
    for marker in ["dark-topic", "erased-topic", "help-me", "Secret ticket"]
      {
      assert!(!body.contains(marker), "{marker} is never listed: {body}");
      }
    lab.server.stop().await;
    }

  /// Round x8 (SPEC §15, §26.14): under a sub-path `ui_path` the
  /// sitemap's landing entries carry the prefix, like every link the
  /// server builds to a UI page, and a landing page under the sub-path
  /// carries the matching `<base href>`. The forum entries keep their
  /// paths (the forum SSR routes are not part of this round). The normal
  /// path first: at the root the bare landing paths are listed, as
  /// `sitemap_lists_forum_with_lastmod` checks.
  #[cfg(feature = "site")]
  #[tokio::test]
  async fn landing_links_and_sitemap_use_subpath()
    {
    let lab = lab_at("http://feeds-subpath.test", "/app/").await;
    category(&lab, "index").await;
    let now = unix_ms();
    let indexed = thread(&lab, 1, "Subpath topic", "subpath-topic", "Subpath body.", now).await;
    let hit = request(&lab, "GET", "/sitemap.xml", &[]).await;
    assert_eq!(hit.status, 200, "{}", hit.body);
    assert_eq!(header(&hit, "content-type"), "application/xml", "{}", hit.body);
    let body = &hit.body;
    // Every landing URL carries the prefix, the home one keeping its
    // trailing slash.
    for path in ["/app/", "/app/aboutus", "/app/buy", "/app/certificates", "/app/developers", "/app/privacypolicy", "/app/users"]
      {
      assert!(body.contains(&format!("<loc>http://feeds-subpath.test{path}</loc>")), "{path}: {body}");
      }
    // No bare landing path is left anywhere.
    for path in ["/aboutus", "/buy", "/certificates", "/developers", "/privacypolicy", "/users"]
      {
      assert!(!body.contains(&format!("<loc>http://feeds-subpath.test{path}</loc>")), "no bare landing path: {path}: {body}");
      }
    // The forum part is unchanged.
    assert!(body.contains("<loc>http://feeds-subpath.test/forum</loc>"), "{body}");
    assert!(body.contains(&format!("<loc>http://feeds-subpath.test/forum/t/{}/subpath-topic</loc>", indexed.id)), "{body}");
    assert!(body.contains("<loc>http://feeds-subpath.test/forum/c/index</loc>"), "{body}");
    // The landing page under the sub-path links through the same base.
    let page = request(&lab, "GET", "/app/aboutus", &[]).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("<base href=\"/app/\">"), "{}", page.body);
    assert!(page.body.contains("<title>About Us</title>"), "{}", page.body);
    lab.server.stop().await;
    }

  /// SPEC §26.14: `robots.txt` of a forum build adds the forum paths to
  /// the shared ones and ends with the `Sitemap:` line.
  #[tokio::test]
  async fn robots_forum_build_lists_the_forum_paths()
    {
    let lab = lab("http://feeds-robots.test").await;
    let hit = request(&lab, "GET", "/robots.txt", &[]).await;
    assert_eq!(hit.status, 200, "{}", hit.body);
    assert_eq!(header(&hit, "content-type"), "text/plain", "{}", hit.body);
    assert_eq!(header(&hit, "cache-control"), "public, max-age=300", "{}", hit.body);
    assert!(hit.body.starts_with("User-agent: *\n"), "{}", hit.body);
    for path in ["/api/", "/support", "/discuss/", "/forum/search", "/forum/new", "/forum/settings", "/forum/following", "/forum/mod", "/forum/admin"]
      {
      assert!(hit.body.contains(&format!("Disallow: {path}\n")), "{path}: {}", hit.body);
      }
    assert_eq!(hit.body.lines().last().unwrap_or(""), &format!("Sitemap: {}/sitemap.xml", lab.public_url), "{}", hit.body);
    // A request below a disallowed path still answers: `Disallow` is
    // advice for crawlers, not a server rule.
    let under = request(&lab, "GET", "/forum/search", &[]).await;
    assert_ne!(under.status, 403, "robots.txt is not an access rule");
    }

  /// SPEC §26.14: below 50,000 URLs the sitemap is one file, so no part
  /// exists and an out-of-range `n` answers `404`.
  #[tokio::test]
  async fn sitemap_part_out_of_range_404()
    {
    let lab = lab("http://feeds-part.test").await;
    category(&lab, "small").await;
    let now = unix_ms();
    thread(&lab, 1, "Small topic", "small-topic", "Small body.", now).await;
    let map = request(&lab, "GET", "/sitemap.xml", &[]).await;
    assert_eq!(map.status, 200, "the normal path first: {}", map.body);
    assert!(map.body.contains("<urlset"), "not an index: {}", map.body);
    let hit = request(&lab, "GET", "/sitemap-1.xml", &[]).await;
    assert_eq!(hit.status, 404, "{}", hit.body);
    }

  /// SPEC §31 N8: one request fills an empty feed while the concurrent
  /// requests for the same feed wait for it: one build for eight cold
  /// requests, and every caller gets the same document.
  #[tokio::test]
  async fn feed_fill_single_flight()
    {
    let _cache = CACHE_LOCK.lock().await;
    let lab = lab("http://feeds-flight.test").await;
    category(&lab, "flight").await;
    let now = unix_ms();
    let started = thread(&lab, 1, "Single flight topic", "single-flight-topic", "One body for one build.", now).await;
    let path = format!("/forum/t/{}/rss.xml", started.id);
    let key = format!("{}|/forum/t/{}/rss.xml", lab.public_url, started.id);
    assert_eq!(ovms_discuss::feeds::builds_of(&key), 0, "nothing is built before the first request");
    // Eight cold requests in flight together.
    let (a, b, c, d, e, f, g, h) = tokio::join!(
      request(&lab, "GET", &path, &[]),
      request(&lab, "GET", &path, &[]),
      request(&lab, "GET", &path, &[]),
      request(&lab, "GET", &path, &[]),
      request(&lab, "GET", &path, &[]),
      request(&lab, "GET", &path, &[]),
      request(&lab, "GET", &path, &[]),
      request(&lab, "GET", &path, &[]),
      );
    for hit in [&a, &b, &c, &d, &e, &f, &g, &h]
      {
      assert_eq!(hit.status, 200, "{}", hit.body);
      }
    assert!(a.body.contains("One body for one build."), "{}", a.body);
    for hit in [&b, &c, &d, &e, &f, &g, &h]
      {
      assert_eq!(hit.body, a.body, "every caller gets the same document");
      }
    assert_eq!(ovms_discuss::feeds::builds_of(&key), 1, "one build for eight concurrent cold requests: {}", ovms_discuss::feeds::builds_of(&key));
    // A later request reads the cache: still the one build.
    let again = request(&lab, "GET", &path, &[]).await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(ovms_discuss::feeds::builds_of(&key), 1, "the cache serves the later request");
    }

  /// SPEC §31 L3: a site or category feed item shows the thread's first
  /// visible post with that post's own author. The normal path is the
  /// opening post; when it is hidden, the first reply is the item, under
  /// the reply's author.
  #[tokio::test]
  async fn feed_item_first_visible_post_author()
    {
    let _cache = CACHE_LOCK.lock().await;
    let lab = lab("http://feeds-author.test").await;
    category(&lab, "first-author").await;
    let now = unix_ms();
    let started = thread(&lab, 1, "Author topic", "author-topic", "The opening post by Ada.", now).await;
    let reply = reply(&lab, started.id, "A reply by Grace.", now + 1).await;
    let site = request(&lab, "GET", "/forum/rss.xml", &[]).await;
    assert_eq!(site.status, 200, "the normal path first: {}", site.body);
    assert!(site.body.contains("<dc:creator>Ada Lovelace</dc:creator>"), "the opening post's author: {}", site.body);
    assert!(site.body.contains("The opening post by Ada."), "{}", site.body);
    let category_feed = request(&lab, "GET", "/forum/c/first-author/rss.xml", &[]).await;
    assert_eq!(category_feed.status, 200, "{}", category_feed.body);
    assert!(category_feed.body.contains("<dc:creator>Ada Lovelace</dc:creator>"), "{}", category_feed.body);
    // The opening post is hidden: the first visible post is the reply, and
    // the item shows it with its own author. `hidden_by` names a real
    // user, so the hider is one.
    let hider = lab.server.handle.kernel().registry().create_user(&ovms_store::NewUser
      {
      username: "moderator".to_string(),
      email: Some("moderator@example.test".to_string()),
      email_verified: true,
      password_hash: None,
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      }).await.expect("hider");
    let opening = lab.server.handle.core().discuss().first_visible_post(started.id).await.expect("read").expect("the opening post");
    lab.server.handle.core().discuss().hide_post(opening.id, hider.id).await.expect("hide");
    // The feeds are cached five minutes; the test clears the cache the way
    // a reload does.
    ovms_http::cache().clear();
    let after = request(&lab, "GET", "/forum/rss.xml", &[]).await;
    assert_eq!(after.status, 200, "{}", after.body);
    assert!(after.body.contains("<dc:creator>Grace Hopper</dc:creator>"), "the first visible post's own author: {}", after.body);
    assert!(after.body.contains("A reply by Grace."), "{}", after.body);
    assert!(!after.body.contains("The opening post by Ada."), "the hidden opening post is not the item: {}", after.body);
    let category_after = request(&lab, "GET", "/forum/c/first-author/rss.xml", &[]).await;
    assert_eq!(category_after.status, 200, "{}", category_after.body);
    assert!(category_after.body.contains("<dc:creator>Grace Hopper</dc:creator>"), "{}", category_after.body);
    let _ = reply;
    }
  }
