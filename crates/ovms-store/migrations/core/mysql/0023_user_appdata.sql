-- 0023 (SPEC §10, §33.9): the app settings store, the MySQL twin of the
-- SQLite file. One row per user and key; `data` holds the JSON value as
-- compact text. MEDIUMTEXT, not TEXT: `[limits] appdata_bytes` is
-- configurable, and its 65,536 default is one byte past TEXT's reach.
CREATE TABLE user_appdata (
  user_id BIGINT NOT NULL,
  `key` VARCHAR(64) NOT NULL,
  version BIGINT NOT NULL,
  data MEDIUMTEXT NOT NULL,
  updated_at BIGINT NOT NULL,
  PRIMARY KEY (user_id, `key`),
  CONSTRAINT user_appdata_user_fk FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
