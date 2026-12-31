// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The deleted-content purge through the server (stage 8 round x8, owner
//! decisions 2026-12-22). The store-level rules are proven in
//! `ovms-store/tests/discuss.rs`; here the `[limits] deleted_content_days`
//! key, its `0` = off rule and the §26.8 file deletion are proven against
//! the running server.

#[cfg(feature = "forum")]
mod purge
  {
  use std::path::
    {
    Path,
    PathBuf,
    };
  use std::sync::atomic::
    {
    AtomicU64,
    Ordering,
    };

  use ovms_server_x::
    {
    test_start,
    Config,
    Running,
    };
  use ovms_store::
    {
    unix_ms,
    NewAttachment,
    NewPost,
    NewThread,
    NewUser,
    PostKind,
    ThreadKind,
    };

  /// A fresh scratch directory for one test.
  fn scratch() -> PathBuf
    {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("ovms-forum-purge-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
    }

  fn config(dir: &Path) -> Config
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
    // The purge starts disabled; each test turns it on when it is due.
    config.limits.deleted_content_days = 0;
    config.mail.transport = ovms_server_x::MailTransport::Sink;
    config.mail.from = "OVMS <ovms@ovms.test>".to_string();
    config.auth.email_verification = ovms_server_x::EmailVerification::Off;
    config.http.public_url = "http://127.0.0.1".to_string();
    config
    }

  const DAY_MS: i64 = 24 * 60 * 60 * 1000;

  struct Lab
    {
    server: Running,
    dir: PathBuf,
    }

  /// A running forum server on a scratch directory; the purge is left
  /// disabled so each test enables it when it is due.
  async fn lab() -> Lab
    {
    let dir = scratch();
    let server = test_start(config(&dir)).await.expect("start");
    Lab
      {
      server,
      dir,
      }
    }

  /// Creates a verified user with an email and returns its id.
  async fn account(lab: &Lab, name: &str) -> i64
    {
    lab.server.handle.kernel().registry().create_user(&NewUser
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
      }).await.expect("user").id
    }

  /// A 64-hex digest from a byte, the way the store tests name theirs.
  fn sha(byte: u8) -> String
    {
    format!("{byte:064x}")
    }

  /// A forum thread with one reply, the reply edited once (one revision)
  /// and soft-deleted `age_days` ago. The reply carries the `.log`
  /// attachment `digest`, stored on disk under the §26.8 layout.
  async fn deleted_reply_with_log(lab: &Lab, author: i64, age_days: i64, digest: &str) -> i64
    {
    let discuss = lab.server.handle.core().discuss();
    let thread = discuss.create_thread(&NewThread
      {
      kind: ThreadKind::Forum,
      category_id: None,
      title: format!("purge me {}", &digest[..8]),
      slug: format!("purge-me-{}", &digest[..8]),
      author_id: Some(author),
      author_name: "alice".to_string(),
      created_at: unix_ms() - 60 * DAY_MS,
      pinned: false,
      locked: false,
      hidden: false,
      status: None,
      vehicle_key: None,
      body: "the first post\r\nwith café text".to_string(),
      reviewed: None,
      legacy_nid: None,
      support_access: None,
      }).await.expect("thread");
    let post = discuss.add_post(&NewPost
      {
      thread_id: thread.id,
      kind: PostKind::Post,
      author_id: Some(author),
      author_name: "alice".to_string(),
      body: "the reply\r\nwith the log attached".to_string(),
      event: None,
      created_at: unix_ms() - 59 * DAY_MS,
      reviewed: None,
      legacy_cid: None,
      }).await.expect("post");
    discuss.edit_post_checked(post.id, "the edited reply\r\nstill café", author, "alice", unix_ms() - 58 * DAY_MS, false, &[], author, 50).await.expect("edit");
    discuss.add_attachment(&NewAttachment
      {
      uploader_id: Some(author),
      thread_id: Some(thread.id),
      post_id: Some(post.id),
      sha256: digest.to_string(),
      kind: "file".to_string(),
      content_type: "text/plain".to_string(),
      size: 42,
      name: "session.log".to_string(),
      width: None,
      height: None,
      created_at: unix_ms() - 59 * DAY_MS,
      }).await.expect("attachment");
    discuss.delete_post(post.id, author, unix_ms() - age_days * DAY_MS).await.expect("delete");
    // The file is on disk, the way an upload leaves it (§26.8).
    let bucket = lab.dir.join("files").join(&digest[..2]);
    std::fs::create_dir_all(&bucket).expect("bucket");
    std::fs::write(bucket.join(digest), b"session log bytes\r\n").expect("file");
    post.id
    }

  /// Owner decision 2026-12-22 (Q1 = C): `deleted_content_days = 0`
  /// disables the purge. A tombstone long past any window stays whole
  /// while the key is 0; the same sweep purges it once the key is 30, so
  /// the fixture is proven due either way.
  #[tokio::test]
  async fn purge_sweep_disabled_at_zero()
    {
    let lab = lab().await;
    let author = account(&lab, "alice").await;
    let post = deleted_reply_with_log(&lab, author, 40, &sha(1)).await;
    let discuss = lab.server.handle.core().discuss();
    // The normal path ran: the tombstone is due (deleted 40 days ago) and
    // still carries its body, its revision and its attachment.
    let due = discuss.post(post).await.expect("read").expect("tombstone");
    assert!(due.deleted_at.is_some());
    assert_eq!(due.body, "the edited reply\r\nstill café");
    assert_eq!(discuss.revision_count(post).await.expect("count"), 1);
    assert_eq!(discuss.post_attachments(post).await.expect("attachments").len(), 1);
    // With the key at 0 the pass removes nothing.
    let purged = lab.server.handle.sweep_deleted_content(unix_ms()).await;
    assert_eq!(purged, ovms_store::PurgedContent::default());
    let kept = discuss.post(post).await.expect("read").expect("tombstone");
    assert_eq!(kept.body, "the edited reply\r\nstill café", "the body survives a disabled purge");
    assert_eq!(discuss.revision_count(post).await.expect("count"), 1);
    assert_eq!(discuss.post_attachments(post).await.expect("attachments").len(), 1);
    // The default window of 30 days purges it, so the 0 above was the
    // disabling cause, not a stale fixture.
    let mut config = lab.server.handle.config();
    config.limits.deleted_content_days = 30;
    lab.server.handle.set_config(config);
    let purged = lab.server.handle.sweep_deleted_content(unix_ms()).await;
    // The server runs the same pass by itself after its start. On a slow
    // machine that one can come first, and this one then finds nothing.
    assert!(purged.posts <= 1, "one post is due: {}", purged.posts);
    let emptied = discuss.post(post).await.expect("read").expect("tombstone");
    assert_eq!(emptied.body, "", "the body is gone after the enabled purge");
    assert!(emptied.deleted_at.is_some(), "the tombstone stays");
    assert_eq!(discuss.revision_count(post).await.expect("count"), 0);
    assert!(discuss.post_attachments(post).await.expect("attachments").is_empty());
    }

  /// Owner decision 2026-12-22 (Q1 = C) with §26.8: the file whose last
  /// attachment row went with the purge is deleted from disk; a tombstone
  /// younger than the window keeps its body, its attachment and its file.
  #[tokio::test]
  async fn purge_sweep_removes_last_attachment_file()
    {
    let lab = lab().await;
    let author = account(&lab, "alice").await;
    let old_digest = sha(2);
    let fresh_digest = sha(3);
    let old_post = deleted_reply_with_log(&lab, author, 40, &old_digest).await;
    let fresh_post = deleted_reply_with_log(&lab, author, 5, &fresh_digest).await;    let discuss = lab.server.handle.core().discuss();
    let path_of = |digest: &str| lab.dir.join("files").join(&digest[..2]).join(digest);
    // The normal path ran: both files are on disk.
    assert!(path_of(&old_digest).is_file(), "the old log file exists before the sweep");
    assert!(path_of(&fresh_digest).is_file(), "the fresh log file exists before the sweep");
    let mut config = lab.server.handle.config();
    config.limits.deleted_content_days = 30;
    lab.server.handle.set_config(config);
    let purged = lab.server.handle.sweep_deleted_content(unix_ms()).await;
    // The server's own first pass can come before this one, so the result is
    // checked, not which pass did it. That pass deletes the file after the row.
    assert!(purged.posts <= 1, "only the 40-day-old tombstone is due: {}", purged.posts);
    let emptied = discuss.post(old_post).await.expect("read").expect("tombstone");
    assert_eq!(emptied.body, "", "the old post is purged");
    assert!(discuss.post_attachments(old_post).await.expect("attachments").is_empty(), "the old file lost its last attachment row");
    for _ in 0..500
      {
      if !path_of(&old_digest).exists()
        {
        break;
        }
      tokio::time::sleep(std::time::Duration::from_millis(10)).await;
      }
    assert!(!path_of(&old_digest).exists(), "the purged post's file is gone from disk");
    // The young tombstone keeps everything, file included.
    assert!(path_of(&fresh_digest).is_file(), "the fresh post's file stays");
    let fresh = discuss.post(fresh_post).await.expect("read").expect("tombstone");
    assert_eq!(fresh.body, "the edited reply\r\nstill café");
    assert_eq!(discuss.post_attachments(fresh_post).await.expect("attachments").len(), 1);
    }
  }
