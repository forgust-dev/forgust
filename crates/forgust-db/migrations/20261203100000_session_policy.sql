-- Session policy (FOR-26): an idle timeout and a maximum lifetime, set by the
-- administrators and applied to every browser session at once.

-- minutes without a request before a session ends; 0: never
ALTER TABLE instance_settings
    ADD COLUMN session_idle_timeout_minutes integer NOT NULL DEFAULT 480
        CHECK (session_idle_timeout_minutes = 0 OR session_idle_timeout_minutes BETWEEN 15 AND 43200),
    -- hours from sign-in; NULL until the server first starts, which takes the
    -- old `security.session_ttl_hours` from its configuration
    ADD COLUMN session_max_lifetime_hours integer
        CHECK (session_max_lifetime_hours BETWEEN 1 AND 8760);

-- When the user last proved who they are in this session (sign-in, or a
-- password check standing in for it). `created_at` stays the sign-in: the
-- maximum lifetime counts from it.
ALTER TABLE sessions ADD COLUMN authenticated_at timestamptz;
UPDATE sessions SET authenticated_at = created_at;
ALTER TABLE sessions ALTER COLUMN authenticated_at SET NOT NULL, ALTER COLUMN authenticated_at SET DEFAULT now();

-- When a session ends under the policy if nothing else happens: the earliest
-- of its expiry, its sign-in plus the maximum lifetime and, with an idle
-- timeout, its last request plus the timeout. Plain SQL with no table, so
-- Postgres inlines it into the queries that call it.
CREATE FUNCTION session_ends_at(created_at timestamptz, last_seen_at timestamptz, expires_at timestamptz,
                                max_lifetime_hours integer, idle_timeout_minutes integer)
RETURNS timestamptz LANGUAGE sql STABLE AS $$
    SELECT LEAST(expires_at,
                 created_at + make_interval(hours => max_lifetime_hours),
                 CASE WHEN idle_timeout_minutes > 0 THEN last_seen_at + make_interval(mins => idle_timeout_minutes) END)
$$;

-- The sessions live under the instance's policy, with when each ends: what
-- signed-in requests and lists read, so none can miss the policy.
CREATE VIEW live_sessions AS
SELECT s.*, e.ends_at
  FROM sessions s
 CROSS JOIN instance_settings i
 CROSS JOIN LATERAL (SELECT session_ends_at(s.created_at, s.last_seen_at, s.expires_at,
                                            i.session_max_lifetime_hours, i.session_idle_timeout_minutes) AS ends_at) e
 WHERE e.ends_at > now();
