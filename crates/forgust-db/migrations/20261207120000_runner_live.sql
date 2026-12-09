-- What a Forgust runner's machine is doing, for the runner pages: its name, its
-- executors and their free slots (from its Hello and Capacity messages), and
-- when its connection started and ended. In the database rather than in the
-- server's memory: any server process answers for a runner connected to another.
ALTER TABLE ci_runner_managers
    ADD COLUMN name text NOT NULL DEFAULT '',
    ADD COLUMN executors jsonb,
    ADD COLUMN connected_at timestamptz,
    ADD COLUMN disconnected_at timestamptz;

