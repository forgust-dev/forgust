import { Link, useSearchParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { api, bytes, timeAgo, type S } from "../../api/client";
import { Card, Q, Stat } from "../../components/ui";
import { Select } from "../../components/controls";
import { ColumnChart, Distribution, Gantt, LineChart, QueueTimes, day, percent, points, span } from "../../components/charts";
import { criticalPath, pipelineQuery } from "./ci/Pipelines";
import type { Ctx } from "./Project";
import type { Period, Scope } from "./Analytics";

const KINDS: { value: S["RefKind"]; label: string }[] = [
  { value: "all", label: "Every ref" },
  { value: "default", label: "Default branch" },
  { value: "merge_request", label: "Merge requests" },
  { value: "tag", label: "Tags" },
  { value: "other", label: "Other branches" },
];


const PHASE_NAME: Record<string, string> = {
  prepare: "Prepare",
  image_pull: "Image pull",
  services: "Services",
  cache_restore: "Restore caches",
  artifacts_download: "Download artifacts",
  step: "Steps",
  cache_save: "Save caches",
  artifacts_upload: "Upload artifacts",
  cleanup: "Clean up",
};
/** A project's CI over the period: pipelines, jobs, stages, runner wait, artifacts. */
export function CiTab({ scope, days }: { scope: Scope; days: Period }) {
  const [params, setParams] = useSearchParams();
  const kind = KINDS.find((k) => k.value === params.get("ref"))?.value ?? "all";
  const setKind = (k: S["RefKind"]) =>
    setParams(
      (p) => {
        if (k === "all") p.delete("ref");
        else p.set("ref", k);
        return p;
      },
      { replace: true },
    );
  const q = useQuery({
    queryKey: ["analytics", scope.api, "ci", days, kind],
    queryFn: () => api.get<S["CiAnalytics"]>(`${scope.api}/analytics/ci?days=${days}&ref_kind=${kind}`),
    placeholderData: (prev) => prev,
  });
  return (
    <>
      <div className="analytics-filters">
        <Select label="Pipelines of" value={kind} onChange={(k) => setKind(k as S["RefKind"])} options={KINDS} style={{ width: 200 }} />
      </div>
      <Q q={q}>
        {(c) => {
          const pl = c.pipelines;
          const weeks = c.weeks.map((w) => ({ ...w, label: day(w.week) }));
          return (
            <>
              <div className="stat-grid analytics-stats">
                <Stat
                  label="Pipelines"
                  value={pl.total}
                  hint={`${pl.success} passed · ${pl.failed} failed · ${pl.other} other`}
                  to={scope.ctx ? `${scope.web}/-/pipelines` : undefined}
                />
                <Stat label="Success rate" value={percent(pl.success, pl.success + pl.failed)} hint="of the pipelines that passed or failed" />
                <Stat
                  label="Duration"
                  value={pl.duration.count ? span(pl.duration.p50) : "–"}
                  hint={pl.duration.count ? `median · 95 % within ${span(pl.duration.p95)}` : "none finished yet"}
                />
                <Stat
                  label="Waiting for a runner"
                  value={c.queue.length ? span(Math.max(...c.queue.map((x) => x.wait.p50 ?? 0))) : "–"}
                  hint={c.queue.length ? "median, for the slowest tags" : "no job picked up yet"}
                />
              </div>
              <div className="analytics-grid">
                <Card title="Pipelines">
                  <ColumnChart
                    title="Per week"
                    sub={`${pl.total} in the period`}
                    stacked
                    per="week"
                    series={[
                      { label: "Passed", tone: "ok" },
                      { label: "Failed", tone: "danger" },
                      { label: "Other", tone: "neutral" },
                    ]}
                    points={weeks.map((w) => ({ label: w.label, values: [w.success, w.failed, w.other] }))}
                  />
                </Card>
                <Card title="Duration">
                  <LineChart
                    title="Per week"
                    per="week"
                    series={[
                      { label: "Median", tone: "info" },
                      { label: "95th percentile", tone: "neutral" },
                    ]}
                    points={weeks.map((w) => ({ label: w.label, values: [w.duration_p50 ?? null, w.duration_p95 ?? null] }))}
                    format={span}
                  />
                </Card>
                <Card title="Failing jobs">
                  {c.failing.length === 0 ? (
                    <p className="small muted" style={{ margin: 0 }}>
                      No job failed in this period.
                    </p>
                  ) : (
                    <div className="analytics-table" role="table" aria-label="Failing jobs">
                      {c.failing.map((j) => (
                        <div className="item small" role="row" key={j.name}>
                          <span className="grow ellipsis" role="cell">
                            <span className="mono-ish">{j.name}</span> <span className="faint">{j.stage}</span>
                          </span>
                          <span className="muted" role="cell">
                            {j.failed} of {j.runs} failed{j.allowed_failures ? ` · ${j.allowed_failures} allowed` : ""}
                          </span>
                          <span className="mono" role="cell">
                            {percent(j.failed + j.allowed_failures, j.runs)}
                          </span>
                        </div>
                      ))}
                    </div>
                  )}
                </Card>
                <Card title="Slowest jobs">
                  <Distribution
                    label="Slowest jobs, median duration"
                    format={span}
                    rows={c.slowest.map((j) => ({ key: j.name, label: <span className="mono-ish">{j.name}</span>, value: j.duration.p50 ?? 0 }))}
                  />
                </Card>
                <Card title="Stages">
                  <Distribution label="Stages, median duration" format={span} rows={c.stages.map((s) => ({ key: s.stage, label: s.stage, value: s.duration.p50 ?? 0 }))} />
                </Card>
                {c.phases.length > 0 && (
                  <Card title="Forgust runner phases">
                    <Distribution
                      label="Phases of Forgust runners' jobs, median duration per job"
                      format={span}
                      rows={c.phases.map((p) => ({ key: p.phase, label: PHASE_NAME[p.phase] ?? p.phase, value: p.duration.p50 ?? 0 }))}
                    />
                  </Card>
                )}
                <Card title="Waiting for a runner">
                  {c.queue.length === 0 ? (
                    <p className="small muted" style={{ margin: 0 }}>
                      No job was picked up in this period.
                    </p>
                  ) : (
                    <QueueTimes label="Waiting for a runner, by tags" rows={c.queue} />
                  )}
                </Card>
                <Card title="Artifacts">
                  <ColumnChart
                    title="Uploaded per week"
                    per="week"
                    sub={bytes(weeks.reduce((n, w) => n + w.artifact_bytes, 0))}
                    series={[{ label: "Artifacts", tone: "neutral" }]}
                    points={weeks.map((w) => ({ label: w.label, values: [w.artifact_bytes] }))}
                    format={bytes}
                  />
                </Card>
                {c.caches && <Caches c={c.caches} weeks={weeks} />}
                {scope.ctx && <CriticalPath ctx={scope.ctx} iid={c.latest_default_pipeline_iid} />}
              </div>
              <p className="small faint" style={{ margin: 0 }}>
                Forgust&apos;s own pipelines (dependency updates, scanners, AI review) and child pipelines are not counted; a retried job counts by its latest attempt. Job logs are
                not counted in the artifacts.
              </p>
            </>
          );
        }}
      </Q>
    </>
  );
}

/** Forgust runners' caches: where restores came from, and what was saved. */
function Caches({ c, weeks }: { c: S["CacheTotals"]; weeks: (S["CiWeek"] & { label: string })[] }) {
  const restores = c.hits_host + c.hits_shared + c.misses + c.failed;
  return (
    <Card title="Caches">
      <ColumnChart
        title="Restores per week"
        per="week"
        sub={restores ? `${percent(c.hits_host + c.hits_shared, restores)} hits` : "none"}
        stacked
        series={[
          { label: "From the runner's host", tone: "ok" },
          { label: "From the server", tone: "info" },
          { label: "Missed", tone: "neutral" },
        ]}
        points={weeks.map((w) => ({ label: w.label, values: [w.cache_hits_host, w.cache_hits_shared, w.cache_misses] }))}
      />
      <ColumnChart
        title="Saved per week"
        per="week"
        sub={bytes(c.saved_bytes)}
        series={[{ label: "Caches", tone: "neutral" }]}
        points={weeks.map((w) => ({ label: w.label, values: [w.cache_saved_bytes] }))}
        format={bytes}
      />
      <p className="small muted" style={{ margin: 0 }}>
        {bytes(c.restored_bytes)} restored. The server keeps {c.shared_keys} {c.shared_keys === 1 ? "cache" : "caches"} ({bytes(c.shared_bytes)}) for every runner
        to share{c.failed ? `; ${c.failed} ${c.failed === 1 ? "restore" : "restores"} failed and the job went on without it` : ""}.
      </p>
    </Card>
  );
}

/** The jobs that set how long the newest passing pipeline of the default branch took. */
function CriticalPath({ ctx, iid }: { ctx: Ctx; iid?: number | null }) {
  const q = useQuery({ ...pipelineQuery(ctx.p.id, iid ?? 0), enabled: iid != null });
  const path = q.data ? criticalPath(q.data.jobs) : [];
  return (
    <Card
      title="Critical path"
      actions={
        iid != null && (
          <Link className="small" to={`${ctx.web}/-/pipelines/${iid}`}>
            Pipeline #{iid}
          </Link>
        )
      }
    >
      {iid == null ? (
        <p className="small muted" style={{ margin: 0 }}>
          No pipeline of the default branch has passed yet.
        </p>
      ) : path.length === 0 ? (
        <p className="small muted" style={{ margin: 0 }}>
          {q.isLoading ? "Loading…" : "The jobs of this pipeline have no times."}
        </p>
      ) : (
        <Gantt
          label="Critical path of the newest passing pipeline of the default branch"
          format={span}
          rows={path.map((j) => ({
            key: String(j.id),
            label: (
              <Link to={`${ctx.web}/-/jobs/${j.id}`} className="mono-ish">
                {j.name}
              </Link>
            ),
            start: new Date(j.started_at as string).getTime(),
            end: new Date(j.finished_at as string).getTime(),
          }))}
        />
      )}
    </Card>
  );
}

/** A project's coverage over the period: the default branch per day, each job's, each tag's. */
export function CoverageTab({ ctx, days }: { ctx: Ctx; days: Period }) {
  const q = useQuery({
    queryKey: ["analytics", ctx.p.id, "coverage", days],
    queryFn: () => api.get<S["CoverageHistory"]>(`/projects/${ctx.p.id}/analytics/coverage?days=${days}`),
    placeholderData: (prev) => prev,
  });
  return (
    <Q q={q}>
      {(c) => {
        const first = c.days[0];
        const last = c.days[c.days.length - 1];
        const value = (p?: S["CoveragePoint"]) => p?.percent ?? null;
        const change = first && last && first !== last ? (value(last) ?? 0) - (value(first) ?? 0) : null;
        const label = day;
        const hasLines = c.days.some((d) => d.lines);
        const hasLogs = c.days.some((d) => d.coverage != null);
        if (c.days.length === 0 && c.tags.length === 0)
          return (
            <Card>
              <p className="small muted" style={{ margin: 0 }}>
                No pipeline of the default branch reported a coverage in this period. A job reports one with the <code>coverage</code> keyword (read from its log) or a{" "}
                <code>coverage_report</code> artifact (Cobertura or JaCoCo).
              </p>
            </Card>
          );
        return (
          <>
            <div className="stat-grid analytics-stats">
              <Stat
                label="Coverage"
                value={percent(value(last))}
                hint={
                  last
                    ? `${hasLines && last.lines ? `${last.covered} of ${last.lines} lines · ` : ""}pipeline #${last.pipeline_iid}, ${timeAgo(last.finished_at)}`
                    : "none in this period"
                }
                to={last ? `${ctx.web}/-/pipelines/${last.pipeline_iid}` : undefined}
              />
              <Stat label="Change" value={change == null ? "–" : points(change)} hint={first ? `since ${label(first.day)}` : "nothing to compare"} />
              {hasLines && hasLogs && <Stat label="From job logs" value={percent(last?.coverage)} hint="average of the jobs' coverage keyword" />}
            </div>
            <div className="analytics-grid">
              <Card title="Default branch">
                <LineChart
                  title="Per day"
                  series={[...(hasLines ? [{ label: "Lines", tone: "ok" as const }] : []), ...(hasLogs ? [{ label: "Job logs", tone: "info" as const }] : [])]}
                  points={c.days.map((d) => ({
                    label: label(d.day),
                    values: [...(hasLines ? [d.lines ? (d.percent ?? null) : null] : []), ...(hasLogs ? [d.coverage ?? null] : [])],
                  }))}
                  format={(v) => percent(v)}
                  fromZero={false}
                  top={100}
                />
              </Card>
              {c.jobs.length > 0 && (
                <Card title="By job">
                  <div className="analytics-table" role="table" aria-label="Coverage by job">
                    {c.jobs.map((j) => {
                      const a = j.days[0];
                      const b = j.days[j.days.length - 1];
                      const d = b.coverage - a.coverage;
                      return (
                        <div className="item small" role="row" key={j.name}>
                          <span className="grow mono-ish ellipsis" role="cell">
                            {j.name}
                          </span>
                          <span className="muted" role="cell">
                            {j.days.length > 1 ? points(d) : ""}
                          </span>
                          <span className="mono" role="cell">
                            {percent(b.coverage)}
                          </span>
                        </div>
                      );
                    })}
                  </div>
                </Card>
              )}
              {c.tags.length > 0 && (
                <Card title="Tags">
                  <div className="analytics-table" role="table" aria-label="Coverage by tag">
                    {c.tags.map((t) => (
                      <div className="item small" role="row" key={t.tag}>
                        <span className="grow" role="cell">
                          <Link className="ref-chip" to={`${ctx.web}/-/pipelines/${t.pipeline_iid}`}>
                            {t.tag}
                          </Link>
                        </span>
                        <span className="muted" role="cell">
                          {timeAgo(t.finished_at)}
                        </span>
                        <span className="mono" role="cell">
                          {percent(t.percent)}
                        </span>
                      </div>
                    ))}
                  </div>
                </Card>
              )}
            </div>
            <p className="small faint" style={{ margin: 0 }}>
              Lines: from the coverage reports (a line is covered when a job&apos;s tests ran it). Job logs: the average of what the jobs read with the <code>coverage</code>{" "}
              keyword. Per day, the last finished pipeline of the default branch.
            </p>
          </>
        );
      }}
    </Q>
  );
}

/** A group's projects side by side over the period. */
export function ProjectsTab({ scope, days }: { scope: Scope; days: Period }) {
  const q = useQuery({
    queryKey: ["analytics", scope.api, "projects", days],
    queryFn: () => api.get<S["GroupProjects"]>(`${scope.api}/analytics/projects?days=${days}`),
    placeholderData: (prev) => prev,
  });
  return (
    <Q q={q}>
      {(g) =>
        g.projects.length === 0 ? (
          <Card>
            <p className="small muted" style={{ margin: 0 }}>
              No project of this group whose code you can read.
            </p>
          </Card>
        ) : (
          <>
            <Card>
              <div className="table-scroll">
                <table className="table small">
                  <thead>
                    <tr>
                      <th>Project</th>
                      <th className="num">Merged</th>
                      <th className="num">Time to merge</th>
                      <th className="num">Open issues</th>
                      <th className="num">Open MRs</th>
                      <th className="num">Pipelines passed</th>
                      <th className="num">Coverage</th>
                    </tr>
                  </thead>
                  <tbody>
                    {g.projects.map((p) => (
                      <tr key={p.project_id}>
                        <td>
                          <Link to={`/${p.full_path}/-/analytics${days === "90" ? "" : `?days=${days}`}`}>{p.full_path}</Link>
                        </td>
                        <td className="num">{p.merge_requests_merged}</td>
                        <td className="num">{p.time_to_merge_p50 == null ? "–" : span(p.time_to_merge_p50)}</td>
                        <td className="num">{p.open_issues}</td>
                        <td className="num">{p.open_merge_requests}</td>
                        <td className="num" title={`${p.pipelines_success} passed · ${p.pipelines_failed} failed`}>
                          {percent(p.pipelines_success, p.pipelines_success + p.pipelines_failed)}
                        </td>
                        <td className="num">{percent(p.coverage)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </Card>
            <p className="small faint" style={{ margin: 0 }}>
              Projects of this group and its subgroups whose code you can read{g.truncated ? `: the ${g.limit} most active` : ""}. Coverage: the default branch&apos;s latest.
            </p>
          </>
        )
      }
    </Q>
  );
}
