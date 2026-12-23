-- 0012: the stage 5 migration (SPEC sections 8.4, 9.1, 10, 26; the schema is
-- plan/stage-5/logs/stage5-schema.md). `users` gains the account flags
-- `moderator` and `support` (default false; only an admin changes them).
-- `vehicle_grants` holds the vehicle access grants; `vehicle_key` is the
-- lower-cased canonical vehicle id and carries no foreign key, because the
-- rows go with the vehicle in code, in the same transaction as the delete
-- (SPEC section 9.1). `vehicle_access_log` is the per-vehicle access log,
-- kept 90 days like `command_audit`; its rows carry no foreign keys either,
-- so a row survives the deletion of its actor with `actor_name` as text.
-- The `discuss_*` tables hold the forum and the support tickets (section
-- 26.2); they exist in every build. The search index is an FTS5 table keyed
-- by post id and kept in step by the store code, not by triggers.
ALTER TABLE users ADD COLUMN moderator INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN support INTEGER NOT NULL DEFAULT 0;

CREATE TABLE vehicle_grants (
  id TEXT PRIMARY KEY,
  vehicle_key TEXT NOT NULL,
  grantee_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  perms TEXT NOT NULL,
  created_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  revoked_at INTEGER,
  revoked_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
  ticket_id INTEGER,
  note TEXT
);
CREATE INDEX vehicle_grants_vehicle ON vehicle_grants (vehicle_key, revoked_at, expires_at);
CREATE INDEX vehicle_grants_grantee ON vehicle_grants (grantee_id, revoked_at, expires_at);
CREATE INDEX vehicle_grants_ticket ON vehicle_grants (ticket_id);

CREATE TABLE vehicle_access_log (
  id INTEGER PRIMARY KEY,
  vehicle_key TEXT NOT NULL,
  actor_id INTEGER,
  actor_name TEXT NOT NULL,
  actor_kind TEXT NOT NULL,
  grant_id TEXT,
  kind TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  last_at INTEGER NOT NULL,
  detail TEXT NOT NULL DEFAULT '',
  command_id VARCHAR(36)
);
CREATE INDEX vehicle_access_log_vehicle ON vehicle_access_log (vehicle_key, last_at);
CREATE INDEX vehicle_access_log_grant ON vehicle_access_log (grant_id);
CREATE INDEX vehicle_access_log_last ON vehicle_access_log (last_at);

CREATE TABLE discuss_categories (
  id INTEGER PRIMARY KEY,
  parent_id INTEGER REFERENCES discuss_categories (id),
  slug TEXT NOT NULL,
  title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  position INTEGER NOT NULL DEFAULT 0,
  read_only INTEGER NOT NULL DEFAULT 0,
  legacy_tid INTEGER UNIQUE
);
CREATE INDEX discuss_categories_parent ON discuss_categories (parent_id, position);

CREATE TABLE discuss_threads (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL,
  category_id INTEGER REFERENCES discuss_categories (id),
  title TEXT NOT NULL,
  slug TEXT NOT NULL,
  author_id INTEGER REFERENCES users (id) ON DELETE SET NULL,
  author_name TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  last_post_at INTEGER NOT NULL,
  post_count INTEGER NOT NULL DEFAULT 0,
  pinned INTEGER NOT NULL DEFAULT 0,
  locked INTEGER NOT NULL DEFAULT 0,
  hidden INTEGER NOT NULL DEFAULT 0,
  status TEXT,
  status_at INTEGER,
  assignee_id INTEGER REFERENCES users (id) ON DELETE SET NULL,
  vehicle_key TEXT,
  legacy_nid INTEGER UNIQUE
);
CREATE INDEX discuss_threads_forum ON discuss_threads (kind, category_id, pinned, last_post_at);
CREATE INDEX discuss_threads_tickets ON discuss_threads (kind, status, assignee_id, last_post_at);
CREATE INDEX discuss_threads_author ON discuss_threads (author_id);

CREATE TABLE discuss_posts (
  id INTEGER PRIMARY KEY,
  thread_id INTEGER NOT NULL REFERENCES discuss_threads (id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  author_id INTEGER REFERENCES users (id) ON DELETE SET NULL,
  author_name TEXT NOT NULL,
  body TEXT NOT NULL,
  event TEXT,
  created_at INTEGER NOT NULL,
  edited_at INTEGER,
  edited_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
  hidden INTEGER NOT NULL DEFAULT 0,
  hidden_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
  reviewed_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
  reviewed_at INTEGER,
  legacy_cid INTEGER UNIQUE
);
CREATE INDEX discuss_posts_thread ON discuss_posts (thread_id, id);
CREATE INDEX discuss_posts_review ON discuss_posts (reviewed_at, id);
CREATE INDEX discuss_posts_author ON discuss_posts (author_id);

CREATE VIRTUAL TABLE discuss_search USING fts5(title, body, content='', contentless_delete='1', tokenize='unicode61');

CREATE TABLE discuss_follows (
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  thread_id INTEGER REFERENCES discuss_threads (id) ON DELETE CASCADE,
  category_id INTEGER REFERENCES discuss_categories (id) ON DELETE CASCADE,
  queue INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX discuss_follows_thread ON discuss_follows (user_id, thread_id);
CREATE UNIQUE INDEX discuss_follows_category ON discuss_follows (user_id, category_id);

CREATE TABLE discuss_reads (
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  thread_id INTEGER NOT NULL REFERENCES discuss_threads (id) ON DELETE CASCADE,
  last_read_post_id INTEGER NOT NULL,
  mailed INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, thread_id)
);

CREATE TABLE discuss_attachments (
  id INTEGER PRIMARY KEY,
  uploader_id INTEGER REFERENCES users (id) ON DELETE SET NULL,
  thread_id INTEGER REFERENCES discuss_threads (id) ON DELETE CASCADE,
  post_id INTEGER REFERENCES discuss_posts (id) ON DELETE SET NULL,
  sha256 TEXT NOT NULL,
  kind TEXT NOT NULL,
  content_type TEXT NOT NULL,
  size INTEGER NOT NULL,
  name TEXT NOT NULL,
  width INTEGER,
  height INTEGER,
  created_at INTEGER NOT NULL
);
CREATE INDEX discuss_attachments_sha ON discuss_attachments (sha256);
CREATE INDEX discuss_attachments_uploader ON discuss_attachments (uploader_id, created_at);
CREATE INDEX discuss_attachments_post ON discuss_attachments (post_id);
CREATE INDEX discuss_attachments_thread ON discuss_attachments (thread_id);

CREATE TABLE discuss_reports (
  id INTEGER PRIMARY KEY,
  post_id INTEGER NOT NULL REFERENCES discuss_posts (id) ON DELETE CASCADE,
  reporter_id INTEGER REFERENCES users (id) ON DELETE SET NULL,
  reason TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  resolved_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
  resolved_at INTEGER,
  UNIQUE (post_id, reporter_id)
);

CREATE TABLE discuss_user_settings (
  user_id INTEGER PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
  forum_mail INTEGER NOT NULL DEFAULT 1,
  queue_mail INTEGER NOT NULL DEFAULT 1,
  muted_until INTEGER,
  muted_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
  mute_reason TEXT
);
