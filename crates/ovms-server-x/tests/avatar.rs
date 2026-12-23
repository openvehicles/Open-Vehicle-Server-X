// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The avatar proxy (SPEC §26.12, §30 D15, stage 7 round x5): the server
//! fetches the authors' Gravatar images and serves them at
//! `GET <ui_path>avatar/{user_id}` from a RAM cache. Each negative test
//! proves its normal path first. Tests never reach gravatar.com: the
//! fetcher is pointed at a local mock server
//! (`ovms_discuss::avatar::set_test_base_url`), the test-only base that is
//! not a config key. A default build has no forum routes, so these run
//! only with the `forum` feature.

#[cfg(feature = "forum")]
mod forum
  {
  use std::net::SocketAddr;
  use std::path::PathBuf;
  use std::sync::atomic::
    {
    AtomicUsize,
    Ordering,
    };
  use std::sync::Arc;

  use ovms_discuss::avatar;
  use ovms_server_x::
    {
    test_start,
    Config,
    Running,
    };
  use ovms_store::
    {
    unix_ms,
    NewUser,
    };

  const PASSWORD: &str = "avatar-pass-1";

  /// A fresh scratch directory for one test.
  fn scratch() -> PathBuf
    {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("ovms-avatar-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
    }

  /// Loopback HTTP on port 0, generous forum limits, mail sunk to disk.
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
    config.limits.forum_threads_per_hour = 1000;
    config.limits.new_account_posts_per_hour = 1000;
    config.limits.new_account_hours = 0;
    config.limits.hash_wait_seconds = 30;
    config.mail.transport = ovms_server_x::MailTransport::Sink;
    config.mail.from = "OVMS <ovms@ovms.test>".to_string();
    config.auth.email_verification = ovms_server_x::EmailVerification::Off;
    config.mail.sink_dir = dir.join("mail").display().to_string();
    config.http.public_url = "http://127.0.0.1".to_string();
    config
    }

  struct Lab
    {
    server: Running,
    /// Kept for the report of a failing test; the server reads it at start.
    #[allow(dead_code)]
    dir: PathBuf,
    http: SocketAddr,
    }

  /// A lab whose avatar fetcher talks to `mock` instead of gravatar.com.
  async fn lab_with(mock: &Mock, config_extra: impl FnOnce(&mut Config)) -> Lab
    {
    let dir = scratch();
    let mut config = config(&dir);
    config_extra(&mut config);
    avatar::set_test_base_url(&dir.display().to_string(), &mock.base_url());
    let server = test_start(config).await.expect("start");
    let http = server.bound.http.expect("http");
    Lab { server, dir, http }
    }

  /// Creates a verified user with an email and returns its id.
  async fn account(lab: &Lab, name: &str) -> i64
    {
    let user = lab.server.handle.kernel().registry().create_user(&NewUser
      {
      username: name.to_string(),
      email: Some(format!("{name}@example.test")),
      email_verified: true,
      password_hash: None,
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: unix_ms(),
      }).await.expect("user");
    lab.server.handle.auth().set_password(&user, PASSWORD, None, 0).await.expect("password");
    user.id
    }

  struct Hit
    {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    }

  /// One raw HTTP/1.1 call over a fresh connection, with the given
  /// session cookie, `Origin` and body headers.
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
    if !body.is_empty() || method == "POST" || method == "PATCH"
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
    stream.write_all(body).await.expect("body");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    let split = raw.windows(4).position(|window| window == b"\r\n\r\n").expect("head");
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let status = head.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
    let headers = head.lines().skip(1)
      .filter_map(|line| line.split_once(':'))
      .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
      .collect();
    Hit
      {
      status,
      headers,
      body: raw[split + 4..].to_vec(),
      }
    }

  /// The value of the header, `""` when it is absent.
  fn header<'a>(hit: &'a Hit, name: &str) -> &'a str
    {
    hit.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or("")
    }

  /// The body parsed as JSON, `null` when it is not JSON.
  fn json_of(hit: &Hit) -> serde_json::Value
    {
    serde_json::from_slice(&hit.body).unwrap_or(serde_json::Value::Null)
    }

  /// Signs in with a session cookie and returns the cookie value.
  async fn sign_in(lab: &Lab, name: &str) -> String
    {
    let hit = request(lab, "POST", "/api/v2/auth/login", None, true, "application/json",
      serde_json::json!({"username": name, "password": PASSWORD, "session": true}).to_string().as_bytes()).await;
    assert_eq!(hit.status, 200, "sign-in: {}", String::from_utf8_lossy(&hit.body));
    let cookie = header(&hit, "set-cookie");
    cookie.split(';').next().unwrap_or("").trim_start_matches("ovms_session=").to_string()
    }

  /// A top-level forum category.
  async fn category(lab: &Lab, slug: &str)
    {
    lab.server.handle.core().discuss().add_category(&ovms_store::NewCategory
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

  /// A thread with a multi-line CRLF Markdown body with non-ASCII text,
  /// started by `name`. Returns the thread id.
  async fn start_thread(lab: &Lab, cookie: &str, category: &str, title: &str, body: &str) -> i64
    {
    let hit = request(lab, "POST", "/api/v2/forum/threads", Some(cookie), true, "application/json",
      serde_json::json!({"category": category, "title": title, "body": body}).to_string().as_bytes()).await;
    assert_eq!(hit.status, 201, "a thread starts: {}", String::from_utf8_lossy(&hit.body));
    json_of(&hit).get("id").and_then(|id| id.as_i64()).expect("thread id")
    }

  /// A one-pixel PNG: a real image body with an image content type.
  const PNG: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52];

  /// The mock Gravatar server: one canned answer for every fetch, and the
  /// number of fetches so far. The answer can be swapped between phases.
  struct Mock
    {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    answer: Arc<std::sync::Mutex<Answer>>,
    }

  /// The canned answer the mock serves, swappable between phases.
  #[derive(Clone)]
  struct Answer
    {
    status: u16,
    content_type: String,
    body: Vec<u8>,
    }

  impl Mock
    {
    /// Binds a loopback listener that answers every request with the
    /// current `Answer`, counting the requests.
    async fn with(answer: Answer) -> Mock
      {
      let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
      let addr = listener.local_addr().expect("addr");
      let hits = Arc::new(AtomicUsize::new(0));
      let answer = Arc::new(std::sync::Mutex::new(answer));
      let (hits_task, answer_task) = (hits.clone(), answer.clone());
      tokio::spawn(async move
        {
        loop
          {
          let Ok((mut stream, _)) = listener.accept().await
            else
              {
              break;
              };
          let (hits, answer) = (hits_task.clone(), answer_task.clone());
          tokio::spawn(async move
            {
            use tokio::io::AsyncWriteExt;
            let mut buffer = [0u8; 2048];
            let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buffer).await;
            hits.fetch_add(1, Ordering::Relaxed);
            let answer = answer.lock().expect("mock answer").clone();
            let reason = match answer.status
              {
              200 => "OK",
              404 => "Not Found",
              _ => "Answer",
              };
            let head = format!("HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", answer.status, reason, answer.content_type, answer.body.len());
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&answer.body).await;
            });
          }
        });
      Mock
        {
        addr,
        hits,
        answer,
        }
      }

    /// A mock serving a PNG, the normal path.
    async fn image() -> Mock
      {
      Mock::with(Answer
        {
        status: 200,
        content_type: "image/png".to_string(),
        body: PNG.to_vec(),
        }).await
      }

    /// The base URL the test fetcher is pointed at.
    fn base_url(&self) -> String
      {
      format!("http://{}/avatar/", self.addr)
      }

    /// The number of fetches so far.
    fn hits(&self) -> usize
      {
      self.hits.load(Ordering::Relaxed)
      }

    /// Swaps the canned answer for the next phase.
    fn set_answer(&self, status: u16, content_type: &str, body: &[u8])
      {
      *self.answer.lock().expect("mock answer") = Answer
        {
        status,
        content_type: content_type.to_string(),
        body: body.to_vec(),
        };
      }
      }

  /// Whether the text carries a run of 64 hex characters: an email
  /// SHA-256 (SPEC §26.12, §30 D15: no hash may leave the server).
  fn has_hash(text: &str) -> bool
    {
    let bytes = text.as_bytes();
    (0..bytes.len().saturating_sub(63)).any(|start| bytes[start..start + 64].iter().all(|byte| byte.is_ascii_hexdigit()))
    }

  /// The avatar URL is local, and no gravatar.com URL and no email hash
  /// appears in any forum JSON answer, SSR page or feed (SPEC §26.12,
  /// §30 D15). The JSON, SSR and feed paths fetch nothing.
  #[tokio::test]
  async fn avatar_proxy_hides_hash()
    {
    let mock = Mock::image().await;
    let lab = lab_with(&mock, |_| {}).await;
    category(&lab, "general").await;
    let author = account(&lab, "avatar").await;
    let cookie = sign_in(&lab, "avatar").await;
    let thread = start_thread(&lab, &cookie, "general", "Avatar topic café", "First line.\r\n\r\nA **strong** second line — with é and ü.\r\n").await;

    // The normal path first: the route serves the image.
    let image = request(&lab, "GET", &format!("/avatar/{author}"), None, false, "", b"").await;
    assert_eq!(image.status, 200, "{}", String::from_utf8_lossy(&image.body));
    assert_eq!(header(&image, "content-type"), "image/png");
    assert_eq!(header(&image, "cache-control"), "public, max-age=3600");
    let fetched = mock.hits();

    // The JSON answers name the local URL only.
    let on = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), None, false, "", b"").await;
    assert_eq!(on.status, 200);
    let avatar = json_of(&on)["posts"]["items"][0]["author_avatar"].as_str().unwrap().to_string();
    assert_eq!(avatar, format!("/avatar/{author}"), "{}", String::from_utf8_lossy(&on.body));
    assert!(!on.body.windows(12).any(|window| window == b"gravatar.com"), "{}", String::from_utf8_lossy(&on.body));
    assert!(!has_hash(&String::from_utf8_lossy(&on.body)), "{}", String::from_utf8_lossy(&on.body));

    // The SSR page's #ovms-ssr block too.
    let page = request(&lab, "GET", &format!("/forum/t/{thread}"), None, false, "", b"").await;
    assert_eq!(page.status, 200);
    let text = String::from_utf8_lossy(&page.body).to_string();
    assert!(!text.contains("gravatar.com"), "{text}");
    assert!(!has_hash(&text), "{text}");
    let start = text.find("id=\"ovms-ssr\">").expect("the ssr element");
    let json = &text[start + "id=\"ovms-ssr\">".len()..];
    let end = json.find("</script>").expect("the block end");
    let ssr: serde_json::Value = serde_json::from_str(json[..end].trim()).expect("ssr json");
    let expected = format!("/avatar/{author}");
    assert_eq!(ssr["ops"]["forum.thread.get"]["result"]["posts"]["items"][0]["author_avatar"].as_str(), Some(expected.as_str()), "{ssr}");

    // The three feeds carry no URL and no hash.
    for path in ["/forum/rss.xml", "/forum/c/general/rss.xml", &format!("/forum/t/{thread}/rss.xml")]
      {
      let feed = request(&lab, "GET", path, None, false, "", b"").await;
      assert_eq!(feed.status, 200, "{path}");
      let text = String::from_utf8_lossy(&feed.body).to_string();
      assert!(!text.contains("gravatar.com"), "{path}: {text}");
      assert!(!has_hash(&text), "{path}: {text}");
      }

    // Nothing above fetched anything: only the avatar route does.
    assert_eq!(mock.hits(), fetched);
    lab.server.stop().await;
    }

  /// The second request within the TTL reads the cache; the entry cap
  /// evicts the least recently used answer (SPEC §26.12, §30 D15). The
  /// lab is built with `gravatar_cache_entries = 1`.
  #[tokio::test]
  async fn avatar_cache_ttl_and_cap()
    {
    let mock = Mock::image().await;
    let lab = lab_with(&mock, |config|
      {
      config.forum.gravatar_cache_entries = 1;
      }).await;
    category(&lab, "general").await;
    let first = account(&lab, "first").await;
    let second = account(&lab, "second").await;
    let cookie = sign_in(&lab, "first").await;
    let thread = start_thread(&lab, &cookie, "general", "Cache topic", "The cache holds one entry.").await;
    // The second author posts a reply, so it counts as a forum author too.
    let other = sign_in(&lab, "second").await;
    let replied = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&other), true, "application/json",
      serde_json::json!({"body": "A reply, so the second author is a forum author."}).to_string().as_bytes()).await;
    assert_eq!(replied.status, 201, "a reply lands: {}", String::from_utf8_lossy(&replied.body));

    // The normal path first: two avatars of a thread are both served.
    let hit = request(&lab, "GET", &format!("/avatar/{first}"), None, false, "", b"").await;
    assert_eq!(hit.status, 200);
    assert_eq!(mock.hits(), 1, "the first avatar is fetched");
    let hit = request(&lab, "GET", &format!("/avatar/{second}"), None, false, "", b"").await;
    assert_eq!(hit.status, 200);
    assert_eq!(mock.hits(), 2, "the second avatar is fetched");

    // Within the TTL, the last answer comes from the cache.
    let hit = request(&lab, "GET", &format!("/avatar/{second}"), None, false, "", b"").await;
    assert_eq!(hit.status, 200);
    assert_eq!(mock.hits(), 2, "the second request reads the cache");

    // The entry cap of 1 evicted the first avatar, so it is fetched again.
    let hit = request(&lab, "GET", &format!("/avatar/{first}"), None, false, "", b"").await;
    assert_eq!(hit.status, 200);
    assert_eq!(mock.hits(), 3, "the evicted avatar is fetched again");
    lab.server.stop().await;
    }

  /// A Gravatar 404 ("no avatar", `d=404`) is cached: one fetch for any
  /// number of requests (SPEC §26.12, §30 D15).
  #[tokio::test]
  async fn avatar_404_cached()
    {
    let mock = Mock::image().await;
    let lab = lab_with(&mock, |_| {}).await;
    category(&lab, "general").await;
    let with = account(&lab, "with").await;
    let without = account(&lab, "without").await;
    let cookie = sign_in(&lab, "with").await;
    let thread = start_thread(&lab, &cookie, "general", "No avatar topic", "One author has a Gravatar, one has not.").await;
    let other = sign_in(&lab, "without").await;
    let replied = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&other), true, "application/json",
      serde_json::json!({"body": "A reply, so the second author is a forum author."}).to_string().as_bytes()).await;
    assert_eq!(replied.status, 201, "a reply lands: {}", String::from_utf8_lossy(&replied.body));

    // The normal path first: an image is served.
    let hit = request(&lab, "GET", &format!("/avatar/{with}"), None, false, "", b"").await;
    assert_eq!(hit.status, 200);
    assert_eq!(mock.hits(), 1);

    // Gravatar answers 404 for the other author: the route answers 404 too.
    mock.set_answer(404, "text/html", b"no avatar");
    let hit = request(&lab, "GET", &format!("/avatar/{without}"), None, false, "", b"").await;
    assert_eq!(hit.status, 404, "{}", String::from_utf8_lossy(&hit.body));
    assert_eq!(mock.hits(), 2, "the 404 was fetched");

    // The second request reads the cached "no avatar".
    let hit = request(&lab, "GET", &format!("/avatar/{without}"), None, false, "", b"").await;
    assert_eq!(hit.status, 404);
    assert_eq!(mock.hits(), 2, "the cached 404 is not fetched again");
    lab.server.stop().await;
    }

  /// `[forum] gravatar = false`: `author_avatar` is null everywhere and
  /// the route answers 404 without a fetch (SPEC §26.12, §30 D15).
  #[tokio::test]
  async fn gravatar_off_no_field_no_fetch()
    {
    let mock = Mock::image().await;
    let lab = lab_with(&mock, |config|
      {
      config.forum.gravatar = false;
      }).await;
    category(&lab, "general").await;
    let author = account(&lab, "author").await;
    let cookie = sign_in(&lab, "author").await;
    let thread = start_thread(&lab, &cookie, "general", "Off topic", "The feature is off.").await;
    let on = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), None, false, "", b"").await;
    assert_eq!(on.status, 200, "the normal path serves the thread: {}", String::from_utf8_lossy(&on.body));
    assert!(json_of(&on)["posts"]["items"][0]["author_avatar"].is_null(), "{}", String::from_utf8_lossy(&on.body));
    let hit = request(&lab, "GET", &format!("/avatar/{author}"), None, false, "", b"").await;
    assert_eq!(hit.status, 404);
    assert_eq!(mock.hits(), 0, "no fetch happens");
    lab.server.stop().await;
    }

  /// An unknown user and a user who never wrote a forum post answer 404
  /// without a fetch (SPEC §26.12, §30 D15).
  #[tokio::test]
  async fn avatar_unknown_or_non_author_404_no_fetch()
    {
    let mock = Mock::image().await;
    let lab = lab_with(&mock, |_| {}).await;
    category(&lab, "general").await;
    let author = account(&lab, "author").await;
    let bystander = account(&lab, "bystander").await;
    let cookie = sign_in(&lab, "author").await;
    let thread = start_thread(&lab, &cookie, "general", "Authors only topic", "Only the author has an avatar.").await;

    // The normal path first: the author's avatar is served.
    let hit = request(&lab, "GET", &format!("/avatar/{author}"), None, false, "", b"").await;
    assert_eq!(hit.status, 200);
    assert_eq!(mock.hits(), 1, "the author's avatar was fetched");

    // An unknown user id.
    let hit = request(&lab, "GET", "/avatar/999999", None, false, "", b"").await;
    assert_eq!(hit.status, 404);
    // A user with an account and an email who never wrote a forum post.
    let hit = request(&lab, "GET", &format!("/avatar/{bystander}"), None, false, "", b"").await;
    assert_eq!(hit.status, 404);
    // The reader's own id does not matter; the thread exists.
    let page = request(&lab, "GET", &format!("/api/v2/forum/threads/{thread}"), None, false, "", b"").await;
    assert_eq!(page.status, 200);
    assert_eq!(mock.hits(), 1, "no fetch happens for an unseen user");
    lab.server.stop().await;
    }

  /// An answer that is not one of the four image types is treated as no
  /// avatar and cached (SPEC §26.12, §30 D15).
  #[tokio::test]
  async fn avatar_non_image_content_type_refused()
    {
    let mock = Mock::image().await;
    let lab = lab_with(&mock, |_| {}).await;
    category(&lab, "general").await;
    let with = account(&lab, "with").await;
    let other = account(&lab, "other").await;
    let cookie = sign_in(&lab, "with").await;
    let thread = start_thread(&lab, &cookie, "general", "Wrong type topic", "One author has an image, one gets HTML.").await;
    let other_cookie = sign_in(&lab, "other").await;
    let replied = request(&lab, "POST", &format!("/api/v2/forum/threads/{thread}/posts"), Some(&other_cookie), true, "application/json",
      serde_json::json!({"body": "A reply, so the second author is a forum author."}).to_string().as_bytes()).await;
    assert_eq!(replied.status, 201, "a reply lands: {}", String::from_utf8_lossy(&replied.body));

    // The normal path first: a PNG is served.
    let hit = request(&lab, "GET", &format!("/avatar/{with}"), None, false, "", b"").await;
    assert_eq!(hit.status, 200);
    assert_eq!(header(&hit, "content-type"), "image/png");
    assert_eq!(mock.hits(), 1);

    // An HTML error page (text/html) is no avatar.
    mock.set_answer(200, "text/html; charset=utf-8", b"<html><body>not an image</body></html>");
    let hit = request(&lab, "GET", &format!("/avatar/{other}"), None, false, "", b"").await;
    assert_eq!(hit.status, 404);
    assert_eq!(mock.hits(), 2, "the wrong type was fetched");

    // The refusal is cached.
    let hit = request(&lab, "GET", &format!("/avatar/{other}"), None, false, "", b"").await;
    assert_eq!(hit.status, 404);
    assert_eq!(mock.hits(), 2, "the cached refusal is not fetched again");
    lab.server.stop().await;
    }
  }
