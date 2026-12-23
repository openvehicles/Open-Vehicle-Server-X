-- 0005: the legacy v1 token columns (stage 3 round s5a, SPEC section 8.3).
-- `api_keys` stores the mapped permission words, which cannot be turned back
-- into the permit text the caller sent (`v2` and `mqtt` both map to `v2`).
-- `legacy_permit` keeps that text, `legacy_purpose` keeps the purpose, and
-- `legacy_tail` keeps the last 4 characters so `GET /api/token` can mask the
-- token without storing the secret. All three are NULL for modern keys.
ALTER TABLE api_keys ADD COLUMN legacy_permit VARCHAR(256) NULL;
ALTER TABLE api_keys ADD COLUMN legacy_purpose VARCHAR(256) NULL;
ALTER TABLE api_keys ADD COLUMN legacy_tail VARCHAR(4) NULL;
