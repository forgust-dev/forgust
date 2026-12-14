-- a workflow job's `outputs:`, as its Forgust runner reported them: what the
-- jobs that need it read (`needs.<job>.outputs.NAME`)
ALTER TABLE ci_builds ADD COLUMN outputs jsonb;
