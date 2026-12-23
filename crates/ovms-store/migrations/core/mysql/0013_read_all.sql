-- SPEC §26.12: the watermark of "Mark all read". A thread is unread when
-- its newest visible post is newer than the greater of the thread's own
-- read marker and this watermark. NULL keeps section 26.6's rule.
ALTER TABLE discuss_user_settings ADD COLUMN read_all_post_id BIGINT NULL;

-- The category thread list pages by (pinned, last_post_at, id) and counts
-- with the same filters. The 0012 index leads with `kind`, so that scan
-- walks every forum thread before it reaches one category. This one leads
-- with the category.
CREATE INDEX discuss_threads_category ON discuss_threads (category_id, kind, pinned, last_post_at, id);
