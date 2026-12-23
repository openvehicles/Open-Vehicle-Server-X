-- 0017 (SPEC §26.14, stage 6): category follow, category mail and the daily
-- digest. seen_at is set on category follow rows when the follower opens
-- the category. category_mail is immediate, digest or off. The day and count
-- columns hold the per-user daily cap of immediate mails (UTC day as
-- yyyymmdd). discuss_category_queue holds the threads for the next digest.
ALTER TABLE discuss_follows ADD COLUMN seen_at INTEGER;
ALTER TABLE discuss_user_settings ADD COLUMN category_mail TEXT NOT NULL DEFAULT 'immediate';
ALTER TABLE discuss_user_settings ADD COLUMN digest_sent_at INTEGER;
ALTER TABLE discuss_user_settings ADD COLUMN category_mail_day INTEGER;
ALTER TABLE discuss_user_settings ADD COLUMN category_mail_count INTEGER NOT NULL DEFAULT 0;
CREATE TABLE discuss_category_queue (
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  thread_id INTEGER NOT NULL REFERENCES discuss_threads (id) ON DELETE CASCADE,
  queued_at INTEGER NOT NULL,
  PRIMARY KEY (user_id, thread_id)
);
