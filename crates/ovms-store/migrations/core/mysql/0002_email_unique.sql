-- 0002: users.email is unique without regard to case (owner 2026-12-14,
-- superseding SPEC section 10 "email is not unique"). The store lowercases
-- every address before it is written, so the unique index on the stored
-- bytes makes the uniqueness case-insensitive on both engines. NULL stays
-- "no address" and many rows may hold it.
UPDATE users SET email = LOWER(email) WHERE email IS NOT NULL;
CREATE UNIQUE INDEX users_email_key ON users (email);