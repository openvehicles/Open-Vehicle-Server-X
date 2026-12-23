-- 0012: the stage 5 migration, the MySQL twin of the SQLite file (SPEC
-- sections 8.4, 9.1, 10, 26; the schema is plan/stage-5/logs/stage5-schema.md).
-- The forum search uses InnoDB FULLTEXT indexes here; SQLite uses an FTS5
-- table. The follows uniqueness uses separate unique indexes on the nullable
-- columns: NULLs do not collide in a MySQL unique index, so a queue row
-- (thread and category NULL) never blocks another.
ALTER TABLE users ADD COLUMN moderator BIGINT NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN support BIGINT NOT NULL DEFAULT 0;

CREATE TABLE vehicle_grants (
  id VARCHAR(36) PRIMARY KEY,
  vehicle_key VARCHAR(32) NOT NULL,
  grantee_id BIGINT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  perms VARCHAR(16) NOT NULL,
  created_by BIGINT REFERENCES users (id) ON DELETE SET NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  revoked_at BIGINT,
  revoked_by BIGINT REFERENCES users (id) ON DELETE SET NULL,
  ticket_id BIGINT,
  note VARCHAR(200)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
CREATE INDEX vehicle_grants_vehicle ON vehicle_grants (vehicle_key, revoked_at, expires_at);
CREATE INDEX vehicle_grants_grantee ON vehicle_grants (grantee_id, revoked_at, expires_at);
CREATE INDEX vehicle_grants_ticket ON vehicle_grants (ticket_id);

CREATE TABLE vehicle_access_log (
  id BIGINT PRIMARY KEY AUTO_INCREMENT,
  vehicle_key VARCHAR(32) NOT NULL,
  actor_id BIGINT,
  actor_name VARCHAR(64) NOT NULL,
  actor_kind VARCHAR(8) NOT NULL,
  grant_id VARCHAR(36),
  kind VARCHAR(16) NOT NULL,
  started_at BIGINT NOT NULL,
  last_at BIGINT NOT NULL,
  detail VARCHAR(512) NOT NULL DEFAULT '',
  command_id VARCHAR(36)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
CREATE INDEX vehicle_access_log_vehicle ON vehicle_access_log (vehicle_key, last_at);
CREATE INDEX vehicle_access_log_grant ON vehicle_access_log (grant_id);
CREATE INDEX vehicle_access_log_last ON vehicle_access_log (last_at);

CREATE TABLE discuss_categories (
  id BIGINT PRIMARY KEY AUTO_INCREMENT,
  parent_id BIGINT REFERENCES discuss_categories (id),
  slug VARCHAR(120) NOT NULL,
  title VARCHAR(150) NOT NULL,
  description TEXT NOT NULL,
  position INTEGER NOT NULL DEFAULT 0,
  read_only BIGINT NOT NULL DEFAULT 0,
  legacy_tid BIGINT UNIQUE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
CREATE INDEX discuss_categories_parent ON discuss_categories (parent_id, position);

CREATE TABLE discuss_threads (
  id BIGINT PRIMARY KEY AUTO_INCREMENT,
  kind VARCHAR(8) NOT NULL,
  category_id BIGINT REFERENCES discuss_categories (id),
  title VARCHAR(150) NOT NULL,
  slug VARCHAR(120) NOT NULL,
  author_id BIGINT REFERENCES users (id) ON DELETE SET NULL,
  author_name VARCHAR(64) NOT NULL,
  created_at BIGINT NOT NULL,
  last_post_at BIGINT NOT NULL,
  post_count INTEGER NOT NULL DEFAULT 0,
  pinned BIGINT NOT NULL DEFAULT 0,
  locked BIGINT NOT NULL DEFAULT 0,
  hidden BIGINT NOT NULL DEFAULT 0,
  status VARCHAR(16),
  status_at BIGINT,
  assignee_id BIGINT REFERENCES users (id) ON DELETE SET NULL,
  vehicle_key VARCHAR(32),
  legacy_nid BIGINT UNIQUE,
  FULLTEXT KEY discuss_threads_title_ft (title)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
CREATE INDEX discuss_threads_forum ON discuss_threads (kind, category_id, pinned, last_post_at);
CREATE INDEX discuss_threads_tickets ON discuss_threads (kind, status, assignee_id, last_post_at);
CREATE INDEX discuss_threads_author ON discuss_threads (author_id);

CREATE TABLE discuss_posts (
  id BIGINT PRIMARY KEY AUTO_INCREMENT,
  thread_id BIGINT NOT NULL REFERENCES discuss_threads (id) ON DELETE CASCADE,
  kind VARCHAR(8) NOT NULL,
  author_id BIGINT REFERENCES users (id) ON DELETE SET NULL,
  author_name VARCHAR(64) NOT NULL,
  body TEXT NOT NULL,
  event TEXT,
  created_at BIGINT NOT NULL,
  edited_at BIGINT,
  edited_by BIGINT REFERENCES users (id) ON DELETE SET NULL,
  hidden BIGINT NOT NULL DEFAULT 0,
  hidden_by BIGINT REFERENCES users (id) ON DELETE SET NULL,
  reviewed_by BIGINT REFERENCES users (id) ON DELETE SET NULL,
  reviewed_at BIGINT,
  legacy_cid BIGINT UNIQUE,
  FULLTEXT KEY discuss_posts_body_ft (body)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
CREATE INDEX discuss_posts_thread ON discuss_posts (thread_id, id);
CREATE INDEX discuss_posts_review ON discuss_posts (reviewed_at, id);
CREATE INDEX discuss_posts_author ON discuss_posts (author_id);

CREATE TABLE discuss_follows (
  user_id BIGINT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  thread_id BIGINT REFERENCES discuss_threads (id) ON DELETE CASCADE,
  category_id BIGINT REFERENCES discuss_categories (id) ON DELETE CASCADE,
  queue BIGINT NOT NULL DEFAULT 0,
  created_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
CREATE UNIQUE INDEX discuss_follows_thread ON discuss_follows (user_id, thread_id);
CREATE UNIQUE INDEX discuss_follows_category ON discuss_follows (user_id, category_id);

CREATE TABLE discuss_reads (
  user_id BIGINT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  thread_id BIGINT NOT NULL REFERENCES discuss_threads (id) ON DELETE CASCADE,
  last_read_post_id BIGINT NOT NULL,
  mailed BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, thread_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE discuss_attachments (
  id BIGINT PRIMARY KEY AUTO_INCREMENT,
  uploader_id BIGINT REFERENCES users (id) ON DELETE SET NULL,
  thread_id BIGINT REFERENCES discuss_threads (id) ON DELETE CASCADE,
  post_id BIGINT REFERENCES discuss_posts (id) ON DELETE SET NULL,
  sha256 CHAR(64) NOT NULL,
  kind VARCHAR(8) NOT NULL,
  content_type VARCHAR(64) NOT NULL,
  size BIGINT NOT NULL,
  name VARCHAR(120) NOT NULL,
  width INTEGER,
  height INTEGER,
  created_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
CREATE INDEX discuss_attachments_sha ON discuss_attachments (sha256);
CREATE INDEX discuss_attachments_uploader ON discuss_attachments (uploader_id, created_at);
CREATE INDEX discuss_attachments_post ON discuss_attachments (post_id);
CREATE INDEX discuss_attachments_thread ON discuss_attachments (thread_id);

CREATE TABLE discuss_reports (
  id BIGINT PRIMARY KEY AUTO_INCREMENT,
  post_id BIGINT NOT NULL REFERENCES discuss_posts (id) ON DELETE CASCADE,
  reporter_id BIGINT REFERENCES users (id) ON DELETE SET NULL,
  reason VARCHAR(200) NOT NULL,
  created_at BIGINT NOT NULL,
  resolved_by BIGINT REFERENCES users (id) ON DELETE SET NULL,
  resolved_at BIGINT,
  UNIQUE (post_id, reporter_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE discuss_user_settings (
  user_id BIGINT PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
  forum_mail BIGINT NOT NULL DEFAULT 1,
  queue_mail BIGINT NOT NULL DEFAULT 1,
  muted_until BIGINT,
  muted_by BIGINT REFERENCES users (id) ON DELETE SET NULL,
  mute_reason VARCHAR(200)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
