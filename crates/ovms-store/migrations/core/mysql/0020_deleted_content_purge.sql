-- 0020 (stage 8, owner decision 2026-12-22 Q1 = C): the deleted-content
-- purge, the MySQL twin of the SQLite file. A purged post keeps its
-- tombstone (deleted_at/deleted_by), so the purge marks the posts it has
-- emptied with purged_at; the sweep's next pass skips them and never
-- starves behind the same rows.
ALTER TABLE discuss_posts ADD COLUMN purged_at BIGINT NULL;
