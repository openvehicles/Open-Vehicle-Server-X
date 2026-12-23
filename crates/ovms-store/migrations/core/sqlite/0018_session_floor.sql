-- 0018 (SPEC §9.2, §10, stage 7 D16): the session floor. A password change
-- sets it to now, and a JWT whose `iat` is before it is refused. Persisted
-- so a restart keeps the revocation. UTC milliseconds; 0 means none.
ALTER TABLE users ADD COLUMN session_floor INTEGER NOT NULL DEFAULT 0;
