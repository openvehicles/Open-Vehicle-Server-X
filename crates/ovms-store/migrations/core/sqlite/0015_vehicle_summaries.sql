-- 0015: the stored module summaries of a vehicle (SPEC §8.6). `vehicle_key` is
-- the lower-cased canonical vehicle id and carries no foreign key, because
-- the rows go with the vehicle in code, in the same transaction as the
-- delete (SPEC §9.1), the way `vehicle_grants` does. `source` is `mp`,
-- `mqtt` or `upload`. `username` and `interface` are kept as text and may
-- be NULL. `output` is the command output, at most 65,000 bytes. The
-- server keeps the newest `limits.module_summaries_per_vehicle` per
-- vehicle and deletes the oldest beyond the limit in the same transaction
-- as the insert.
CREATE TABLE vehicle_summaries (
  id INTEGER PRIMARY KEY,
  vehicle_key TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  source TEXT NOT NULL,
  username TEXT,
  interface TEXT,
  output TEXT NOT NULL
);
CREATE INDEX vehicle_summaries_vehicle ON vehicle_summaries (vehicle_key, id);
