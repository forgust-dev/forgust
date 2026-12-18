-- The engine that made a map, or read a history (`forgust_assay::ENGINE`): after an upgrade
-- whose engine cuts repositories otherwise, the server makes again those an older one left, and
-- shows them until then. `tried`: the newest one that began to, so that a map it cannot make
-- again is tried once.
ALTER TABLE smart_view_maps ADD COLUMN engine integer NOT NULL DEFAULT 0;
ALTER TABLE smart_view_maps ADD COLUMN tried integer NOT NULL DEFAULT 0;
ALTER TABLE smart_view_history ADD COLUMN engine integer NOT NULL DEFAULT 0;
