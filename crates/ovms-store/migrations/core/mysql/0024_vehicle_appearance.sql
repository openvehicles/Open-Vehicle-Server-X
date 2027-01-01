-- 0024: how a vehicle is drawn (SPEC section 33.14), the MySQL
-- twin of the SQLite file. The catalogue
-- id of the picture, the paint as `#rrggbb` and the wheel finish. Null
-- means that the owner has not chosen one.
ALTER TABLE vehicles ADD COLUMN appearance_model VARCHAR(64) NULL;
ALTER TABLE vehicles ADD COLUMN appearance_paint VARCHAR(7) NULL;
ALTER TABLE vehicles ADD COLUMN appearance_wheels VARCHAR(64) NULL;
