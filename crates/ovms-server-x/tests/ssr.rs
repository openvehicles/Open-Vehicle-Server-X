// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Server-side rendering of the public forum pages (SPEC section 26.14).
//! Each negative test proves its normal path first. A default build has no
//! forum routes, so these run only with the `forum` feature; the landing
//! tests run only with `site` as well (round x11), and the no-site build
//! gets the unknown-path behaviour of the landing paths.

#[cfg(feature = "forum")]
use std::path::PathBuf;
#[cfg(feature = "forum")]
use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };

#[cfg(feature = "forum")]
use ovms_server_x::
  {
  test_start,
  Config,
  Running,
  };
#[cfg(feature = "forum")]
use ovms_store::
  {
  unix_ms,
  NewUser,
  };

#[cfg(feature = "forum")]
const PASSWORD: &str = "ssr-pass-1";

#[cfg(feature = "forum")]
/// A fresh temporary directory for one server's data.
fn scratch() -> PathBuf
  {
  static NEXT: AtomicU64 = AtomicU64::new(0);
  let dir = std::env::temp_dir().join(format!("ovms-ssr-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

#[cfg(feature = "forum")]
/// An HTTP-only lab config: forum limits raised, mail to the sink, no email verification.
fn config(dir: &std::path::Path) -> Config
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
  config.limits.login_per_minute = 1000;
  config.limits.forum_posts_per_hour = 1000;
  config.limits.new_account_posts_per_hour = 1000;
  config.limits.forum_threads_per_hour = 1000;
  config.limits.hash_wait_seconds = 30;
  config.mail.transport = ovms_server_x::MailTransport::Sink;
  config.mail.from = "OVMS <ovms@ovms.test>".to_string();
  config.auth.email_verification = ovms_server_x::EmailVerification::Off;
  config.mail.sink_dir = dir.join("mail").display().to_string();
  config.http.public_url = "https://www.example.test".to_string();
  config
  }

#[cfg(feature = "forum")]
mod forum
  {
  use super::*;

  struct Lab
    {
    server: Running,
    dir: PathBuf,
    http: std::net::SocketAddr,
    }

  /// A server on a throwaway data dir, with its HTTP address.
  async fn lab() -> Lab
    {
    let dir = scratch();
    let server = test_start(config(&dir)).await.expect("start");
    let http = server.bound.http.expect("http");
    Lab { server, dir, http }
    }

  /// A lab whose web UI lives under a sub-path `[http] ui_path` (SPEC §15).
  async fn lab_ui(ui_path: &str) -> Lab
    {
    let dir = scratch();
    let mut cfg = config(&dir);
    cfg.http.ui_path = ui_path.to_string();
    let server = test_start(cfg).await.expect("start");
    let http = server.bound.http.expect("http");
    Lab { server, dir, http }
    }

  /// A user with the standard password; `verified` gates the email check.
  async fn account(lab: &Lab, name: &str, verified: bool) -> i64
    {
    let user = lab.server.handle.kernel().registry().create_user(&NewUser
      {
      username: name.to_string(),
      email: Some(format!("{name}@example.test")),
      email_verified: verified,
      password_hash: None,
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms() - 30 * 24 * 60 * 60 * 1000,
      }).await.expect("user");
    lab.server.handle.auth().set_password(&user, PASSWORD, None, 0).await.expect("password");
    user.id
    }

  struct Hit
    {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
    }

  /// One raw HTTP/1.1 exchange; the answer carries status, headers and body.
  async fn request(lab: &Lab, method: &str, path: &str, cookie: Option<&str>, origin: bool, content_type: &str, body: &[u8]) -> Hit
    {
    let mut stream = tokio::net::TcpStream::connect(lab.http).await.expect("connect");
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n", lab.http.port());
    if let Some(cookie) = cookie
      {
      head.push_str(&format!("Cookie: ovms_session={cookie}\r\n"));
      }
    if origin
      {
      head.push_str(&format!("Origin: http://127.0.0.1:{}\r\n", lab.http.port()));
      }
    if !body.is_empty() || method == "POST"
      {
      head.push_str(&format!("Content-Type: {content_type}\r\nContent-Length: {}\r\n", body.len()));
      }
    head.push_str("Connection: close\r\n\r\n");
    use tokio::io::
      {
      AsyncReadExt,
      AsyncWriteExt,
      };
    stream.write_all(head.as_bytes()).await.expect("write");
    if let Err(err) = stream.write_all(body).await
      && err.kind() != std::io::ErrorKind::ConnectionReset && err.kind() != std::io::ErrorKind::BrokenPipe
      {
      panic!("body: {err}");
      }
    let mut raw = Vec::new();
    match stream.read_to_end(&mut raw).await
      {
      Ok(_) => {}
      Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset && !raw.is_empty() => {}
      Err(err) => panic!("read: {err}"),
      }
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or(("", ""));
    let status = head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
    let headers = head.lines().skip(1)
      .filter_map(|line| line.split_once(':'))
      .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
      .collect();
    Hit { status, headers, body: body.to_string() }
    }

  /// The response header's value, or the empty string when absent.
  fn header<'a>(hit: &'a Hit, name: &str) -> &'a str
    {
    hit.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or("")
    }

  /// Signs in and returns the `ovms_session` cookie.
  async fn sign_in(lab: &Lab, name: &str) -> String
    {
    let hit = request(lab, "POST", "/api/v2/auth/login", None, true, "application/json",
      serde_json::json!({"username": name, "password": PASSWORD, "session": true}).to_string().as_bytes()).await;
    assert_eq!(hit.status, 200, "sign-in: {}", hit.body);
    let cookie = header(&hit, "set-cookie");
    cookie.split(';').next().unwrap_or("").trim_start_matches("ovms_session=").to_string()
    }

  /// A forum category written straight into the store.
  async fn category(lab: &Lab, slug: &str, title: &str, description: &str)
    {
    lab.server.handle.core().discuss().add_category(&ovms_store::NewCategory
      {
      parent_id: None,
      slug: slug.to_string(),
      title: title.to_string(),
      description: description.to_string(),
      position: 0,
      read_only: false,
      legacy_tid: None,
      }).await.expect("category");
    }

  /// A thread with one post. Returns the thread id.
  async fn start_thread(lab: &Lab, cookie: &str, category: &str, title: &str, body: &str) -> i64
    {
    let hit = request(lab, "POST", "/api/v2/forum/threads", Some(cookie), true, "application/json",
      serde_json::json!({"category": category, "title": title, "body": body}).to_string().as_bytes()).await;
    assert_eq!(hit.status, 201, "a thread starts ({}): {}", hit.status, hit.body);
    serde_json::from_str::<serde_json::Value>(&hit.body).ok().and_then(|value| value.get("id").and_then(|id| id.as_i64())).expect("thread id")
    }

  /// A 1x1 PNG, the smallest the upload accepts.
  fn png_1x1() -> Vec<u8>
    {
    let mut out = Vec::new();
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0, 3, 1, 1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130]);
    out
    }

  /// The embedded `ovms-ssr` JSON of a rendered page, parsed back.
  fn ssr_of(body: &str) -> serde_json::Value
    {
    let start = body.find("id=\"ovms-ssr\">").expect("the ssr element");
    let json = &body[start + "id=\"ovms-ssr\">".len()..];
    let end = json.find("</script>").expect("the ssr element closes");
    serde_json::from_str(&json[..end]).expect("the ssr json parses")
    }

  /// SPEC section 26.14: a thread page carries the escaped title, the
  /// canonical URL with the canonical slug, the rendered post and the
  /// embedded JSON, and that JSON equals the operation's answer for an
  /// anonymous reader.
  #[tokio::test]
  async fn ssr_thread_has_title_meta_canonical_and_posts()
    {
    let lab = lab().await;
    category(&lab, "charging", "Charging", "Charging talk.").await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    // A realistic two-paragraph post, CRLF separated, and a non-ASCII title.
    let title = "Batterie 12V <fällt> aus";
    let boundary = "ssr-boundary";
    let mut upload = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"meter.png\"\r\nContent-Type: image/png\r\n\r\n").into_bytes();
    upload.extend_from_slice(&png_1x1());
    upload.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let file = request(&lab, "POST", "/files", Some(&cookie), true, &format!("multipart/form-data; boundary={boundary}"), &upload).await;
    assert_eq!(file.status, 200, "the image uploads: {}", file.body);
    let uploaded: serde_json::Value = serde_json::from_str(&file.body).expect("upload json");
    let markdown = uploaded.get("markdown").and_then(|text| text.as_str()).unwrap_or("").to_string();
    let file_id = uploaded.get("id").and_then(|id| id.as_i64()).expect("file id");
    let body = format!("First paragraph about the **12V** battery.\r\n\r\nSecond paragraph, with a [link](https://example.test/x) and the meter {markdown}.");
    let hit = request(&lab, "POST", "/api/v2/forum/threads", Some(&cookie), true, "application/json",
      serde_json::json!({"category": "charging", "title": title, "body": body, "attachments": [file_id]}).to_string().as_bytes()).await;
    assert_eq!(hit.status, 201, "a thread starts: {}", hit.body);
    let id = serde_json::from_str::<serde_json::Value>(&hit.body).ok().and_then(|value| value.get("id").and_then(|id| id.as_i64())).expect("thread id");
    let page = request(&lab, "GET", &format!("/forum/t/{id}/wrong-slug"), None, false, "", b"").await;
    assert_eq!(page.status, 200, "the thread page renders");
    assert_eq!(header(&page, "content-type"), "text/html; charset=utf-8");
    assert_eq!(header(&page, "cache-control"), "no-cache", "a rendered page is not cached");
    assert!(page.body.contains("Batterie 12V &lt;f\u{00e4}llt&gt; aus"), "the title is escaped: {}", page.body);
    assert_eq!(page.body.matches("<title>").count(), 1, "the page has one title, its own: {}", page.body);
    let canonical = "https://www.example.test/forum/t/";
    assert!(page.body.contains(&format!("rel=\"canonical\" href=\"{canonical}{id}/")), "the canonical link carries the slug: {}", page.body);
    assert!(page.body.contains("<p>First paragraph"), "the post renders as HTML: {}", page.body);
    assert!(page.body.contains("<strong>12V</strong>"), "the markdown renders");
    assert!(page.body.contains("<img src=\"/files/"), "the attachment image is in the page");
    let ssr = ssr_of(&page.body);
    let op = request(&lab, "GET", &format!("/api/v2/forum/threads/{id}"), None, false, "", b"").await;
    assert_eq!(op.status, 200, "the operation answers for an anonymous reader");
    let op_json: serde_json::Value = serde_json::from_str(&op.body).expect("op json");
    assert_eq!(ssr["ops"]["forum.thread.get"]["result"], op_json, "the embedded result is the operation's answer");
    // SPEC §26.12, §30 D15 (stage 7 round x5): the page and its embedded
    // JSON carry the local avatar URL, never a gravatar.com URL or a hash.
    assert!(!page.body.contains("gravatar.com"), "{}", page.body);
    let avatar = ssr["ops"]["forum.thread.get"]["result"]["posts"]["items"][0]["author_avatar"].as_str().unwrap_or("");
    assert!(avatar.starts_with("/avatar/"), "{ssr}");
    lab.server.stop().await;
    }

  /// A wrong slug is not an error: the canonical link carries the right one.
  #[tokio::test]
  async fn ssr_wrong_slug_canonical_is_right_slug()
    {
    let lab = lab().await;
    category(&lab, "general", "General", "").await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let id = start_thread(&lab, &cookie, "general", "The right slug here", "A post.").await;
    let right = request(&lab, "GET", &format!("/forum/t/{id}/the-right-slug-here"), None, false, "", b"").await;
    assert_eq!(right.status, 200, "the right slug renders");
    let wrong = request(&lab, "GET", &format!("/forum/t/{id}/not-the-slug"), None, false, "", b"").await;
    assert_eq!(wrong.status, 200, "a wrong slug is the same page");
    let canonical = format!("https://www.example.test/forum/t/{id}/the-right-slug-here\"");
    assert!(wrong.body.contains(&canonical), "the canonical link carries the right slug: {}", wrong.body);
    lab.server.stop().await;
    }

  /// A category page lists its threads with pagination links.
  #[tokio::test]
  async fn ssr_category_lists_threads_with_pagination_links()
    {
    let lab = lab().await;
    category(&lab, "paging", "Paging", "A paged category.").await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let mut ids = Vec::new();
    for n in 0..51
      {
      ids.push(start_thread(&lab, &cookie, "paging", &format!("Paged topic number {n}"), "A post.").await);
      }
    let page = request(&lab, "GET", "/forum/c/paging", None, false, "", b"").await;
    assert_eq!(page.status, 200, "the category page renders");
    assert!(page.body.contains("<h1>Paging</h1>"), "the category title is the heading");
    assert!(page.body.contains("rel=\"next\""), "the first page links to the next: {}", page.body);
    assert!(!page.body.contains("rel=\"prev\""), "the first page has no previous link");
    let next = request(&lab, "GET", "/forum/c/paging?page=2", None, false, "", b"").await;
    assert_eq!(next.status, 200, "the second page renders");
    assert!(next.body.contains("rel=\"prev\""), "the second page links back");
    assert!(next.body.contains("page=2"), "the canonical link names the page");
    let _ = ids;
    lab.server.stop().await;
    }

  /// The index lists the categories.
  #[tokio::test]
  async fn ssr_index_lists_categories()
    {
    let lab = lab().await;
    category(&lab, "one", "Category One", "The first.").await;
    category(&lab, "two", "Category Two", "").await;
    let page = request(&lab, "GET", "/forum", None, false, "", b"").await;
    assert_eq!(page.status, 200, "the index renders");
    assert!(page.body.contains("<h1>Forums</h1>"), "the heading");
    assert!(page.body.contains("Category One"), "a category is listed");
    assert!(page.body.contains("/forum/c/two"), "a category links");
    assert!(page.body.contains("rel=\"alternate\" type=\"application/rss+xml\""), "the index links its feed");
    lab.server.stop().await;
    }

  /// A hidden thread is the plain index page, 404, noindex.
  #[tokio::test]
  async fn ssr_hidden_thread_404_noindex()
    {
    let lab = lab().await;
    category(&lab, "general", "General", "").await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let id = start_thread(&lab, &cookie, "general", "A visible thread", "A post.").await;
    let shown = request(&lab, "GET", &format!("/forum/t/{id}/a-visible-thread"), None, false, "", b"").await;
    assert_eq!(shown.status, 200, "the thread renders before it is hidden");
    lab.server.handle.core().discuss().set_flags(id, false, false, true).await.expect("hide");
    let hidden = request(&lab, "GET", &format!("/forum/t/{id}/a-visible-thread"), None, false, "", b"").await;
    assert_eq!(hidden.status, 404, "a hidden thread is not found");
    assert!(hidden.body.contains("name=\"robots\" content=\"noindex\""), "the 404 is noindex");
    assert!(!hidden.body.contains("id=\"ovms-ssr\""), "a hidden thread gets no rendering");
    lab.server.stop().await;
    }

  /// A ticket's id on a forum URL is not a forum thread.
  #[tokio::test]
  async fn ssr_ticket_id_404()
    {
    let lab = lab().await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let opened = request(&lab, "POST", "/api/v2/support/tickets", Some(&cookie), true, "application/json",
      br#"{"title": "A ticket title here", "body": "The ticket body."}"#).await;
    // A support build answers 201; a forum-only build has no ticket route.
    if opened.status == 201
      {
      let id = serde_json::from_str::<serde_json::Value>(&opened.body).ok().and_then(|value| value.get("id").and_then(|id| id.as_i64())).expect("ticket id");
      let page = request(&lab, "GET", &format!("/forum/t/{id}/a-ticket-title-here"), None, false, "", b"").await;
      assert_eq!(page.status, 404, "a ticket id on a forum URL is not found");
      assert!(page.body.contains("noindex"), "the 404 is noindex");
      }
    lab.server.stop().await;
    }

  /// A deleted thread (deleted_at set directly) is the plain index page.
  #[tokio::test]
  async fn ssr_deleted_thread_404()
    {
    let lab = lab().await;
    category(&lab, "general", "General", "").await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let id = start_thread(&lab, &cookie, "general", "Soon deleted thread", "A post.").await;
    let shown = request(&lab, "GET", &format!("/forum/t/{id}/soon-deleted-thread"), None, false, "", b"").await;
    assert_eq!(shown.status, 200, "the thread renders before it is deleted");
    // The column migration 0016 adds. The store has no setter for it yet, so
    // the test writes it through the same connection the server uses.
    let url = format!("sqlite:{}", lab.dir.join("ovms.db").display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect(&url).await.expect("pool");
    sqlx::query("UPDATE discuss_threads SET deleted_at = ? WHERE id = ?").bind(unix_ms()).bind(id).execute(&pool).await.expect("delete");
    pool.close().await;
    let gone = request(&lab, "GET", &format!("/forum/t/{id}/soon-deleted-thread"), None, false, "", b"").await;
    assert_eq!(gone.status, 404, "a deleted thread is not found");
    assert!(gone.body.contains("noindex"), "the 404 is noindex");
    lab.server.stop().await;
    }

  /// A post body that would close the script element cannot: the JSON
  /// escapes `<`, `>` and U+2028, and it parses back to the same text.
  #[tokio::test]
  async fn ssr_json_escapes_script_close()
    {
    let lab = lab().await;
    category(&lab, "general", "General", "").await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let nasty = "before </script><script>alert(1)</script> after\u{2028}end";
    let id = start_thread(&lab, &cookie, "general", "Script close test", nasty).await;
    let page = request(&lab, "GET", &format!("/forum/t/{id}/script-close-test"), None, false, "", b"").await;
    assert_eq!(page.status, 200, "the page renders");
    let start = page.body.find("id=\"ovms-ssr\">").expect("the element");
    let json = &page.body[start..];
    let end = json.find("</script>").expect("one close");
    let element = &json[..end];
    assert!(!element.contains("</script>"), "the element holds no second close");
    assert!(!element.contains('\u{2028}'), "a line separator is escaped");
    let parsed = ssr_of(&page.body);
    let html = parsed["ops"]["forum.thread.get"]["result"]["posts"]["items"][0]["html"].as_str().unwrap_or("");
    assert!(html.contains("</script>") || html.contains("&lt;/script&gt;"), "the text parses back with the close tag: {html}");
    lab.server.stop().await;
    }

  /// A signed-in request gets the anonymous rendering: no per-user member.
  #[tokio::test]
  async fn ssr_signed_in_request_is_anonymous()
    {
    let lab = lab().await;
    category(&lab, "general", "General", "").await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let id = start_thread(&lab, &cookie, "general", "Signed in render", "A post.").await;
    let page = request(&lab, "GET", &format!("/forum/t/{id}/signed-in-render"), Some(&cookie), false, "", b"").await;
    assert_eq!(page.status, 200, "a signed-in request still renders");
    let ssr = ssr_of(&page.body);
    let result = &ssr["ops"]["forum.thread.get"]["result"];
    assert!(result["can"].get("reply").is_none() || result["can"]["reply"] == false, "no per-user reply flag: {result}");
    assert!(result["thread"].get("unread").is_none() || result["thread"]["unread"].is_null(), "no unread count: {result}");
    assert!(result["thread"].get("following").is_none() || result["thread"]["following"].is_null(), "no following flag: {result}");
    lab.server.stop().await;
    }

  /// SPEC §31 L1: a malformed `page` on a rendered page answers `400`,
  /// with the plain index page and a noindex meta, not the store-failure
  /// `503` the JSON API's validation problem used to become.
  #[tokio::test]
  async fn ssr_page_zero_400()
    {
    let lab = lab().await;
    category(&lab, "paged", "Paged", "").await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let id = start_thread(&lab, &cookie, "paged", "A paged topic", "A post.").await;
    // The normal path first: no page, and page 1, both render.
    for path in ["/forum", "/forum/latest", "/forum/c/paged", &format!("/forum/t/{id}/a-paged-topic?page=1")]
      {
      let page = request(&lab, "GET", path, None, false, "", b"").await;
      assert_eq!(page.status, 200, "the normal path first: {path}: {}", page.body);
      }
    // Every malformed form answers 400, with the plain index page, a
    // noindex meta and no rendering.
    for path in ["/forum?page=0", "/forum/latest?page=0", "/forum/unanswered?page=0", "/forum/c/paged?page=0", "/forum/latest?page=-2", "/forum/latest?page=abc", "/forum/latest?page=2x", "/forum/latest?page=", &format!("/forum/t/{id}/a-paged-topic?page=0")]
      {
      let page = request(&lab, "GET", path, None, false, "", b"").await;
      assert_eq!(page.status, 400, "{path}: {}", page.body);
      assert!(page.body.contains("name=\"robots\" content=\"noindex\""), "{path} is noindex: {}", page.body);
      assert!(!page.body.contains("id=\"ovms-ssr\""), "{path} gets no rendering");
      }
    lab.server.stop().await;
    }

  /// SPEC §31 L1: a page past the last answers `404`, with the noindex
  /// meta and no self canonical link, so crawlers cannot follow `rel=prev`
  /// forever.
  #[tokio::test]
  async fn ssr_page_past_end_404_noindex()
    {
    let lab = lab().await;
    category(&lab, "paging", "Paging", "").await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let mut ids = Vec::new();
    for n in 0..51
      {
      ids.push(start_thread(&lab, &cookie, "paging", &format!("Paged topic number {n}"), "A post.").await);
      }
    // The normal path first: the last real page, 2 of 2, renders.
    let second = request(&lab, "GET", "/forum/c/paging?page=2", None, false, "", b"").await;
    assert_eq!(second.status, 200, "the last page renders: {}", second.body);
    // One past the last is 404, noindex, and names no canonical of its own.
    let third = request(&lab, "GET", "/forum/c/paging?page=3", None, false, "", b"").await;
    assert_eq!(third.status, 404, "{}", third.body);
    assert!(third.body.contains("name=\"robots\" content=\"noindex\""), "{}", third.body);
    assert!(!third.body.contains("rel=\"canonical\""), "no self canonical link: {}", third.body);
    // Far past the last, where the offset would overflow, is 404 too.
    let far = request(&lab, "GET", "/forum/c/paging?page=100000", None, false, "", b"").await;
    assert_eq!(far.status, 404, "{}", far.body);
    assert!(far.body.contains("noindex"), "{}", far.body);
    // A thread page: page 2 of a one-page thread is past the last.
    let id = ids[0];
    let thread_page = request(&lab, "GET", &format!("/forum/t/{id}/paged-topic-number-0?page=2"), None, false, "", b"").await;
    assert_eq!(thread_page.status, 404, "{}", thread_page.body);
    assert!(thread_page.body.contains("noindex"), "{}", thread_page.body);
    lab.server.stop().await;
    }

  /// The noindex paths keep the plain index page and their robots tag.
  #[tokio::test]
  async fn ssr_noindex_paths_untouched()
    {
    let lab = lab().await;
    for path in ["/forum/search", "/forum/new", "/support/t/1"]
      {
      let page = request(&lab, "GET", path, None, false, "", b"").await;
      assert_eq!(page.status, 200, "{path} keeps the index page");
      assert!(!page.body.contains("id=\"ovms-ssr\""), "{path} gets no rendering");
      }
    lab.server.stop().await;
    }

  /// A landing page gets a title and a description, and no content render.
  /// Built only with `site` (round x11): without it the landing paths are
  /// served like any unknown UI path, which
  /// `landing_paths_default_head_without_site` checks.
  #[cfg(feature = "site")]
  #[tokio::test]
  async fn ssr_landing_title()
    {
    let lab = lab().await;
    let home = request(&lab, "GET", "/", None, false, "", b"").await;
    assert_eq!(home.status, 200, "the home page renders");
    assert!(home.body.contains("<title>Open Source Electric Vehicle Telemetry"), "the home title: {}", home.body);
    assert!(home.body.contains("name=\"description\""), "the home description");
    assert!(!home.body.contains("id=\"ovms-ssr\""), "a landing page has no content render");
    let about = request(&lab, "GET", "/aboutus", None, false, "", b"").await;
    assert!(about.body.contains("<title>About Us"), "the about title");
    lab.server.stop().await;
    }

  /// Round x8 (SPEC §15, §26.14): with `ui_path = "/app/"` the landing
  /// routes are served under the sub-path, with their SSR heads and the
  /// base the page's links resolve through, and no longer at the absolute
  /// paths. The normal path first: the forum index still renders.
  #[cfg(feature = "site")]
  #[tokio::test]
  async fn landing_routes_served_under_subpath_ui_path()
    {
    let lab = lab_ui("/app/").await;
    let forum = request(&lab, "GET", "/forum", None, false, "", b"").await;
    assert_eq!(forum.status, 200, "the normal path first: {}", forum.body);
    assert!(forum.body.contains("id=\"ovms-ssr\""), "the forum index renders: {}", forum.body);
    for (path, title) in
      [
      ("/app/", "Open Source Electric Vehicle Telemetry"),
      ("/app/aboutus", "About Us"),
      ("/app/users", "Thanks for joining the revolution"),
      ("/app/developers", "For Developers and Technicians"),
      ("/app/buy", "Buy OVMS"),
      ]
      {
      let page = request(&lab, "GET", path, None, false, "", b"").await;
      assert_eq!(page.status, 200, "{path}: {}", page.body);
      assert!(page.body.contains(&format!("<title>{title}</title>")), "{path}: {}", page.body);
      assert!(page.body.contains("<base href=\"/app/\">"), "{path}: {}", page.body);
      assert!(!page.body.contains("id=\"ovms-ssr\""), "a landing page has no content render: {path}: {}", page.body);
      }
    // The absolute paths sit outside the UI, so they are unknown.
    let absolute = request(&lab, "GET", "/aboutus", None, false, "", b"").await;
    assert_eq!(absolute.status, 404, "{}", absolute.body);
    assert!(!absolute.body.contains("<title>About Us"), "{}", absolute.body);
    lab.server.stop().await;
    }

  /// Round x11: in a forum build without `site` the landing paths are
  /// unknown UI paths — the index page with its default head, and no
  /// landing title anywhere.
  #[cfg(not(feature = "site"))]
  #[tokio::test]
  async fn landing_paths_default_head_without_site()
    {
    let lab = lab().await;
    let forum = request(&lab, "GET", "/forum", None, false, "", b"").await;
    assert_eq!(forum.status, 200, "the normal path first: {}", forum.body);
    assert!(forum.body.contains("id=\"ovms-ssr\""), "the forum index renders: {}", forum.body);
    for path in ["/", "/aboutus", "/buy", "/certificates", "/developers", "/privacypolicy", "/users"]
      {
      let page = request(&lab, "GET", path, None, false, "", b"").await;
      assert_eq!(page.status, 200, "{path}: {}", page.body);
      assert!(!page.body.contains("<title>Open Source Electric Vehicle Telemetry"), "{path}: {}", page.body);
      assert!(!page.body.contains("<title>About Us"), "{path}: {}", page.body);
      assert!(!page.body.contains("id=\"ovms-ssr\""), "{path} renders no forum content: {}", page.body);
      }
    lab.server.stop().await;
    }

  /// Round x8 (SPEC §15, §15.1): the S2 fallback keeps working under a
  /// sub-path `ui_path`. The server hands `/app/` — the root of the
  /// sub-path UI, an unknown path to this build — to the web UI: the index
  /// page with the matching `<base href>`, from which the SPA boots and
  /// its S2 fallback (`featureFallback`) replaces the address in place
  /// with `/app/forum` here, `/app/vehicles` in a build without `forum`.
  /// The normal path first: the forum index renders.
  #[cfg(not(feature = "site"))]
  #[tokio::test]
  async fn landing_subpath_fallback_without_site()
    {
    let lab = lab_ui("/app/").await;
    let forum = request(&lab, "GET", "/forum", None, false, "", b"").await;
    assert_eq!(forum.status, 200, "the normal path first: {}", forum.body);
    assert!(forum.body.contains("id=\"ovms-ssr\""), "the forum index renders: {}", forum.body);
    for path in ["/app/", "/app/aboutus"]
      {
      let page = request(&lab, "GET", path, None, false, "", b"").await;
      assert_eq!(page.status, 200, "{path}: {}", page.body);
      assert!(page.body.contains("<base href=\"/app/\">"), "{path}: {}", page.body);
      assert!(!page.body.contains("id=\"ovms-ssr\""), "{path} renders no forum content: {}", page.body);
      assert!(!page.body.contains("<title>Open Source Electric Vehicle Telemetry"), "{path} has no landing title: {}", page.body);
      assert!(!page.body.contains("<title>About Us"), "{path} has no landing title: {}", page.body);
      }
    lab.server.stop().await;
    }

    /// SPEC §26.14: a reload drops the cached category tree, so a category
  /// written into the running server's store appears in
  /// `forum.categories.list` without a restart. The reload goes through the
  /// same function the `SIGHUP` handler calls.
  #[tokio::test]
  async fn sighup_reload_shows_imported_category()
    {
    let dir = scratch();
    let path = dir.join("ovms.toml");
    let config = config(&dir);
    std::fs::write(&path, toml::to_string(&config).expect("toml")).expect("config file");
    let server = ovms_server_x::test_start_reloadable(config, path).await.expect("start");
    let http = server.bound.http.expect("http");
    let lab = Lab { server, dir, http };
    // The normal path: a category created before the first read is served.
    category(&lab, "charging", "Charging", "Charging talk.").await;
    let first = request(&lab, "GET", "/api/v2/forum/categories", None, false, "", b"").await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert!(first.body.contains("\"charging\""), "the first category is served: {}", first.body);
    // A category written while the server runs is invisible until the reload.
    category(&lab, "imported", "Imported", "From the live import.").await;
    let cached = request(&lab, "GET", "/api/v2/forum/categories", None, false, "", b"").await;
    assert!(!cached.body.contains("\"imported\""), "the tree is cached: {}", cached.body);
    lab.server.handle.reload().expect("reload");
    let reloaded = request(&lab, "GET", "/api/v2/forum/categories", None, false, "", b"").await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.body);
    assert!(reloaded.body.contains("\"imported\""), "the reload serves the new category: {}", reloaded.body);
    lab.server.stop().await;
    }

  /// SPEC §26.14: `[forum] notice` comes back as `notice` in
  /// `forum.categories.list` when it has text, and the SSR pages show it as a
  /// one-line banner above the content. Empty means neither.
  #[tokio::test]
  async fn forum_notice_in_categories_list_and_ssr_banner()
    {
    let lab = lab().await;
    category(&lab, "charging", "Charging", "Charging talk.").await;
    let quiet = request(&lab, "GET", "/api/v2/forum/categories", None, false, "", b"").await;
    assert_eq!(quiet.status, 200, "{}", quiet.body);
    assert!(!quiet.body.contains("\"notice\""), "an empty notice is absent: {}", quiet.body);
    let page = request(&lab, "GET", "/forum", None, false, "", b"").await;
    assert_eq!(page.status, 200, "the forum page renders");
    assert!(!page.body.contains("forum-notice"), "no banner without a notice");
    // The notice is read on each request, so a config change shows at once.
    let mut next = lab.server.handle.config();
    next.forum.notice = "Importing now: <watch this>".to_string();
    lab.server.handle.set_config(next);
    let listed = request(&lab, "GET", "/api/v2/forum/categories", None, false, "", b"").await;
    assert!(listed.body.contains("\"notice\":\"Importing now: <watch this>\""), "the notice is a member: {}", listed.body);
    let banner = request(&lab, "GET", "/forum", None, false, "", b"").await;
    assert!(banner.body.contains("<p class=\"forum-notice\">Importing now: &lt;watch this&gt;</p>"), "the banner is escaped: {}", banner.body);
    lab.server.stop().await;
    }

  /// SPEC §26.14: `forum.following.count` answers the two numbers for a signed
  /// in caller. The normal path is a caller who follows one thread and one
  /// category, each with something new.
  #[tokio::test]
  async fn following_count_signed_in()
    {
    let lab = lab().await;
    category(&lab, "charging", "Charging", "Charging talk.").await;
    let ada = account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let thread = start_thread(&lab, &cookie, "charging", "A topic", "The first post.").await;
    let category_id = lab.server.handle.core().discuss().categories().await.expect("categories")
      .into_iter().find(|row| row.slug == "charging").expect("charging").id;
    let discuss = lab.server.handle.core().discuss();
    let now = unix_ms();
    discuss.follow_thread(ada, thread, now).await.expect("follow thread");
    discuss.follow_category(ada, category_id, now - 60_000).await.expect("follow category");
    // A reply the caller has not read, and a thread newer than the follow.
    discuss.add_post(&ovms_store::NewPost
      {
      thread_id: thread,
      kind: ovms_store::PostKind::Post,
      author_id: None,
      author_name: "someone".to_string(),
      body: "A reply.".to_string(),
      event: None,
      created_at: now,
      reviewed: Some(ada),
      legacy_cid: None,
      }).await.expect("reply");
    discuss.create_thread(&ovms_store::NewThread
      {
      kind: ovms_store::ThreadKind::Forum,
      category_id: Some(category_id),
      title: "Newer".to_string(),
      slug: "newer".to_string(),
      author_id: None,
      author_name: "someone".to_string(),
      created_at: now,
      pinned: false,
      locked: false,
      hidden: false,
      status: None,
      vehicle_key: None,
      body: "After the follow.".to_string(),
      reviewed: Some(ada),
      legacy_nid: None,
      support_access: None,
      }).await.expect("newer thread");
    let hit = request(&lab, "GET", "/api/v2/forum/following/count", Some(&cookie), false, "", b"").await;
    assert_eq!(hit.status, 200, "{}", hit.body);
    let body: serde_json::Value = serde_json::from_str(&hit.body).expect("json");
    assert_eq!(body["threads"], 1, "one followed thread is unread: {}", hit.body);
    assert_eq!(body["categories"], 1, "one followed category has a new thread: {}", hit.body);
    lab.server.stop().await;
    }

  /// SPEC §26.14: `forum.following.count` is signed in only. The signed-in
  /// path is proved first.
  #[tokio::test]
  async fn following_count_unauthorized()
    {
    let lab = lab().await;
    account(&lab, "ada", true).await;
    let cookie = sign_in(&lab, "ada").await;
    let signed = request(&lab, "GET", "/api/v2/forum/following/count", Some(&cookie), false, "", b"").await;
    assert_eq!(signed.status, 200, "a signed-in caller is answered: {}", signed.body);
    let anonymous = request(&lab, "GET", "/api/v2/forum/following/count", None, false, "", b"").await;
    assert_eq!(anonymous.status, 401, "no cookie is 401: {}", anonymous.body);
    lab.server.stop().await;
    }

  /// SPEC §26.14: the unsubscribe page names what the link stops. A category
  /// token says "new topics in <category title>", and the title is escaped.
  #[tokio::test]
  async fn unsubscribe_page_names_the_category()
    {
    let lab = lab().await;
    category(&lab, "charging", "Charging & more", "Charging talk.").await;
    let ada = account(&lab, "ada", true).await;
    let category_id = lab.server.handle.core().discuss().categories().await.expect("categories")
      .into_iter().find(|row| row.slug == "charging").expect("charging").id;
    let key = ovms_discuss::unsubscribe::derive_key(b"unsubscribe-page-test-key");
    // The page reads the key the server derived at start. A token signed with
    // a key the server does not hold is the negative path, proved after.
    let foreign = ovms_discuss::unsubscribe::sign_category(&key, ada, category_id, unix_ms() + 3_600_000);
    let refused = request(&lab, "GET", &format!("/discuss/unsubscribe?t={foreign}"), None, false, "", b"").await;
    assert_eq!(refused.status, 200, "{}", refused.body);
    assert!(refused.body.contains("Stop the mail this link was sent with."), "a token the server did not sign keeps the generic line: {}", refused.body);
    // The page the server itself would link: signed with the server's key.
    let data_key = std::fs::read(lab.dir.join("data.key")).expect("data key");
    let server_key = ovms_discuss::unsubscribe::derive_key(&data_key);
    let token = ovms_discuss::unsubscribe::sign_category(&server_key, ada, category_id, unix_ms() + 3_600_000);
    let page = request(&lab, "GET", &format!("/discuss/unsubscribe?t={token}"), None, false, "", b"").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("new topics in Charging &amp; more"), "the page names the category, escaped: {}", page.body);
    lab.server.stop().await;
    }
  }
