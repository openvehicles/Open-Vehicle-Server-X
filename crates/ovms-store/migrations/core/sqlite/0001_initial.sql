-- 0001_initial is the normative CoreStore column list (SPEC section 10).
-- Timestamps are UTC epoch milliseconds (BIGINT / INTEGER) on both engines.
-- username_key and vehicle_key store the lowercased form of the display id.
-- UNIQUE on that column is case-insensitive on SQLite (BINARY) and on
-- MariaDB/MySQL (utf8mb4_bin) because both compare the already-lowercased bytes.
-- Vehicle passwords and TOTP secrets are XChaCha20-Poly1305 ciphertext.
-- The nonce is 24 bytes. Token and key secrets are SHA-256 (32 bytes).
-- command_audit has no foreign key: it is kept for 90 days after the user
-- or vehicle is deleted (SPEC section 7.4).
-- push_registrations follows Perl ovms_notifies
-- (Open-Vehicle-Server/v3/server/ovms_server.sql lines 134-145):
-- appid varchar(128), pushtype varchar(16), pushkeytype varchar(16),
-- pushkeyvalue varchar(256). The token column is 512 so later FCM tokens fit.
-- WAL, foreign_keys and the busy timeout are set on the SQLite connection.


-- sqlx 0.8 hardcodes the migrations table as _sqlx_migrations and has no
-- set_table_name. Core versions stay in the 1.. range. History versions
-- start at 1001 so the two never share a version. Each migrator sets
-- ignore_missing, so a shared database accepts the other set's rows.
-- Timestamps are UTC epoch milliseconds on both engines.
CREATE TABLE users (
  id INTEGER PRIMARY KEY,
  username TEXT NOT NULL,
  username_key TEXT NOT NULL UNIQUE,
  email TEXT,
  email_verified INTEGER NOT NULL,
  password_hash TEXT,
  must_change_password INTEGER NOT NULL,
  disabled INTEGER NOT NULL,
  is_admin INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  last_login_at INTEGER
);

CREATE TABLE user_identities (
  id INTEGER PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  provider TEXT NOT NULL,
  subject TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  UNIQUE (provider, subject)
);

CREATE TABLE user_passkeys (
  id TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  credential BLOB NOT NULL,
  counter INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  last_used_at INTEGER
);

CREATE TABLE user_totp (
  user_id INTEGER PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
  secret_nonce BLOB NOT NULL,
  secret_ciphertext BLOB NOT NULL,
  enabled INTEGER NOT NULL,
  enabled_at INTEGER,
  last_step INTEGER,
  recovery_hashes BLOB NOT NULL,
  recovery_used INTEGER NOT NULL
);

CREATE TABLE sessions (
  id INTEGER PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  token_hash BLOB NOT NULL UNIQUE,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  last_used_at INTEGER NOT NULL
);

CREATE TABLE refresh_tokens (
  id INTEGER PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  family_id TEXT NOT NULL,
  token_hash BLOB NOT NULL UNIQUE,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  rotated_at INTEGER,
  revoked INTEGER NOT NULL
);

CREATE TABLE api_keys (
  id TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  key_format TEXT NOT NULL,
  secret_hash BLOB NOT NULL UNIQUE,
  permissions TEXT NOT NULL,
  expires_at INTEGER,
  created_at INTEGER NOT NULL,
  last_used_at INTEGER
);

CREATE TABLE email_tokens (
  id INTEGER PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  purpose TEXT NOT NULL,
  token_hash BLOB NOT NULL UNIQUE,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  used_at INTEGER
);

CREATE TABLE vehicles (
  id INTEGER PRIMARY KEY,
  vehicle_id TEXT NOT NULL,
  vehicle_key TEXT NOT NULL UNIQUE,
  owner_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  name TEXT,
  password_nonce BLOB NOT NULL,
  password_ciphertext BLOB NOT NULL,
  is_public INTEGER NOT NULL,
  disabled INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE push_registrations (
  id INTEGER PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  vehicle_id INTEGER NOT NULL REFERENCES vehicles (id) ON DELETE CASCADE,
  app_id TEXT NOT NULL,
  push_type TEXT NOT NULL,
  key_type TEXT NOT NULL,
  token TEXT NOT NULL,
  active INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE (user_id, vehicle_id, app_id)
);

-- command_id is the command UUID. Password-reveal and history rows leave it null.
CREATE TABLE command_audit (
  id INTEGER PRIMARY KEY,
  created_at INTEGER NOT NULL,
  vehicle_id TEXT NOT NULL,
  vehicle_key TEXT NOT NULL,
  username TEXT,
  interface TEXT NOT NULL,
  text TEXT NOT NULL,
  code INTEGER,
  params TEXT,
  result INTEGER,
  output TEXT,
  command_id VARCHAR(36)
);

CREATE INDEX sessions_expires ON sessions (expires_at);
CREATE INDEX refresh_tokens_family ON refresh_tokens (family_id);
CREATE INDEX refresh_tokens_expires ON refresh_tokens (expires_at);
CREATE INDEX api_keys_user ON api_keys (user_id);
CREATE INDEX api_keys_expires ON api_keys (expires_at);
CREATE INDEX email_tokens_expires ON email_tokens (expires_at);
CREATE INDEX vehicles_owner ON vehicles (owner_id);
CREATE INDEX push_vehicle ON push_registrations (vehicle_id);
CREATE INDEX command_audit_created ON command_audit (created_at);
CREATE INDEX command_audit_vehicle ON command_audit (vehicle_key, created_at);
CREATE INDEX command_audit_command ON command_audit (command_id);
