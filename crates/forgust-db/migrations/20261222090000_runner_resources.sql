-- The machine a Forgust runner's jobs run on: its CPUs, memory and disks, and
-- how much of them is used, as its last heartbeat said. Null when the runner
-- doesn't say it (an older one).
ALTER TABLE ci_runner_machines ADD COLUMN resources jsonb;
