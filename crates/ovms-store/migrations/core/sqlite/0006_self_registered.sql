-- 0006: account provenance for the 7-day purge (stage 3, review S2; SPEC
-- section 9.1). 1 marks an account created by self-registration
-- (`auth.register`) or by an OIDC first sign-in. Admin-created, bootstrap,
-- demo and imported accounts stay 0, and the sweeper never purges them.
-- Existing rows are 0: they were not created by those two paths.
ALTER TABLE users ADD COLUMN self_registered INTEGER NOT NULL DEFAULT 0;
