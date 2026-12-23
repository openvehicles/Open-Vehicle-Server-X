-- 0009: the Perl parity migration (SPEC sections 7.6 and 10; section 25
-- decision 18). `vehicle_records` is the new `ovms_carmessages`: one row per
-- (vehicle, record code), the record text an app would receive at login, the
-- time it was received (UTC ms), the paranoid flag and the paranoid token
-- that encrypted it. The rows are kept until the vehicle is deleted, so the
-- delete cascades from `vehicles`.
-- `vehicles` gains the paranoid token (`v_ptoken` in Perl), the time of the
-- latest record (`v_lastupdate`, the source of the MP `T` record) and the
-- module's SIM number (`telephone` in Perl, at most 32 characters).
CREATE TABLE vehicle_records (
  vehicle_id INTEGER NOT NULL REFERENCES vehicles (id) ON DELETE CASCADE,
  code TEXT NOT NULL,
  msg TEXT NOT NULL,
  msg_time INTEGER NOT NULL,
  paranoid INTEGER NOT NULL,
  ptoken TEXT NOT NULL,
  PRIMARY KEY (vehicle_id, code)
);
ALTER TABLE vehicles ADD COLUMN ptoken TEXT NOT NULL DEFAULT '';
ALTER TABLE vehicles ADD COLUMN last_update INTEGER;
ALTER TABLE vehicles ADD COLUMN phone TEXT NOT NULL DEFAULT '';
