-- SPEC §26.13: the access a ticket's opener offers the assignee. Both NULL
-- means no offer; a perms value is one of `read` and `read,command`, and the
-- hours are 24, 48 or 168. The grant itself is a vehicle_grants row with
-- ticket_id set, created when the ticket gets an assignee.
ALTER TABLE discuss_threads ADD COLUMN support_access_perms VARCHAR(16) NULL;
ALTER TABLE discuss_threads ADD COLUMN support_access_hours INT NULL;
