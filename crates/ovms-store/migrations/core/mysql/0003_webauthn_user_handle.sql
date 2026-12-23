-- 0003: the WebAuthn user handle (stage 3, decision D3-7). One random
-- 16-byte handle per account, generated lazily at the first passkey
-- enrolment, stored as raw bytes, never shown or logged. It is the `user.id`
-- the authenticator stores with the credential; NULL means "no passkey
-- enrolment yet".
ALTER TABLE users ADD COLUMN webauthn_user_handle VARBINARY(16) NULL;