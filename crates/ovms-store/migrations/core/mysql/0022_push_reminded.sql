-- 0022: the unused-registration reminder (SPEC section 33.13), the MySQL
-- twin of the SQLite file. `push_registrations` gains the nullable time at
-- which the reminder was handed to the sender. Every upsert of a
-- registration sets it back to null, so renewing clears the reminder.
ALTER TABLE push_registrations ADD COLUMN reminded_at BIGINT NULL;
