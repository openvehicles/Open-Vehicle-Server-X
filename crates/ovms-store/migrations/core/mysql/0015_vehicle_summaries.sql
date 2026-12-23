-- 0015: the stored module summaries of a vehicle, the MySQL twin of the SQLite
-- file (SPEC §8.6). `vehicle_key` carries no foreign key: the rows go with
-- the vehicle in code, in the same transaction as the delete (SPEC §9.1).
CREATE TABLE vehicle_summaries (
  id BIGINT PRIMARY KEY AUTO_INCREMENT,
  vehicle_key VARCHAR(32) NOT NULL,
  created_at BIGINT NOT NULL,
  source VARCHAR(8) NOT NULL,
  username VARCHAR(64),
  interface VARCHAR(16),
  output TEXT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
CREATE INDEX vehicle_summaries_vehicle ON vehicle_summaries (vehicle_key, id);
