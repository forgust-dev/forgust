-- A runner added to run its jobs on its machine itself, without Docker: the
-- command that installs it is another one, and it needs a tag. Which jobs it
-- gets still depends on what its machine says (ci_runner_machines.executors).
ALTER TABLE ci_runners ADD COLUMN host boolean NOT NULL DEFAULT false;
