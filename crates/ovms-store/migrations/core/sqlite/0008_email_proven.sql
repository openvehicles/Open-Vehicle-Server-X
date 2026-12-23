-- 0008: what proves the account's email address (stage 4, SB-6; SPEC
-- sections 9.1 and 9.2). An OIDC profile links to an existing account by
-- email only when that account's address was proven: a verification or
-- reset mail completed, or an admin set the address. `email_verified` alone
-- cannot tell that apart, because with `email_verification = off` a
-- self-registered address is marked verified without any proof.
-- 1 marks a proven address; a self-registered account stays 0.
-- Existing rows: an address counts as proven when it was verified on an
-- account that no self-registration created. A verified self-registration
-- predating this column cannot be told apart from one made under `off`, so
-- it starts unproven and is proven again by a verification or reset mail,
-- or by an admin re-setting the address — the conservative side of the
-- account takeover this column closes.
ALTER TABLE users ADD COLUMN email_proven INTEGER NOT NULL DEFAULT 0;
UPDATE users SET email_proven = 1 WHERE email_verified = 1 AND self_registered = 0;
