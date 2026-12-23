-- 0017 (SPEC §26.14, stage 6): category follow, category mail and the daily
-- digest, the MySQL twin of the SQLite file.
ALTER TABLE discuss_follows ADD COLUMN seen_at BIGINT NULL;
ALTER TABLE discuss_user_settings ADD COLUMN category_mail VARCHAR(16) NOT NULL DEFAULT 'immediate';
ALTER TABLE discuss_user_settings ADD COLUMN digest_sent_at BIGINT NULL;
ALTER TABLE discuss_user_settings ADD COLUMN category_mail_day INT NULL;
ALTER TABLE discuss_user_settings ADD COLUMN category_mail_count INT NOT NULL DEFAULT 0;
CREATE TABLE discuss_category_queue (
  user_id BIGINT NOT NULL,
  thread_id BIGINT NOT NULL,
  queued_at BIGINT NOT NULL,
  PRIMARY KEY (user_id, thread_id),
  CONSTRAINT discuss_category_queue_user_fk FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE,
  CONSTRAINT discuss_category_queue_thread_fk FOREIGN KEY (thread_id) REFERENCES discuss_threads (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
