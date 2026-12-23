// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

#![cfg(feature = "forum")]
//! Integration tests for `import-drupal-forum` (SPEC §26.11). The source is
//! a throwaway MariaDB loaded with the Drupal 7 forum tables and a handful
//! of made-up rows; the target is a SQLite CoreStore in a scratch
//! directory. Without a MariaDB the tests skip, like the `import-perl`
//! suite; with `OVMS_TEST_MYSQL_REQUIRED=1` a missing target is a failure.
//! Every row is invented. No real data, and no password, is printed.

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

use base64::Engine as _;
use ovms_server_x::import_drupal_forum::
  {
  parse_import_args,
  ImportArgs,
  };
use ovms_store::
  {
  CoreStore,
  DiscussStore,
  Engine,
  NewUser,
  };

/// A 1x1 red PNG, so the embedded-image path decodes a real image.
const PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A fresh scratch directory under the system temp dir, named with `label`.
fn scratch(label: &str) -> PathBuf
  {
  let dir = std::env::temp_dir().join(format!("ovms-dfi-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
  std::fs::create_dir_all(&dir).unwrap();
  dir
  }

/// Writes the importer's `--config`: a data directory and defaults.
fn config_toml(dir: &Path) -> PathBuf
  {
  let path = dir.join("import.toml");
  let data_dir = dir.display().to_string().replace('\\', "/");
  std::fs::write(&path, format!("[server]\ndata_dir = \"{data_dir}\"\n")).expect("config toml");
  path
  }

/// The importer's per-entity `created=`/`kept=`/`skipped=` counters, parsed
/// out of the report text.
struct Report
  {
  counts: std::collections::HashMap<String, (u64, u64, u64)>,
  }

/// Parses the importer's report text into per-entity counters.
fn report(text: &str) -> Report
  {
  let mut counts = std::collections::HashMap::new();
  let mut lines = Vec::new();
  for line in text.lines()
    {
    let Some((name, rest)) = line.split_once(':')
    else
      {
      lines.push(line.to_string());
      continue;
      };
    if rest.contains("created=")
      {
      let mut created = 0;
      let mut kept = 0;
      let mut skipped = 0;
      for part in rest.split_whitespace()
        {
        let Some((key, value)) = part.split_once('=')
        else
          {
          continue;
          };
        let value = value.parse().unwrap_or(0);
        match key
          {
          "created" => created = value,
          "kept" => kept = value,
          "skipped" => skipped = value,
          _ => {}
          }
        }
      counts.insert(name.to_string(), (created, kept, skipped));
      }
    else
      {
      lines.push(line.to_string());
      }
    }
  let _ = lines;
  Report { counts }
  }

/// Runs the importer and returns its exit code and report text.
async fn run_import(args: &ImportArgs) -> (u8, String)
  {
  let mut out = Vec::new();
  let code = ovms_server_x::import_drupal_forum::run(args, &mut out).await;
  (code, String::from_utf8(out).expect("report is utf8"))
  }

/// The `ImportArgs` for one run against `target`'s `database`, writing
/// `redirects`.
fn args_for(config: &Path, target: &MysqlTarget, database: &str, redirects: &Path, dry_run: bool) -> ImportArgs
  {
  ImportArgs
    {
    config: config.to_path_buf(),
    from: format!("mysql://{}@{}:{}/{}", target.user, target.host, target.port, database),
    password_file: PathBuf::from(&target.password_file),
    redirects: redirects.to_path_buf(),
    files: None,
    dry_run,
    live: false,
    pid_file: None,
    live_gate: None,
    }
  }

/// The core and discuss stores of an already-imported scratch directory.
async fn open_store(dir: &Path) -> (CoreStore, DiscussStore)
  {
  let url = format!("sqlite:{}", dir.join("ovms.db").display());
  let core = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("core store").0;
  let discuss = DiscussStore::connect(Engine::Sqlite, &url, "").await.expect("discuss store").0;
  (core, discuss)
  }

/// SPEC §26.11: the whole import. Nested categories and a container, a
/// sticky thread and a locked one, an unpublished node, every body format,
/// a kept `/sites/default/files` image, a decoded `data:image/png`, a broken
/// data URI, a comment reply, an author with no account, `uid` 0, and a
/// body over 1 MiB. Then a second run, which creates nothing.
#[tokio::test]
async fn import_drupal_forum_imports_categories_threads_posts_and_is_idempotent()
  {
  let Some(target) = mysql_target()
  else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-drupal-forum: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  let dir = scratch("full");
  let (code, text, redirects) = load_and_run(&target, &dir, false).await;
  assert_eq!(code, 0, "{text}");
  let summary = report(&text);
  // 3 categories (one a container) plus the Forums group the import adds
  // over the top-level forums (SPEC §26.11 "Top-level forums").
  assert_eq!(summary.counts["categories"], (4, 0, 0), "{text}");
  // 6 published nodes of 7: the unpublished one is skipped.
  assert_eq!(summary.counts["threads"], (6, 0, 1), "{text}");
  // 6 node bodies plus 3 published comments. The unpublished node skips
  // its body too, and one comment is unpublished.
  assert_eq!(summary.counts["posts"].0, 9, "{text}");
  assert_eq!(summary.counts["attachments"], (1, 0, 0), "{text}");
  assert!(text.contains("unpublished"), "{text}");
  assert!(text.contains("author_unmapped"), "{text}");
  assert!(text.contains("image_dropped"), "{text}");
  assert!(text.contains("body_large"), "{text}");
  assert!(text.contains("body_empty"), "{text}");

  let (core, discuss) = open_store(&dir).await;
  let categories = discuss.categories().await.expect("categories");
  assert_eq!(categories.len(), 4, "the three terms and the Forums group");
  let group = categories.iter().find(|category| category.slug == "forums").expect("the Forums group");
  assert_eq!(group.title, "Forums");
  assert_eq!(group.legacy_tid, None, "the group has no Drupal term");
  assert!(group.description.is_empty());
  let container = categories.iter().find(|category| category.legacy_tid == Some(3)).expect("container");
  assert!(container.parent_id.is_none(), "a container stays a top category");
  let child = categories.iter().find(|category| category.legacy_tid == Some(2)).expect("child");
  let parent = categories.iter().find(|category| category.legacy_tid == Some(1)).expect("parent");
  assert_eq!(parent.parent_id, Some(group.id), "a top-level forum sits under Forums");
  assert_eq!(child.parent_id, Some(parent.id), "the tree under it is kept");
  assert!(group.position < parent.position, "the group comes before every top-level term");

  let threads = discuss.legacy_threads().await.expect("threads");
  assert_eq!(threads.len(), 6, "the unpublished node is not imported");
  let sticky = threads.iter().find(|thread| thread.0 == 11).expect("sticky");
  let sticky_row = discuss.thread(sticky.1).await.expect("row").expect("row");
  assert!(sticky_row.pinned, "sticky becomes pinned");
  assert!(!sticky_row.locked);
  let locked = threads.iter().find(|thread| thread.0 == 12).expect("locked");
  let locked_row = discuss.thread(locked.1).await.expect("row").expect("row");
  assert!(locked_row.locked, "closed comments become locked");
  assert_eq!(locked_row.created_at, 1_700_000_000_000, "unix seconds become milliseconds");

  let posts = discuss.posts(sticky.1, 1, 50).await.expect("posts");
  let body = &posts[0].body;
  assert!(body.contains("# Heading"), "a heading becomes Markdown: {body}");
  assert!(body.contains("*   one"), "a list becomes Markdown: {body}");
  assert!(body.contains("[a link](https://example.test)"), "a link is kept: {body}");
  assert!(body.contains("](/sites/default/files/x.png)"), "a files image is kept: {body}");
  assert!(body.contains('|'), "a table becomes a Markdown table: {body}");
  assert!(!body.contains("data:"), "no data URI reaches a stored body: {body}");
  assert!(body.contains("attachment:"), "the decoded image points at its attachment: {body}");
  let attachment_id: i64 = body.split("attachment:").nth(1).unwrap().split(')').next().unwrap().parse().unwrap();
  let attachment = discuss.attachment(attachment_id).await.expect("attachment").expect("row");
  assert_eq!(attachment.kind, "image");
  assert_eq!(attachment.content_type, "image/png");
  assert_eq!(attachment.post_id, Some(posts[0].id));
  assert!(attachment.uploader_id.is_some(), "the uploader is the post's author");
  let stored = dir.join("files").join(&attachment.sha256[..2]).join(&attachment.sha256);
  assert!(stored.is_file(), "the image bytes are stored");

  let plain = discuss.posts(threads.iter().find(|thread| thread.0 == 13).unwrap().1, 1, 50).await.expect("posts");
  assert!(plain[0].body.contains("\\*stars\\*"), "plain_text is escaped: {}", plain[0].body);
  assert!(plain[0].reviewed_at.is_some(), "an imported post is created reviewed");

  let replied = threads.iter().find(|thread| thread.0 == 14).unwrap();
  let replies = discuss.posts(replied.1, 1, 50).await.expect("posts");
  assert_eq!(replies.len(), 4, "the node body and three comments");
  let reply = replies.iter().find(|post| post.legacy_cid == Some(103)).expect("the reply");
  assert!(reply.body.starts_with("> "), "a reply that skips a comment opens with a quote: {}", reply.body);
  let quoted = replies.iter().find(|post| post.legacy_cid == Some(101)).expect("the quoted comment");
  assert!(reply.body.contains(&format!("/forum/p/{}", quoted.id)), "the quote links the permalink");
  let unmapped = replies.iter().find(|post| post.legacy_cid == Some(102)).expect("the unmapped author");
  assert_eq!(unmapped.author_id, None, "an author with no account has no id");
  assert_eq!(unmapped.author_name, "stranger");
  assert_eq!(reply.author_name, "Anonymous", "uid 0 is Anonymous");

  let large = discuss.posts(threads.iter().find(|thread| thread.0 == 16).unwrap().1, 1, 50).await.expect("posts");
  assert!(large[0].body.len() > 1024 * 1024, "a body over 1 MiB is imported as it is");

  let owner = core.get_user_by_username("owner").await.expect("owner");
  assert_eq!(sticky_row.author_id, Some(owner.id), "the author resolves by canonical username");

  let map = std::fs::read_to_string(&redirects).expect("redirects");
  assert!(map.contains(&format!("/node/11 /forum/t/{}/{}", sticky.1, sticky.2)), "{map}");
  assert!(map.contains(&format!("/forum/1 /forum/c/{}", parent.slug)), "{map}");
  assert!(map.contains("/comment/101 /forum/p/"), "{map}");
  assert!(!map.contains("/node/17"), "an unpublished node has no redirect");

  // A second run creates nothing and changes nothing.
  let second = std::fs::read_to_string(dir.join("second-run")).expect("second run");
  let (code, text) = second.split_once('\n').unwrap();
  let code: u8 = code.parse().unwrap();
  assert_eq!(code, 0, "{text}");
  let again = report(text);
  assert_eq!(again.counts["categories"].0, 0, "a second run creates nothing: {text}");
  assert_eq!(again.counts["threads"].0, 0, "{text}");
  assert_eq!(again.counts["posts"].0, 0, "{text}");
  assert_eq!(again.counts["attachments"].0, 0, "{text}");
  assert!(again.counts["categories"].1 > 0, "the kept rows are counted: {text}");
  }

/// SPEC §26.11, dry run: it reads both databases, writes nothing, and prints
/// the same counts.
#[tokio::test]
async fn import_drupal_forum_dry_run_writes_nothing()
  {
  let Some(target) = mysql_target()
  else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-drupal-forum: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  let dir = scratch("dry");
  let (code, text, redirects) = load_and_run(&target, &dir, true).await;
  assert_eq!(code, 0, "{text}");
  let summary = report(&text);
  assert_eq!(summary.counts["categories"], (4, 0, 0), "{text}");
  assert_eq!(summary.counts["threads"], (6, 0, 1), "{text}");
  assert!(!dir.join("ovms.db").exists(), "a dry run writes no store");
  assert!(!redirects.exists(), "a dry run writes no redirect file");
  }

/// SPEC §26.11 "Threads" and "Last activity". A published forum node with no
/// `taxonomy_index` row is `not_listed` and becomes no thread. A node whose
/// only `taxonomy_index` row is a shadow in another forum is imported once,
/// in its current forum. `last_post_at` is the last imported comment's
/// `created`, and the node's `changed` when no comment was imported.
#[tokio::test]
async fn import_drupal_forum_lists_only_indexed_topics_and_sets_last_activity()
  {
  let Some(target) = mysql_target()
  else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-drupal-forum: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  let dir = scratch("listed");
  let admin = admin_pool(&target).await;
  let name = db_name();
  create_db(&admin, &name).await;
  let pool = db_pool(&target, &name).await;
  load_schema(&pool).await;
  let mut statements = seed();
  // 18 is published, has a body and a current forum, and no taxonomy_index
  // row: a half-saved submission. 19 was moved: its current forum is 2, and
  // the taxonomy_index row in forum 1 is the shadow Drupal leaves behind.
  // 20 has no comment, and was edited after it was created.
  statements.push("INSERT INTO node (nid, vid, type, title, uid, status, created, changed, comment) VALUES (18, 18, 'forum', 'Unlisted topic', 1, 1, 1700000000, 1700000000, 2)".into());
  statements.push("INSERT INTO forum (nid, vid, tid) VALUES (18, 18, 2)".into());
  statements.push("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 18, 18, 'und', 0, '<p>half saved</p>', 'filtered_html')".into());
  statements.push("INSERT INTO comment (cid, pid, nid, uid, created, status, thread, name) VALUES (105, 0, 18, 1, 1700000090, 1, '01/', NULL)".into());
  statements.push("INSERT INTO node (nid, vid, type, title, uid, status, created, changed, comment) VALUES (19, 19, 'forum', 'Moved topic', 1, 1, 1700000000, 1700000500, 2)".into());
  statements.push("INSERT INTO forum (nid, vid, tid) VALUES (19, 19, 2)".into());
  statements.push("INSERT INTO forum_index (nid, title, tid, sticky, created) VALUES (19, 'Moved topic', 2, 0, 1700000000)".into());
  statements.push("INSERT INTO taxonomy_index (nid, tid, sticky, created) VALUES (19, 1, 0, 1700000000)".into());
  statements.push("INSERT INTO field_data_taxonomy_forums (entity_type, bundle, deleted, entity_id, revision_id, language, delta, taxonomy_forums_tid) VALUES ('node', 'forum', 0, 19, 19, 'und', 0, 2)".into());
  statements.push("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 19, 19, 'und', 0, '<p>moved</p>', 'filtered_html')".into());
  statements.push("INSERT INTO comment (cid, pid, nid, uid, created, status, thread, name) VALUES (106, 0, 19, 1, 1700000100, 1, '01/', NULL)".into());
  statements.push("INSERT INTO comment (cid, pid, nid, uid, created, status, thread, name) VALUES (107, 0, 19, 1, 1700000200, 1, '02/', NULL)".into());
  statements.push("INSERT INTO field_data_comment_body (entity_type, bundle, deleted, entity_id, language, delta, comment_body_value, comment_body_format) VALUES ('comment', 'comment_node_forum', 0, 106, 'und', 0, '<p>earlier</p>', 'filtered_html')".into());
  statements.push("INSERT INTO field_data_comment_body (entity_type, bundle, deleted, entity_id, language, delta, comment_body_value, comment_body_format) VALUES ('comment', 'comment_node_forum', 0, 107, 'und', 0, '<p>later</p>', 'filtered_html')".into());
  statements.push("INSERT INTO node (nid, vid, type, title, uid, status, created, changed, comment) VALUES (20, 20, 'forum', 'Edited topic', 1, 1, 1700000000, 1700000900, 2)".into());
  statements.push("INSERT INTO node_revision (nid, vid, uid, title, timestamp, status, comment) VALUES (20, 20, 1, 'Edited topic', 1700000900, 1, 2)".into());
  statements.push("INSERT INTO forum (nid, vid, tid) VALUES (20, 20, 2)".into());
  statements.push("INSERT INTO taxonomy_index (nid, tid, sticky, created) VALUES (20, 2, 0, 1700000000)".into());
  statements.push("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 20, 20, 'und', 0, '<p>edited</p>', 'filtered_html')".into());
  for statement in statements
    {
    sqlx::query(&statement).execute(&pool).await.unwrap_or_else(|err| panic!("seed: {err}\n{statement}"));
    }
  pool.close().await;
  let url = format!("sqlite:{}", dir.join("ovms.db").display());
  let core = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("core").0;
  let owner = core.create_user(&NewUser
    {
    username: "owner".to_string(),
    email: Some("owner@example.com".to_string()),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: 1,
    }).await.expect("owner").id;
  core.close().await;
  let redirects = dir.join("redirects.txt");
  let args = args_for(&config_toml(&dir), &target, &name, &redirects, false);
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  assert!(text.contains("not_listed"), "the unlisted node is reported: {text}");
  let summary = report(&text);
  // The base fixture skips one unpublished node; this one adds the unlisted.
  assert_eq!(summary.counts["threads"].2, 2, "unpublished and not_listed are both skipped: {text}");
  let (_, discuss) = open_store(&dir).await;
  let threads = discuss.legacy_threads().await.expect("threads");
  assert!(threads.iter().all(|thread| thread.0 != 18), "an unlisted node becomes no thread");
  let moved: Vec<_> = threads.iter().filter(|thread| thread.0 == 19).collect();
  assert_eq!(moved.len(), 1, "a shadow is not a second thread");
  let moved_row = discuss.thread(moved[0].1).await.expect("row").expect("row");
  let charging = discuss.categories().await.expect("categories").into_iter().find(|category| category.legacy_tid == Some(2)).expect("the current forum");
  assert_eq!(moved_row.category_id, Some(charging.id), "the thread is in its current forum, not the shadow's");
  // The node was edited at 1700000500, but a comment was imported at
  // 1700000200, and the comment is what Drupal shows.
  assert_eq!(moved_row.last_post_at, 1_700_000_200_000, "last_post_at is the last imported comment");
  let edited = threads.iter().find(|thread| thread.0 == 20).expect("the edited topic");
  let edited_row = discuss.thread(edited.1).await.expect("row").expect("row");
  assert_eq!(edited_row.last_post_at, 1_700_000_900_000, "with no comment, last_post_at is the node's changed");
  // SPEC §26.11 "Edits": changed is more than 60 seconds after created, and
  // the editor is the current revision's mapped account.
  let edited_post = discuss.posts(edited_row.id, 1, 1).await.expect("posts").into_iter().next().expect("post");
  assert_eq!(edited_post.edited_at, Some(1_700_000_900_000), "edited_at is the node's changed");
  assert_eq!(edited_post.edited_by, Some(owner), "edited_by is the revision uid's account");
  drop_db(&admin, &name).await;
  admin.close().await;
  }

/// SPEC §26.11 "Drupal files". `--files <dir>` stores every referenced
/// `/sites/default/files/<path>` as an attachment of its post: an image three
/// ways (relative, absolute on www, a style derivative with `?itok=`) becomes
/// one attachment, a PDF link and an `.xls` link become `kind` `file`, and a
/// missing file and a `../` path stay as written and are reported
/// `file_missing`. `--redirects` maps each imported path. A second run creates
/// no attachment.
#[tokio::test]
async fn import_drupal_forum_files_become_attachments()
  {
  let Some(target) = mysql_target()
  else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-drupal-forum: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  let dir = scratch("files");
  let files = dir.join("drupal-files");
  let png = base64::engine::general_purpose::STANDARD.decode(PNG_BASE64).expect("png");
  std::fs::create_dir_all(files.join("pics")).unwrap();
  std::fs::write(files.join("pics/car.png"), &png).unwrap();
  std::fs::write(files.join("manual.pdf"), b"%PDF-1.4\n%fake\n").unwrap();
  std::fs::write(files.join("sheet.xls"), b"not really a spreadsheet").unwrap();
  let admin = admin_pool(&target).await;
  let name = db_name();
  create_db(&admin, &name).await;
  let pool = db_pool(&target, &name).await;
  load_schema(&pool).await;
  let mut statements = seed();
  // One topic whose body names every shape the import has to handle.
  let body = "<p><img src=\"/sites/default/files/pics/car.png\" alt=\"the car\"></p>\
    <p><img src=\"https://www.openvehicles.com/sites/default/files/pics/car.png\"></p>\
    <p><img src=\"/sites/default/files/styles/thumbnail/public/pics/car.png?itok=abc123\"></p>\
    <p><a href=\"/sites/default/files/manual.pdf\">the manual</a></p>\
    <p><a href=\"http://openvehicles.com/sites/default/files/sheet.xls\">the sheet</a></p>\
    <p><a href=\"/sites/default/files/gone.pdf\">missing</a></p>\
    <p><img src=\"/sites/default/files/../secret.png\"></p>";
  statements.push("INSERT INTO node (nid, vid, type, title, uid, status, created, changed, comment) VALUES (30, 30, 'forum', 'Files topic', 1, 1, 1700000000, 1700000000, 2)".into());
  statements.push("INSERT INTO forum (nid, vid, tid) VALUES (30, 30, 2)".into());
  statements.push("INSERT INTO taxonomy_index (nid, tid, sticky, created) VALUES (30, 2, 0, 1700000000)".into());
  statements.push(format!("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 30, 30, 'und', 0, '{body}', 'full_html')"));
  for statement in statements
    {
    sqlx::query(&statement).execute(&pool).await.unwrap_or_else(|err| panic!("seed: {err}\n{statement}"));
    }
  pool.close().await;
  let url = format!("sqlite:{}", dir.join("ovms.db").display());
  let core = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("core").0;
  core.create_user(&NewUser
    {
    username: "owner".to_string(),
    email: Some("owner@example.com".to_string()),
    email_verified: true,
    password_hash: None,
    must_change_password: false,
    disabled: false,
    is_admin: false,
    self_registered: false,
    registration_address: None,
    created_at: 1,
    }).await.expect("owner");
  let owner = core.get_user_by_username("owner").await.expect("owner").id;
  core.close().await;
  let redirects = dir.join("redirects.txt");
  let mut args = args_for(&config_toml(&dir), &target, &name, &redirects, false);
  args.files = Some(files);
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "{text}");
  let summary = report(&text);
  // The base fixture's one embedded image, plus this topic's PNG, PDF and
  // spreadsheet. The three PNG references are one attachment. Node 11's
  // kept files link has no file behind it, so it is reported missing too.
  assert_eq!(summary.counts["attachments"], (4, 0, 0), "{text}");
  assert_eq!(text.matches("file_missing").count(), 3, "node 11's link, the missing file and the ../ path: {text}");
  let (_, discuss) = open_store(&dir).await;
  let threads = discuss.legacy_threads().await.expect("threads");
  let files_thread = threads.iter().find(|thread| thread.0 == 30).expect("the files topic");
  let posts = discuss.posts(files_thread.1, 1, 50).await.expect("posts");
  let stored = &posts[0].body;
  assert!(!stored.contains("/sites/default/files/pics/"), "an imported image no longer points at Drupal: {stored}");
  assert!(!stored.contains("/sites/default/files/manual.pdf"), "an imported link no longer points at Drupal: {stored}");
  assert!(stored.contains("/sites/default/files/gone.pdf"), "a missing file stays as written: {stored}");
  assert!(stored.contains("../secret.png"), "a ../ path stays as written: {stored}");
  let image_refs: Vec<&str> = stored.split("attachment:").skip(1).collect();
  assert_eq!(image_refs.len(), 3, "three image references, one attachment: {stored}");
  let image_id: i64 = image_refs[0].split(|ch: char| !ch.is_ascii_digit()).next().unwrap().parse().unwrap();
  assert!(image_refs.iter().all(|reference| reference.starts_with(&image_id.to_string())), "the three references share one attachment: {stored}");
  let image = discuss.attachment(image_id).await.expect("attachment").expect("row");
  assert_eq!(image.kind, "image");
  assert_eq!(image.content_type, "image/png");
  assert_eq!(image.post_id, Some(posts[0].id));
  assert_eq!(image.uploader_id, Some(owner), "the uploader is the post's author");
  assert!(stored.contains(&format!("![the car](attachment:{image_id})")), "the alt text is kept: {stored}");
  let rows = discuss.post_attachments(posts[0].id).await.expect("attachments");
  let pdf = rows.iter().find(|row| row.name == "manual.pdf").expect("the pdf");
  let sheet = rows.iter().find(|row| row.name == "sheet.xls").expect("the spreadsheet");
  assert_eq!(pdf.kind, "file");
  assert_eq!(pdf.content_type, "application/octet-stream");
  assert_eq!(sheet.kind, "file", "an extension outside the allow list is still stored");
  assert_eq!(sheet.content_type, "application/octet-stream");
  assert!(stored.contains(&format!("[the manual](/files/{}/manual.pdf)", pdf.id)), "the link text is kept: {stored}");
  assert!(stored.contains(&format!("[the sheet](/files/{}/sheet.xls)", sheet.id)), "{stored}");
  for row in &rows
    {
    let path = dir.join("files").join(&row.sha256[..2]).join(&row.sha256);
    assert!(path.is_file(), "the bytes are stored at the attachment path");
    }
  let map = std::fs::read_to_string(&redirects).expect("redirects");
  assert!(map.contains(&format!("/sites/default/files/pics/car.png /files/{image_id}/")), "one redirect line per path: {map}");
  assert_eq!(map.matches("/sites/default/files/pics/car.png ").count(), 1, "the three references share one line: {map}");
  assert!(map.contains(&format!("/sites/default/files/manual.pdf /files/{}/manual.pdf", pdf.id)), "{map}");
  assert!(map.contains(&format!("/sites/default/files/sheet.xls /files/{}/sheet.xls", sheet.id)), "{map}");
  assert!(!map.contains("gone.pdf"), "a missing file has no redirect");
  assert!(!map.contains("secret.png"), "a ../ path has no redirect");
  // A second run keeps the post, so its files are not imported again.
  let (again_code, again_text) = run_import(&args).await;
  assert_eq!(again_code, 0, "{again_text}");
  let again = report(&again_text);
  assert_eq!(again.counts["attachments"], (0, 0, 0), "a second run creates no attachment: {again_text}");
  drop_db(&admin, &name).await;
  admin.close().await;
  }

/// A missing argument is a usage error, exit 2, before any connection.
#[test]
fn import_drupal_forum_usage_is_exit_2()
  {
  let err = parse_import_args(&[]).expect_err("no arguments");
  assert!(err.contains("--config"), "{err}");
  let err = parse_import_args(&["--config=c".into(), "--from=mysql://u:secret@h/db".into(), "--password-file=p".into(), "--redirects=r".into()]).expect_err("a password in the URL");
  assert!(err.contains("password"), "{err}");
  }

// --- the fixture -------------------------------------------------------

/// The base Drupal 7 fixture: categories, two accounts, seven nodes and four
/// comments covering every code path the tests check.
fn seed() -> Vec<String>
  {
  let mut sql = Vec::new();
  sql.push("INSERT INTO taxonomy_vocabulary (vid, name, machine_name) VALUES (3, 'Forums', 'forums')".into());
  sql.push("INSERT INTO variable (name, value) VALUES ('forum_containers', 'a:1:{i:0;s:1:\"3\";}')".into());
  sql.push("INSERT INTO variable (name, value) VALUES ('forum_nav_vocabulary', 's:1:\"3\";')".into());
  // A parent, its child, and a container. Weights 0, 5, 1.
  for (tid, name, weight) in [(1, "General", 0), (2, "Charging", 5), (3, "News", 1)]
    {
    sql.push(format!("INSERT INTO taxonomy_term_data (tid, vid, name, description, weight) VALUES ({tid}, 3, '{name}', '<p>{name} forum</p>', {weight})"));
    }
  sql.push("INSERT INTO taxonomy_term_hierarchy (tid, parent) VALUES (1, 0), (2, 1), (3, 0)".into());
  // Two accounts. `owner` exists in the target store, with the same mail
  // the author rule of SPEC §26.11 (§31 N3) links on; `stranger` does not.
  sql.push("INSERT INTO users (uid, name, mail) VALUES (1, 'Owner', 'owner@example.com'), (2, 'stranger', 'stranger@example.com')".into());
  let html = "<h1>Heading</h1><ul><li>one</li></ul><p><a href=\"https://example.test\">a link</a></p><img src=\"/sites/default/files/x.png\"><table><tr><td>cell</td></tr></table>";
  let with_image = format!("{html}<img src=\"data:image/png;base64,{PNG_BASE64}\">");
  // 11 sticky with the image, 12 locked, 13 plain_text, 14 the reply
  // thread, 15 an empty body, 16 over 1 MiB, 17 unpublished.
  let nodes = [
    (11_i64, "Sticky topic", 1, 1, 2, 1),
    (12, "Locked topic", 1, 1, 1, 0),
    (13, "Plain topic", 1, 1, 2, 0),
    (14, "Reply topic", 1, 1, 2, 0),
    (15, "Empty topic", 1, 1, 2, 0),
    (16, "Large topic", 1, 1, 2, 0),
    (17, "Hidden topic", 1, 0, 2, 0),
    ];
  for (nid, title, uid, status, comment, sticky) in nodes
    {
    sql.push(format!("INSERT INTO node (nid, vid, type, title, uid, status, created, changed, comment) VALUES ({nid}, {nid}, 'forum', '{title}', {uid}, {status}, 1700000000, 1700000000, {comment})"));
    sql.push(format!("INSERT INTO forum (nid, vid, tid) VALUES ({nid}, {nid}, 2)"));
    sql.push(format!("INSERT INTO forum_index (nid, title, tid, sticky, created) VALUES ({nid}, '{title}', 2, {sticky}, 1700000000)"));
    sql.push(format!("INSERT INTO taxonomy_index (nid, tid, sticky, created) VALUES ({nid}, 2, {sticky}, 1700000000)"));
    sql.push(format!("INSERT INTO field_data_taxonomy_forums (entity_type, bundle, deleted, entity_id, revision_id, language, delta, taxonomy_forums_tid) VALUES ('node', 'forum', 0, {nid}, {nid}, 'und', 0, 2)"));
    }
  sql.push(format!("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 11, 11, 'und', 0, '{with_image}', 'nd_ckeditor')"));
  sql.push("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 12, 12, 'und', 0, '<p>filtered</p>', 'filtered_html')".into());
  sql.push("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 13, 13, 'und', 0, '*stars* and _under_', 'plain_text')".into());
  sql.push("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 14, 14, 'und', 0, '<p>full</p>', 'full_html')".into());
  sql.push("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 15, 15, 'und', 0, '', 'filtered_html')".into());
  let large = "x".repeat(1024 * 1024 + 64);
  sql.push(format!("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 16, 16, 'und', 0, '{large}', 'plain_text')"));
  sql.push("INSERT INTO field_data_body (entity_type, bundle, deleted, entity_id, revision_id, language, delta, body_value, body_format) VALUES ('node', 'forum', 0, 17, 17, 'und', 0, '<p>hidden</p>', 'filtered_html')".into());
  // 101 a comment, 102 a reply to it (the one before it: no quote), 103 a
  // reply to 101 from uid 0 that skips 102, 104 unpublished.
  sql.push("INSERT INTO comment (cid, pid, nid, uid, created, status, thread, name) VALUES (101, 0, 14, 2, 1700000010, 1, '01/', NULL)".into());
  sql.push("INSERT INTO comment (cid, pid, nid, uid, created, status, thread, name) VALUES (102, 101, 14, 2, 1700000020, 1, '01.01/', NULL)".into());
  sql.push("INSERT INTO comment (cid, pid, nid, uid, created, status, thread, name) VALUES (103, 101, 14, 0, 1700000030, 1, '01.02/', NULL)".into());
  sql.push("INSERT INTO comment (cid, pid, nid, uid, created, status, thread, name) VALUES (104, 0, 14, 1, 1700000040, 0, '02/', NULL)".into());
  sql.push("INSERT INTO field_data_comment_body (entity_type, bundle, deleted, entity_id, language, delta, comment_body_value, comment_body_format) VALUES ('comment', 'comment_node_forum', 0, 101, 'und', 0, '<p>first</p><img src=\"data:image/png;base64,%%%not-base64%%%\">', 'filtered_html')".into());
  sql.push("INSERT INTO field_data_comment_body (entity_type, bundle, deleted, entity_id, language, delta, comment_body_value, comment_body_format) VALUES ('comment', 'comment_node_forum', 0, 102, 'und', 0, 'plain reply', 'plain_text')".into());
  sql.push("INSERT INTO field_data_comment_body (entity_type, bundle, deleted, entity_id, language, delta, comment_body_value, comment_body_format) VALUES ('comment', 'comment_node_forum', 0, 103, 'und', 0, '<p>anon</p>', 'full_html')".into());
  // A file field with no rows: the import must tolerate it.
  sql.push("CREATE TABLE field_data_field_files (entity_type varchar(128) NOT NULL, bundle varchar(128) NOT NULL, deleted tinyint NOT NULL, entity_id int unsigned NOT NULL, revision_id int unsigned, delta int unsigned NOT NULL, field_files_fid int unsigned, PRIMARY KEY (entity_type, entity_id, deleted, delta))".into());
  sql.push("INSERT INTO field_config_instance (field_name, entity_type, bundle) VALUES ('field_files', 'node', 'forum')".into());
  sql
  }

/// Loads schema and fixture into a throwaway MariaDB, seeds the target
/// user, runs the import (twice when not a dry run, for the idempotence
/// check), drops the database and returns the report and redirect path.
async fn load_and_run(target: &MysqlTarget, dir: &Path, dry_run: bool) -> (u8, String, PathBuf)
  {
  let admin = admin_pool(target).await;
  let name = db_name();
  std::fs::write(dir.join("db-name"), &name).unwrap();
  create_db(&admin, &name).await;
  let pool = db_pool(target, &name).await;
  load_schema(&pool).await;
  for statement in seed()
    {
    sqlx::query(&statement).execute(&pool).await.unwrap_or_else(|err| panic!("seed: {err}\n{statement}"));
    }
  pool.close().await;
  if !dry_run
    {
    let url = format!("sqlite:{}", dir.join("ovms.db").display());
    let core = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("core").0;
    core.create_user(&NewUser
      {
      username: "owner".to_string(),
      email: Some("owner@example.com".to_string()),
      email_verified: true,
      password_hash: None,
      must_change_password: false,
      disabled: false,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: 1,
      }).await.expect("owner");
    core.close().await;
    }
  let redirects = dir.join("redirects.txt");
  let args = args_for(&config_toml(dir), target, &name, &redirects, dry_run);
  let (code, text) = run_import(&args).await;
  if !dry_run
    {
    // The idempotence check runs a second import before the database goes.
    let (again_code, again_text) = run_import(&args).await;
    std::fs::write(dir.join("second-run"), format!("{again_code}\n{again_text}")).unwrap();
    }
  drop_db(&admin, &name).await;
  admin.close().await;
  (code, text, redirects)
  }

// --- MariaDB scaffolding, as the import-perl suite has it --------------

/// Whether a missing MariaDB target is a failure instead of a skip.
fn mysql_required() -> bool
  {
  std::env::var("OVMS_TEST_MYSQL_REQUIRED").ok().as_deref() == Some("1")
  }

/// The MariaDB the fixtures load into, from the environment or
/// `config/local-mariadb.toml`.
struct MysqlTarget
  {
  host: String,
  port: u16,
  user: String,
  password_file: String,
  database: String,
  }

/// The MariaDB target, or `None` when it is not configured (the tests skip).
fn mysql_target() -> Option<MysqlTarget>
  {
  if let Ok(url) = std::env::var("OVMS_TEST_MYSQL_URL")
    {
    let password_file = std::env::var("OVMS_TEST_MYSQL_PASSWORD_FILE").ok()?;
    return parse_mysql_url(&url, password_file);
    }
  let path = workspace_root().join("config/local-mariadb.toml");
  if !path.is_file()
    {
    return None;
    }
  let text = std::fs::read_to_string(path).ok()?;
  let value: toml::Value = toml::from_str(&text).ok()?;
  let table = value.as_table()?;
  Some(MysqlTarget
    {
    host: table.get("host")?.as_str()?.to_string(),
    port: u16::try_from(table.get("port")?.as_integer()?).ok()?,
    user: table.get("user")?.as_str()?.to_string(),
    password_file: resolve_password(table.get("password_file")?.as_str()?),
    database: table.get("database")?.as_str()?.to_string(),
    })
  }

/// The workspace root, from the crate's manifest dir.
fn workspace_root() -> PathBuf
  {
  PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
  }

/// Splits an `OVMS_TEST_MYSQL_URL` into its target parts.
fn parse_mysql_url(url: &str, password_file: String) -> Option<MysqlTarget>
  {
  let rest = url.strip_prefix("mysql://")?;
  let (authority, database) = rest.split_once('/')?;
  let database = database.split(['?', '#']).next()?.to_string();
  let (user, hostport) = authority.rsplit_once('@')?;
  let (host, port) = hostport.rsplit_once(':')?;
  Some(MysqlTarget
    {
    host: host.to_string(),
    port: port.parse().ok()?,
    user: user.to_string(),
    password_file,
    database,
    })
  }

/// A password file path, resolved against the workspace root when relative.
fn resolve_password(path: &str) -> String
  {
  let path = PathBuf::from(path);
  if path.is_absolute() { path.display().to_string() } else { workspace_root().join(path).display().to_string() }
  }

/// A pool on the target's admin database, for creating and dropping
/// throwaway databases.
async fn admin_pool(target: &MysqlTarget) -> sqlx::MySqlPool
  {
  let password = std::fs::read_to_string(&target.password_file).expect("password file");
  let password = password.trim_end_matches(['\r', '\n']).to_string();
  let options = sqlx::mysql::MySqlConnectOptions::new()
    .host(&target.host)
    .port(target.port)
    .username(&target.user)
    .database(&target.database)
    .password(&password)
    .ssl_mode(sqlx::mysql::MySqlSslMode::Required);
  sqlx::mysql::MySqlPoolOptions::new().max_connections(2).connect_with(options).await.expect("mariadb connect")
  }

/// A unique throwaway database name.
fn db_name() -> String
  {
  let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos();
  let n = NEXT.fetch_add(1, Ordering::Relaxed);
  format!("ovms_test_dfi_{stamp:x}_{}_{n}", std::process::id())
  }

/// Creates a throwaway database; the name is checked so nothing escapes the
/// fixture.
async fn create_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("CREATE DATABASE {name} CHARACTER SET utf8mb4 COLLATE utf8mb4_bin")).execute(pool).await.expect("create database");
  }

/// Drops a throwaway database.
async fn drop_db(pool: &sqlx::MySqlPool, name: &str)
  {
  assert!(name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
  sqlx::query(&format!("DROP DATABASE IF EXISTS {name}")).execute(pool).await.expect("drop database");
  }

/// A pool on a named throwaway database, for loading the fixture.
async fn db_pool(target: &MysqlTarget, name: &str) -> sqlx::MySqlPool
  {
  let password = std::fs::read_to_string(&target.password_file).expect("password file");
  let password = password.trim_end_matches(['\r', '\n']).to_string();
  let options = sqlx::mysql::MySqlConnectOptions::new().host(&target.host).port(target.port).username(&target.user).database(name).password(&password).ssl_mode(sqlx::mysql::MySqlSslMode::Required);
  sqlx::mysql::MySqlPoolOptions::new().max_connections(2).connect_with(options).await.expect("db connect")
  }

/// The Drupal tables the import reads, cut down to the columns it uses.
async fn load_schema(pool: &sqlx::MySqlPool)
  {
  let statements = [
    "CREATE TABLE taxonomy_vocabulary (vid int unsigned NOT NULL, name varchar(255) NOT NULL, machine_name varchar(255) NOT NULL, PRIMARY KEY (vid))",
    "CREATE TABLE taxonomy_term_data (tid int unsigned NOT NULL, vid int unsigned NOT NULL, name varchar(255) NOT NULL, description longtext, format varchar(255), weight int NOT NULL, uuid char(36) NOT NULL DEFAULT '', PRIMARY KEY (tid))",
    "CREATE TABLE taxonomy_term_hierarchy (tid int unsigned NOT NULL, parent int unsigned NOT NULL, PRIMARY KEY (tid, parent))",
    "CREATE TABLE variable (name varchar(128) NOT NULL, value longblob NOT NULL, PRIMARY KEY (name))",
    "CREATE TABLE users (uid int unsigned NOT NULL, name varchar(60) NOT NULL, mail varchar(254) DEFAULT NULL, PRIMARY KEY (uid))",
    "CREATE TABLE node (nid int unsigned NOT NULL, vid int unsigned, type varchar(32) NOT NULL, title varchar(255) NOT NULL, uid int NOT NULL, status int NOT NULL, created int NOT NULL, changed int NOT NULL, comment int NOT NULL, PRIMARY KEY (nid))",
    "CREATE TABLE node_revision (nid int unsigned NOT NULL, vid int unsigned NOT NULL, uid int NOT NULL, title varchar(255) NOT NULL, timestamp int NOT NULL, status int NOT NULL, comment int NOT NULL, PRIMARY KEY (vid))",
    "CREATE TABLE forum (nid int unsigned NOT NULL, vid int unsigned, tid int unsigned NOT NULL, PRIMARY KEY (nid))",
    "CREATE TABLE forum_index (nid int unsigned NOT NULL, title varchar(255) NOT NULL, tid int unsigned NOT NULL, sticky tinyint, created int unsigned NOT NULL)",
    "CREATE TABLE taxonomy_index (nid int unsigned NOT NULL, tid int unsigned NOT NULL, sticky tinyint, created int NOT NULL, PRIMARY KEY (nid, tid))",
    "CREATE TABLE field_data_taxonomy_forums (entity_type varchar(128) NOT NULL, bundle varchar(128) NOT NULL, deleted tinyint NOT NULL, entity_id int unsigned NOT NULL, revision_id int unsigned, language varchar(32) NOT NULL, delta int unsigned NOT NULL, taxonomy_forums_tid int unsigned, PRIMARY KEY (entity_type, entity_id, deleted, delta, language))",
    "CREATE TABLE field_data_body (entity_type varchar(128) NOT NULL, bundle varchar(128) NOT NULL, deleted tinyint NOT NULL, entity_id int unsigned NOT NULL, revision_id int unsigned, language varchar(32) NOT NULL, delta int unsigned NOT NULL, body_value longtext, body_summary longtext, body_format varchar(255), PRIMARY KEY (entity_type, entity_id, deleted, delta, language))",
    "CREATE TABLE comment (cid int NOT NULL, pid int NOT NULL, nid int NOT NULL, uid int NOT NULL, subject varchar(64) NOT NULL DEFAULT '', created int NOT NULL, changed int NOT NULL DEFAULT 0, status tinyint unsigned NOT NULL, thread varchar(255) NOT NULL, name varchar(60), PRIMARY KEY (cid))",
    "CREATE TABLE field_data_comment_body (entity_type varchar(128) NOT NULL, bundle varchar(128) NOT NULL, deleted tinyint NOT NULL, entity_id int unsigned NOT NULL, revision_id int unsigned, language varchar(32) NOT NULL, delta int unsigned NOT NULL, comment_body_value longtext, comment_body_format varchar(255), PRIMARY KEY (entity_type, entity_id, deleted, delta, language))",
    "CREATE TABLE file_managed (fid int unsigned NOT NULL, uid int unsigned NOT NULL DEFAULT 0, filename varchar(255) NOT NULL, uri varchar(255) NOT NULL, filemime varchar(255) NOT NULL DEFAULT '', PRIMARY KEY (fid))",
    "CREATE TABLE field_config_instance (id int NOT NULL AUTO_INCREMENT, field_name varchar(32) NOT NULL, entity_type varchar(32) NOT NULL, bundle varchar(128) NOT NULL, PRIMARY KEY (id))",
    ];
  for statement in statements
    {
    sqlx::query(statement).execute(pool).await.expect("schema");
    }
  }

/// SPEC §26.14: `--live` refuses when the forum holds a thread or a category
/// the import did not create. The normal path runs first: an empty forum
/// accepts the flag and imports.
#[tokio::test]
async fn live_forum_import_refuses_foreign_threads()
  {
  let Some(target) = mysql_target()
  else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-drupal-forum: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  let dir = scratch("live-foreign");
  let (admin, name) = seed_minimum(&target).await;
  let redirects = dir.join("redirects.txt");
  let mut args = args_for(&config_toml(&dir), &target, &name, &redirects, false);
  args.live = true;
  // An empty forum is the normal path: the import runs.
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "an empty forum accepts --live: {text}");
  assert!(text.contains("reload: kill -HUP <server pid>"), "no pid file prints the command: {text}");
  // A thread created here, not by the import, makes the next run refuse.
  let url = format!("sqlite:{}", dir.join("ovms.db").display());
  let discuss = DiscussStore::connect(Engine::Sqlite, &url, "").await.expect("discuss").0;
  let category = discuss.categories().await.expect("categories").into_iter().next().expect("a category");
  discuss.create_thread(&ovms_store::NewThread
    {
    kind: ovms_store::ThreadKind::Forum,
    category_id: Some(category.id),
    title: "A topic started here".to_string(),
    slug: "a-topic-started-here".to_string(),
    author_id: None,
    author_name: "someone".to_string(),
    created_at: 1,
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: "Posted while the import ran.".to_string(),
    reviewed: None,
    legacy_nid: None,
    support_access: None,
    }).await.expect("thread");
  let (refused, refused_text) = run_import(&args).await;
  assert_eq!(refused, 1, "a foreign thread refuses with exit 1: {refused_text}");
  assert!(refused_text.is_empty(), "the refusal is printed to stderr, not the report: {refused_text}");
  drop_db(&admin, &name).await;
  admin.close().await;
  }

/// SPEC §31 L18: a live import re-checks for foreign content before every
/// phase and stops with a clear error when a thread or a category this
/// import did not create appeared mid-run. The normal path runs first: the
/// categories phase is done, and its report is printed before the stop.
#[tokio::test]
async fn live_import_stops_on_foreign_content_mid_run()
  {
  let Some(target) = mysql_target()
    else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-drupal-forum: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  let dir = scratch("live-mid");
  let (admin, name) = seed_minimum(&target).await;
  let redirects = dir.join("redirects.txt");
  let mut args = args_for(&config_toml(&dir), &target, &name, &redirects, false);
  args.live = true;
  let gate = std::sync::Arc::new(ovms_server_x::import_drupal_forum::LiveGate::new());
  args.live_gate = Some(gate.clone());
  let import_args = args.clone();
  let dir_for_watcher = dir.clone();
  // The import waits before the threads phase; a user thread created while
  // it waits is foreign content the check must stop on. Both futures run
  // on one task, so the wait is what hands control to the watcher.
  let watcher = async
    {
    while gate.phase.load(Ordering::SeqCst) < 1
      {
      tokio::time::sleep(std::time::Duration::from_millis(10)).await;
      }
    let url = format!("sqlite:{}", dir_for_watcher.join("ovms.db").display());
    let discuss = DiscussStore::connect(Engine::Sqlite, &url, "").await.expect("discuss").0;
    let category = discuss.categories().await.expect("categories").into_iter().next().expect("the categories phase ran");
    discuss.create_thread(&ovms_store::NewThread
      {
      kind: ovms_store::ThreadKind::Forum,
      category_id: Some(category.id),
      title: "Posted while the import ran".to_string(),
      slug: "posted-while-the-import-ran".to_string(),
      author_id: None,
      author_name: "someone".to_string(),
      created_at: 1,
      pinned: false,
      locked: false,
      hidden: false,
      status: None,
      vehicle_key: None,
      support_access: None,
      body: "A user posted during the run.".to_string(),
      reviewed: None,
      legacy_nid: None,
      }).await.expect("foreign thread");
    drop(discuss);
    gate.go();
    };
  let ((code, text), _) = tokio::join!(async move
    {
    run_import(&import_args).await
    }, watcher);
  assert_eq!(code, 1, "the mid-run check stops the import: {text}");
  assert!(text.contains("categories: created=1"), "the normal path ran first: {text}");
  let threads = discuss_threads(&dir).await;
  // `legacy_threads` lists imported threads only; the foreign one has no
  // legacy id, so none means the import wrote no thread before stopping.
  assert!(threads.is_empty(), "the import wrote no thread before stopping: {threads:?}");
  drop_db(&admin, &name).await;
  admin.close().await;
  }

/// The forum threads of the store in `dir`, for the mid-run stop check.
async fn discuss_threads(dir: &Path) -> Vec<(i64, i64, String, i64)>
  {
  let url = format!("sqlite:{}", dir.join("ovms.db").display());
  let discuss = DiscussStore::connect(Engine::Sqlite, &url, "").await.expect("discuss").0;
  discuss.legacy_threads().await.expect("threads")
  }

/// SPEC §26.14: a live import ends by signalling the running server. With a
/// `--pid-file` the report says `SIGHUP` was sent; the normal path runs first.
#[tokio::test]
async fn live_forum_import_signals_reload()
  {
  let Some(target) = mysql_target()
  else
    {
    if mysql_required()
      {
      panic!("MariaDB is required and not configured");
      }
    eprintln!("import-drupal-forum: MariaDB tests skipped (no config/local-mariadb.toml)");
    return;
    };
  let dir = scratch("live-signal");
  let (admin, name) = seed_minimum(&target).await;
  let redirects = dir.join("redirects.txt");
  let mut args = args_for(&config_toml(&dir), &target, &name, &redirects, false);
  args.live = true;
  let pid_file = dir.join("server.pid");
  // A process that ignores SIGHUP, so the signal lands and the test run lives.
  let mut sleeper = std::process::Command::new("perl").arg("-e").arg("local $SIG{HUP} = 'IGNORE'; sleep 60").spawn().expect("sleeper");
  std::fs::write(&pid_file, sleeper.id().to_string()).expect("pid file");
  args.pid_file = Some(pid_file);
  let (code, text) = run_import(&args).await;
  assert_eq!(code, 0, "the import runs: {text}");
  assert!(text.contains(&format!("reload: sent SIGHUP to {}", sleeper.id())), "the reload was signalled: {text}");
  let _ = sleeper.kill();
  let _ = sleeper.wait();
  drop_db(&admin, &name).await;
  admin.close().await;
  }

/// The smallest Drupal forum the schema check accepts: one vocabulary, one
/// term, no thread. Enough for the `--live` guard.
async fn seed_minimum(target: &MysqlTarget) -> (sqlx::MySqlPool, String)
  {
  let admin = admin_pool(target).await;
  let name = db_name();
  create_db(&admin, &name).await;
  let pool = db_pool(target, &name).await;
  load_schema(&pool).await;
  for statement in [
    "INSERT INTO taxonomy_vocabulary (vid, name, machine_name) VALUES (3, 'Forums', 'forums')",
    "INSERT INTO taxonomy_term_data (tid, vid, name, description, weight) VALUES (1, 3, 'General', '', 0)",
    "INSERT INTO taxonomy_term_hierarchy (tid, parent) VALUES (1, 0)",
    ]
    {
    sqlx::query(statement).execute(&pool).await.expect("seed");
    }
  pool.close().await;
  (admin, name)
  }
