-- 0004: the pending email change (stage 3, review S5/S6; SPEC section 9.1
-- "Email change"). `me.update` parks a newly requested address here until
-- its confirmation link is used by `auth.verifyEmail`; the account's live
-- `email` stays in place and verified until then. NULL means no pending
-- change. The value is stored lower-cased, like `email`.
ALTER TABLE users ADD COLUMN pending_email VARCHAR(254) NULL;