-- How long a pipeline ran. Its first start and its last end don't say it: a job retried the next
-- day, or a deploy started by hand two hours later, made it last for days, on its page and in the
-- analytics. Its time goes on from the moment a runner takes a job (`running_since`) until its
-- status is no longer `running`: it ended, or waits for someone. `ran_secs` adds those up.
ALTER TABLE ci_pipelines
    ADD COLUMN ran_secs double precision NOT NULL DEFAULT 0,
    ADD COLUMN running_since timestamptz;

-- Those from before, from their jobs, the retried ones too: more than ten seconds in which none
-- waited for a runner nor ran is a stop, and each stretch between two stops counts from the first
-- job that started to the last that ended. Without a stop that is what it was, and so it stays for
-- one whose jobs say nothing.
WITH jobs AS (
    SELECT pipeline_id, coalesce(queued_at, started_at) AS queued_at, started_at, coalesce(finished_at, now()) AS finished_at
      FROM ci_builds
     WHERE coalesce(queued_at, started_at) IS NOT NULL
       AND (finished_at IS NOT NULL OR status IN ('pending', 'running', 'canceling'))
), stops AS (
    SELECT *, queued_at > max(finished_at) OVER (PARTITION BY pipeline_id ORDER BY queued_at, finished_at
                                                 ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) + interval '10 seconds' AS after_stop
      FROM jobs
), stretches AS (
    SELECT *, count(*) FILTER (WHERE after_stop) OVER (PARTITION BY pipeline_id ORDER BY queued_at, finished_at
                                                       ROWS UNBOUNDED PRECEDING) AS stretch
      FROM stops
), ran AS (
    SELECT pipeline_id, sum(secs) AS secs
      FROM (SELECT pipeline_id, EXTRACT(EPOCH FROM max(finished_at) - min(started_at)) AS secs
              FROM stretches GROUP BY pipeline_id, stretch) s
     GROUP BY pipeline_id
)
UPDATE ci_pipelines p SET ran_secs = coalesce(r.secs, EXTRACT(EPOCH FROM p.finished_at - p.started_at), 0)
  FROM ci_pipelines o LEFT JOIN ran r ON r.pipeline_id = o.id
 WHERE p.id = o.id AND p.started_at IS NOT NULL;
UPDATE ci_pipelines SET running_since = now() WHERE status = 'running';
