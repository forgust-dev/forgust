-- The engine that made a map, or read a history (`forgust_assay::ENGINE`): after an upgrade
-- whose engine cuts repositories otherwise, the server makes again those an older one left, and
-- shows them until then.
ALTER TABLE smart_view_maps ADD COLUMN engine integer NOT NULL DEFAULT 0;
ALTER TABLE smart_view_history ADD COLUMN engine integer NOT NULL DEFAULT 0;
