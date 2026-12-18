-- A workflow job without an image runs on a host runner's shell executor
-- only (RUN-10); the others on any executor that runs images. No job before
-- this one lacks an image: nothing to fill in.
ALTER TABLE ci_builds ADD COLUMN host boolean NOT NULL DEFAULT false;
ALTER TABLE ci_pending_jobs ADD COLUMN host boolean NOT NULL DEFAULT false;
