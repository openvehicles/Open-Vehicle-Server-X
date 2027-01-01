-- 0024: how a vehicle is drawn (SPEC section 33.14). The catalogue
-- id of the picture, the paint as `#rrggbb` and the wheel finish. Null
-- means that the owner has not chosen one.
ALTER TABLE vehicles ADD COLUMN appearance_model TEXT;
ALTER TABLE vehicles ADD COLUMN appearance_paint TEXT;
ALTER TABLE vehicles ADD COLUMN appearance_wheels TEXT;
