-- no-transaction
-- The jobs of a `concurrency` group that hold it, wait for it or may run
-- again: a few, when the group's ended jobs only grow in number. A query
-- uses it when it names statuses of this list. Built CONCURRENTLY (so
-- outside a transaction, one statement a file): a plain CREATE INDEX holds
-- every write to ci_builds until it is built. IF NOT EXISTS: a build cut
-- short is done again on the next start (`forgust_db::migrate`).
CREATE INDEX CONCURRENTLY IF NOT EXISTS ci_builds_group_live_idx ON ci_builds (project_id, resource_group)
 WHERE resource_group IS NOT NULL AND status IN ('created', 'waiting_for_resource', 'pending', 'preparing', 'running', 'canceling');
