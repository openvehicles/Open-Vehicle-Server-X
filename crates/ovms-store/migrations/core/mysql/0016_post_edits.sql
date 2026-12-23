-- 0016 (SPEC §26.14, stage 6): post revisions and soft delete, the MySQL
-- twin of the SQLite file.
CREATE TABLE discuss_post_revisions (
  id BIGINT PRIMARY KEY AUTO_INCREMENT,
  post_id BIGINT NOT NULL,
  body TEXT NOT NULL,
  edited_by BIGINT NULL,
  editor_name VARCHAR(64) NOT NULL,
  edited_at BIGINT NOT NULL,
  CONSTRAINT discuss_post_revisions_post_fk FOREIGN KEY (post_id) REFERENCES discuss_posts (id) ON DELETE CASCADE,
  CONSTRAINT discuss_post_revisions_editor_fk FOREIGN KEY (edited_by) REFERENCES users (id) ON DELETE SET NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
CREATE INDEX discuss_post_revisions_post ON discuss_post_revisions (post_id, id);
ALTER TABLE discuss_posts ADD COLUMN deleted_at BIGINT NULL;
ALTER TABLE discuss_posts ADD COLUMN deleted_by BIGINT NULL;
ALTER TABLE discuss_posts ADD CONSTRAINT discuss_posts_deleted_by_fk FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE discuss_threads ADD COLUMN deleted_at BIGINT NULL;
ALTER TABLE discuss_threads ADD COLUMN deleted_by BIGINT NULL;
ALTER TABLE discuss_threads ADD CONSTRAINT discuss_threads_deleted_by_fk FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL;
