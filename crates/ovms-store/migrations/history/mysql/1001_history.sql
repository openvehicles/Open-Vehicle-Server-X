-- sqlx 0.8 hardcodes the migrations table as _sqlx_migrations and has no
-- set_table_name. Core versions stay in the 1.. range. History versions
-- start at 1001 so the two never share a version. Each migrator sets
-- ignore_missing, so a shared database accepts the other set's rows.
-- Timestamps are UTC epoch milliseconds on both engines.
-- HistoryStore: history_records only (SPEC section 7.5).
-- Version 1001 stays clear of core versions.
-- Follows Perl ovms_historicalmessages
-- (Open-Vehicle-Server/v3/server/ovms_server.sql lines 113-124):
-- vehicleid varchar(32), h_recordtype varchar(32), h_recordnumber, h_data,
-- h_expires. record_type is VARCHAR(64), and lifetime is kept beside
-- expires_at. Vehicle ids are globally unique, so the Perl owner column
-- is not repeated.
CREATE TABLE history_records (
  id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
  vehicle_id VARCHAR(32) NOT NULL,
  vehicle_key VARCHAR(32) NOT NULL,
  record_type VARCHAR(64) NOT NULL,
  record_number BIGINT NOT NULL,
  timestamp BIGINT NOT NULL,
  lifetime BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  data TEXT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE INDEX history_lookup ON history_records (vehicle_key, record_type, timestamp);
CREATE INDEX history_expires ON history_records (expires_at);
