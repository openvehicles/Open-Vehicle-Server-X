-- 0018 (SPEC §9.2, §10, stage 7 D16): the session floor, the MySQL twin of
-- the SQLite file. UTC milliseconds; 0 means none.
ALTER TABLE users ADD COLUMN session_floor BIGINT NOT NULL DEFAULT 0;
