-- 0001_initial is the normative CoreStore column list (SPEC section 10).
-- Timestamps are UTC epoch milliseconds (BIGINT) on both engines.
-- username_key and vehicle_key store the lowercased form of the display id.
-- UNIQUE on that column is case-insensitive on SQLite (BINARY) and on
-- MariaDB/MySQL (utf8mb4_bin) because both compare the already-lowercased bytes.
-- Vehicle passwords and TOTP secrets are XChaCha20-Poly1305 ciphertext.
-- The nonce is 24 bytes (VARBINARY). Token and key secrets are SHA-256
-- (VARBINARY(32)). Ciphertext is a BLOB because its length varies.
-- command_audit has no foreign key: it is kept for 90 days after the user
-- or vehicle is deleted (SPEC section 7.4).
-- push_registrations follows Perl ovms_notifies
-- (Open-Vehicle-Server/v3/server/ovms_server.sql lines 134-145):
-- appid varchar(128), pushtype varchar(16), pushkeytype varchar(16),
-- pushkeyvalue varchar(256). The token column is VARCHAR(512) so later FCM
-- tokens fit.

-- sqlx 0.8 hardcodes the migrations table as _sqlx_migrations and has no
-- set_table_name. Core versions stay in the 1.. range. History versions
-- start at 1001 so the two never share a version. Each migrator sets
-- ignore_missing, so a shared database accepts the other set's rows.
-- Timestamps are UTC epoch milliseconds on both engines.
CREATE TABLE users (
  id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
  username VARCHAR(64) NOT NULL,
  username_key VARCHAR(64) NOT NULL,
  email VARCHAR(254),
  email_verified BIGINT NOT NULL,
  password_hash TEXT,
  must_change_password BIGINT NOT NULL,
  disabled BIGINT NOT NULL,
  is_admin BIGINT NOT NULL,
  created_at BIGINT NOT NULL,
  updated_at BIGINT NOT NULL,
  last_login_at BIGINT,
  UNIQUE (username_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE user_identities (
  id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
  user_id BIGINT NOT NULL,
  provider VARCHAR(64) NOT NULL,
  subject VARCHAR(255) NOT NULL,
  created_at BIGINT NOT NULL,
  UNIQUE (provider, subject),
  CONSTRAINT identities_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE user_passkeys (
  id VARCHAR(512) NOT NULL PRIMARY KEY,
  user_id BIGINT NOT NULL,
  name VARCHAR(64) NOT NULL,
  credential BLOB NOT NULL,
  counter BIGINT NOT NULL,
  created_at BIGINT NOT NULL,
  last_used_at BIGINT,
  CONSTRAINT passkeys_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE user_totp (
  user_id BIGINT NOT NULL PRIMARY KEY,
  secret_nonce VARBINARY(24) NOT NULL,
  secret_ciphertext BLOB NOT NULL,
  enabled BIGINT NOT NULL,
  enabled_at BIGINT,
  last_step BIGINT,
  recovery_hashes BLOB NOT NULL,
  recovery_used BIGINT NOT NULL,
  CONSTRAINT totp_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE sessions (
  id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
  user_id BIGINT NOT NULL,
  token_hash VARBINARY(32) NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  last_used_at BIGINT NOT NULL,
  UNIQUE (token_hash),
  CONSTRAINT sessions_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE refresh_tokens (
  id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
  user_id BIGINT NOT NULL,
  family_id VARCHAR(64) NOT NULL,
  token_hash VARBINARY(32) NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  rotated_at BIGINT,
  revoked BIGINT NOT NULL,
  UNIQUE (token_hash),
  CONSTRAINT refresh_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE api_keys (
  id VARCHAR(64) NOT NULL PRIMARY KEY,
  user_id BIGINT NOT NULL,
  name VARCHAR(64) NOT NULL,
  key_format VARCHAR(8) NOT NULL,
  secret_hash VARBINARY(32) NOT NULL,
  permissions VARCHAR(128) NOT NULL,
  expires_at BIGINT,
  created_at BIGINT NOT NULL,
  last_used_at BIGINT,
  UNIQUE (secret_hash),
  CONSTRAINT api_keys_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE email_tokens (
  id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
  user_id BIGINT NOT NULL,
  purpose VARCHAR(32) NOT NULL,
  token_hash VARBINARY(32) NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  used_at BIGINT,
  UNIQUE (token_hash),
  CONSTRAINT email_tokens_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE vehicles (
  id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
  vehicle_id VARCHAR(32) NOT NULL,
  vehicle_key VARCHAR(32) NOT NULL,
  owner_id BIGINT NOT NULL,
  name VARCHAR(64),
  password_nonce VARBINARY(24) NOT NULL,
  password_ciphertext BLOB NOT NULL,
  is_public BIGINT NOT NULL,
  disabled BIGINT NOT NULL,
  created_at BIGINT NOT NULL,
  updated_at BIGINT NOT NULL,
  UNIQUE (vehicle_key),
  CONSTRAINT vehicles_owner FOREIGN KEY (owner_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE push_registrations (
  id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
  user_id BIGINT NOT NULL,
  vehicle_id BIGINT NOT NULL,
  app_id VARCHAR(128) NOT NULL,
  push_type VARCHAR(16) NOT NULL,
  key_type VARCHAR(16) NOT NULL,
  token VARCHAR(512) NOT NULL,
  active BIGINT NOT NULL,
  created_at BIGINT NOT NULL,
  updated_at BIGINT NOT NULL,
  UNIQUE (user_id, vehicle_id, app_id),
  CONSTRAINT push_user FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE,
  CONSTRAINT push_vehicle FOREIGN KEY (vehicle_id) REFERENCES vehicles (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

-- command_id is the command UUID. Password-reveal and history rows leave it null.
CREATE TABLE command_audit (
  id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
  created_at BIGINT NOT NULL,
  vehicle_id VARCHAR(32) NOT NULL,
  vehicle_key VARCHAR(32) NOT NULL,
  username VARCHAR(64),
  interface VARCHAR(32) NOT NULL,
  text VARCHAR(512) NOT NULL,
  code BIGINT,
  params VARCHAR(512),
  result BIGINT,
  output TEXT,
  command_id VARCHAR(36) NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE INDEX sessions_expires ON sessions (expires_at);
CREATE INDEX refresh_tokens_family ON refresh_tokens (family_id);
CREATE INDEX refresh_tokens_expires ON refresh_tokens (expires_at);
CREATE INDEX api_keys_owner ON api_keys (user_id);
CREATE INDEX api_keys_expires ON api_keys (expires_at);
CREATE INDEX email_tokens_expires ON email_tokens (expires_at);
CREATE INDEX vehicles_owner_idx ON vehicles (owner_id);
CREATE INDEX push_vehicle_idx ON push_registrations (vehicle_id);
CREATE INDEX command_audit_created ON command_audit (created_at);
CREATE INDEX command_audit_vehicle ON command_audit (vehicle_key, created_at);
CREATE INDEX command_audit_command ON command_audit (command_id);
