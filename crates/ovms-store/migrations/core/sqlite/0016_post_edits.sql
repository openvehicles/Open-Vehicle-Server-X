-- 0016 (SPEC §26.14, stage 6): post revisions and soft delete. Each edit
-- stores the body before the edit. A delete sets deleted_at/deleted_by; the
-- row stays until an admin purges it.
CREATE TABLE discuss_post_revisions (
  id INTEGER PRIMARY KEY,
  post_id INTEGER NOT NULL REFERENCES discuss_posts (id) ON DELETE CASCADE,
  body TEXT NOT NULL,
  edited_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
  editor_name TEXT NOT NULL,
  edited_at INTEGER NOT NULL
);
CREATE INDEX discuss_post_revisions_post ON discuss_post_revisions (post_id, id);
ALTER TABLE discuss_posts ADD COLUMN deleted_at INTEGER;
ALTER TABLE discuss_posts ADD COLUMN deleted_by INTEGER REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE discuss_threads ADD COLUMN deleted_at INTEGER;
ALTER TABLE discuss_threads ADD COLUMN deleted_by INTEGER REFERENCES users (id) ON DELETE SET NULL;
