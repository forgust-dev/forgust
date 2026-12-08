-- Per-phase timings of a Forgust runner's job (RUN-7, RUN-13): the phases in
-- the order they started, `[{"kind": "image_pull", "at": <unix ms>}, ...]`,
-- with `id` on a step's. A phase ends when the next starts, the last when the
-- job finishes. Null for gitlab-runner's jobs. A nullable column without a
-- default: no table rewrite.
ALTER TABLE ci_builds ADD COLUMN phases jsonb;
