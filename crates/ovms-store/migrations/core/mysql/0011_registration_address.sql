-- 0011: the registration address (SPEC section 9.1). `auth.register` and an
-- OIDC first sign-in store the source address, after trusted-proxy
-- processing. The daily sweeper sets it to NULL 90 days after created_at.
-- Nullable: an account created by an admin, the bootstrap or an import has
-- none, and a swept one has none again.
ALTER TABLE users ADD COLUMN registration_address VARCHAR(64);
