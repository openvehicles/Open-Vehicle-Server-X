-- SPEC §26.12: the watermark of "Mark all read". A thread is unread when
-- its newest visible post is newer than the greater of the thread's own
-- read marker and this watermark. NULL keeps section 26.6's rule.
ALTER TABLE discuss_user_settings ADD COLUMN read_all_post_id BIGINT;
