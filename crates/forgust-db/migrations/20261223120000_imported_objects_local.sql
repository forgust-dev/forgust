-- Whether an issue or a merge request here is one an import brought: asked on each page whose
-- texts name some by their number, or by their address on the forge they come from.
CREATE INDEX imported_objects_local_idx ON imported_objects (project_id, kind, local_id);
