-- 0009: the Perl parity migration (SPEC sections 7.6 and 10; section 25
-- decision 18). `vehicle_records` is the new `ovms_carmessages`: one row per
-- (vehicle, record code), the record text an app would receive at login, the
-- time it was received (UTC ms), the paranoid flag and the paranoid token
-- that encrypted it. The rows are kept until the vehicle is deleted, so the
-- delete cascades from `vehicles`. `msg` is TEXT (65,535 bytes), the history
-- `data` limit of SPEC section 10.
-- `vehicles` gains the paranoid token (`v_ptoken` in Perl), the time of the
-- latest record (`v_lastupdate`, the source of the MP `T` record) and the
-- module's SIM number (`telephone` in Perl, at most 32 characters).
CREATE TABLE vehicle_records (
  vehicle_id BIGINT NOT NULL,
  code VARCHAR(1) NOT NULL,
  msg TEXT NOT NULL,
  msg_time BIGINT NOT NULL,
  paranoid BIGINT NOT NULL,
  ptoken VARCHAR(255) NOT NULL,
  PRIMARY KEY (vehicle_id, code),
  CONSTRAINT vehicle_records_vehicle FOREIGN KEY (vehicle_id) REFERENCES vehicles (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
ALTER TABLE vehicles ADD COLUMN ptoken VARCHAR(255) NOT NULL DEFAULT '';
ALTER TABLE vehicles ADD COLUMN last_update BIGINT;
ALTER TABLE vehicles ADD COLUMN phone VARCHAR(32) NOT NULL DEFAULT '';
