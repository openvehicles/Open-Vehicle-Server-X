-- 0007: recent re-authentication (stage 4; SPEC sections 9.2, 10, 14).
-- `auth_time` holds the Unix time, in SECONDS, of the last interactive
-- credential check (password with TOTP, passkey, or OIDC sign-in). NULL
-- means a session from before this feature: it counts as too old until the
-- next `auth.reauth` or sign-in. `client_address` is the client address
-- after trusted proxies and `user_agent` the User-Agent header, both cut at
-- 256 octets (SPEC section 14); both are NULL for the rows that predate the
-- feature. A rotated refresh-token row copies all three from the row it
-- replaces, so the family keeps its `auth_time`.
-- `refresh_tokens.last_used_at` is the last rotation of the family, in
-- epoch milliseconds like the other timestamps on both engines.
ALTER TABLE sessions ADD COLUMN auth_time BIGINT NULL;
ALTER TABLE sessions ADD COLUMN client_address TEXT NULL;
ALTER TABLE sessions ADD COLUMN user_agent TEXT NULL;
ALTER TABLE refresh_tokens ADD COLUMN auth_time BIGINT NULL;
ALTER TABLE refresh_tokens ADD COLUMN client_address TEXT NULL;
ALTER TABLE refresh_tokens ADD COLUMN user_agent TEXT NULL;
ALTER TABLE refresh_tokens ADD COLUMN last_used_at BIGINT NULL;
