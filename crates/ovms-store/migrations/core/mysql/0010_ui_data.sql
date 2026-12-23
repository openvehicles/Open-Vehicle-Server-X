-- 0010: the UI-data and email-target migration (SPEC sections 7.6, 9.2, 11;
-- section 25 decisions 19 and 21). `vehicles` gains `disconnected_at`, the
-- time the last module session ended, kept with the persisted vehicle state.
-- `push_registrations` gains the last delivery attempt (`last_used_at`,
-- `last_error`) and, for the mail channel, `verified` (existing rows were in
-- use before the confirmation rule, so they stay verified). `email_tokens`
-- gains `target_id`, the push registration a `push_target` token confirms.
ALTER TABLE vehicles ADD COLUMN disconnected_at BIGINT;
ALTER TABLE push_registrations ADD COLUMN last_used_at BIGINT;
ALTER TABLE push_registrations ADD COLUMN last_error VARCHAR(200);
ALTER TABLE push_registrations ADD COLUMN verified BIGINT NOT NULL DEFAULT 1;
ALTER TABLE email_tokens ADD COLUMN target_id BIGINT;
