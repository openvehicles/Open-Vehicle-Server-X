-- 0021: phone push registration over HTTP v2 (SPEC section 33.1), the
-- MySQL twin of the SQLite file. `push_registrations` gains the session
-- or API key that made the row, the optional type filter and label, and
-- `via` (`http-v2` for a row made by that path). All five columns are
-- nullable.
ALTER TABLE push_registrations ADD COLUMN sid VARCHAR(64) NULL;
ALTER TABLE push_registrations ADD COLUMN api_key_id VARCHAR(64) NULL;
ALTER TABLE push_registrations ADD COLUMN types VARCHAR(32) NULL;
ALTER TABLE push_registrations ADD COLUMN name VARCHAR(64) NULL;
ALTER TABLE push_registrations ADD COLUMN via VARCHAR(16) NULL;
-- A sign-out deletes by session and a key delete by key, without a scan.
CREATE INDEX push_registrations_sid ON push_registrations (sid);
CREATE INDEX push_registrations_api_key ON push_registrations (api_key_id);
