-- 0023 (SPEC §10, §33.9): the app settings store. One row per user and
-- key; `data` holds the JSON value as compact text, `version` is 1 on
-- creation and grows by 1 at each write, and `updated_at` is the time of
-- the last write. A row goes with its user.
CREATE TABLE user_appdata (
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  "key" TEXT NOT NULL,
  version INTEGER NOT NULL,
  data TEXT NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (user_id, "key")
);
