import { Link, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery } from "@tanstack/react-query";
import { api, type S } from "../../api/client";
import { ago, size } from "../../words";
import { Card, Q, Stat } from "../../components/ui";
import { Select } from "../../components/controls";
import { ColumnChart, Distribution, LineChart, QueueTimes, day, percent, points, span } from "../../components/charts";
import { criticalPath, pipelineQuery } from "./ci/Pipelines";
import { PHASE } from "./ci/phases";
import { JobsClock } from "./ci/Timeline";
import type { Ctx } from "./Project";
import type { Period, Scope } from "./Analytics";

const KINDS: S["RefKind"][] = ["all", "default", "merge_request", "tag", "other"];

/** A project's CI over the period: pipelines, jobs, runner wait, artifacts. */
export function CiTab({ scope, days }: { scope: Scope; days: Period }) {
  const { t } = useTranslation("analytics");
  const [params, setParams] = useSearchParams();
  const kind = KINDS.find((k) => k === params.get("ref")) ?? "all";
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
        <Select label={t("refs.label")} value={kind} onChange={(k) => setKind(k as S["RefKind"])} options={KINDS.map((value) => ({ value, label: t(`refs.${value}`) }))} style={{ width: 200 }} />
      </div>
      <Q q={q}>
        {(c) => {
          const pl = c.pipelines;
          const weeks = c.weeks.map((w) => ({ ...w, label: day(w.week) }));
          return (
            <>
              <div className="stat-grid analytics-stats">
                <Stat
                  label={t("ci.pipelines")}
                  value={pl.total}
                  hint={t("ci.outcomes", { success: pl.success, failed: pl.failed, other: pl.other })}
                  to={scope.ctx ? `${scope.web}/-/pipelines` : undefined}
                />
                <Stat label={t("ci.success_rate")} value={percent(pl.success, pl.success + pl.failed)} hint={t("ci.success_hint")} />
                <Stat
                  label={t("ci.duration")}
                  value={pl.duration.count ? span(pl.duration.p50) : "–"}
                  hint={pl.duration.count ? t("ci.duration_hint", { span: span(pl.duration.p95) }) : t("ci.none_finished")}
                />
                <Stat
                  label={t("ci.waiting")}
                  value={c.queue.length ? span(Math.max(...c.queue.map((x) => x.wait.p50 ?? 0))) : "–"}
                  hint={t(c.queue.length ? "ci.waiting_hint" : "ci.none_picked")}
                />
              </div>
              <div className="analytics-grid">
                <Card title={t("ci.pipelines")}>
                  <ColumnChart
                    title={t("per_week")}
                    sub={t("ci.in_period", { total: pl.total })}
                    stacked
                    per="week"
                    series={[
                      { label: t("ci.passed"), tone: "ok" },
                      { label: t("ci.failed"), tone: "danger" },
                      { label: t("ci.other"), tone: "neutral" },
                    ]}
                    points={weeks.map((w) => ({ label: w.label, values: [w.success, w.failed, w.other] }))}
                  />
                </Card>
                <Card title={t("ci.duration")}>
                  <LineChart
                    title={t("per_week")}
                    per="week"
                    series={[
                      { label: t("ci.median"), tone: "info" },
                      { label: t("ci.p95"), tone: "neutral" },
                    ]}
                    points={weeks.map((w) => ({ label: w.label, values: [w.duration_p50 ?? null, w.duration_p95 ?? null] }))}
                    format={span}
                  />
                </Card>
                <Card title={t("ci.failing")}>
                  {c.failing.length === 0 ? (
                    <p className="small muted" style={{ margin: 0 }}>
                      {t("ci.none_failed")}
                    </p>
                  ) : (
                    <div className="analytics-table" role="table" aria-label={t("ci.failing")}>
                      {c.failing.map((j) => (
                        <div className="item small" role="row" key={j.name}>
                          <span className="grow ellipsis" role="cell">
                            <span className="mono-ish">{j.name}</span>
                          </span>
                          <span className="muted" role="cell">
                            {t("ci.failed_of", { failed: j.failed, runs: j.runs })}
                            {j.allowed_failures ? ` · ${t("ci.allowed", { n: j.allowed_failures })}` : ""}
                          </span>
                          <span className="mono" role="cell">
                            {percent(j.failed + j.allowed_failures, j.runs)}
                          </span>
                        </div>
                      ))}
                    </div>
                  )}
                </Card>
                <Card title={t("ci.slowest")}>
                  <Distribution
                    label={t("ci.slowest_label")}
                    format={span}
                    rows={c.slowest.map((j) => ({ key: j.name, label: <span className="mono-ish">{j.name}</span>, value: j.duration.p50 ?? 0 }))}
                  />
                </Card>
                {c.phases.length > 0 && (
                  <Card title={t("ci.phases")}>
                    <Distribution
                      label={t("ci.phases_label")}
                      format={span}
                      rows={c.phases.map((p) => ({ key: p.phase, label: PHASE[p.phase] ?? p.phase, value: p.duration.p50 ?? 0 }))}
                    />
                  </Card>
                )}
                <Card title={t("ci.waiting")}>
                  {c.queue.length === 0 ? (
                    <p className="small muted" style={{ margin: 0 }}>
                      {t("ci.none_queued")}
                    </p>
                  ) : (
                    <QueueTimes label={t("ci.by_tags")} rows={c.queue} />
                  )}
                </Card>
                <Card title={t("ci.artifacts")}>
                  <ColumnChart
                    title={t("ci.uploaded")}
                    per="week"
                    sub={size(weeks.reduce((n, w) => n + w.artifact_bytes, 0))}
                    series={[{ label: t("ci.artifacts"), tone: "neutral" }]}
                    points={weeks.map((w) => ({ label: w.label, values: [w.artifact_bytes] }))}
                    format={size}
                  />
                </Card>
                {c.caches && <Caches c={c.caches} weeks={weeks} />}
                {scope.ctx && <CriticalPath ctx={scope.ctx} iid={c.latest_default_pipeline_iid} />}
              </div>
              <p className="small faint" style={{ margin: 0 }}>
                {t("ci.foot")}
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
  const { t } = useTranslation("analytics");
  const restores = c.hits_host + c.hits_shared + c.misses + c.failed;
  return (
    <Card title={t("caches.title")}>
      <ColumnChart
        title={t("caches.restores")}
        per="week"
        sub={restores ? t("caches.hits", { percent: percent(c.hits_host + c.hits_shared, restores) }) : t("caches.none")}
        stacked
        series={[
          { label: t("caches.host"), tone: "ok" },
          { label: t("caches.server"), tone: "info" },
          { label: t("caches.missed"), tone: "neutral" },
        ]}
        points={weeks.map((w) => ({ label: w.label, values: [w.cache_hits_host, w.cache_hits_shared, w.cache_misses] }))}
      />
      <ColumnChart
        title={t("caches.saved")}
        per="week"
        sub={size(c.saved_bytes)}
        series={[{ label: t("caches.title"), tone: "neutral" }]}
        points={weeks.map((w) => ({ label: w.label, values: [w.cache_saved_bytes] }))}
        format={size}
      />
      <p className="small muted" style={{ margin: 0 }}>
        {t("caches.kept", { count: c.shared_keys, restored: size(c.restored_bytes), size: size(c.shared_bytes) })}
        {c.failed ? ` ${t("caches.failed", { count: c.failed })}` : ""}
      </p>
    </Card>
  );
}

/** The jobs that set how long the newest passing pipeline of the default branch took. */
function CriticalPath({ ctx, iid }: { ctx: Ctx; iid?: number | null }) {
  const { t } = useTranslation(["analytics", "common"]);
  const q = useQuery({ ...pipelineQuery(ctx.p.id, iid ?? 0), enabled: iid != null });
  const path = q.data ? criticalPath(q.data.jobs) : [];
  return (
    <Card
      title={t("path.title")}
      actions={
        iid != null && (
          <Link className="small" to={`${ctx.web}/-/pipelines/${iid}`}>
            {t("path.pipeline", { iid })}
          </Link>
        )
      }
    >
      {iid == null ? (
        <p className="small muted" style={{ margin: 0 }}>
          {t("path.none")}
        </p>
      ) : path.length === 0 ? (
        <p className="small muted" style={{ margin: 0 }}>
          {q.isLoading ? t("common:loading") : t("path.no_times")}
        </p>
      ) : (
        <JobsClock web={ctx.web} jobs={path} path={path} />
      )}
    </Card>
  );
}

/** A project's coverage over the period: the default branch per day, each job's, each tag's. */
export function CoverageTab({ ctx, days }: { ctx: Ctx; days: Period }) {
  const { t } = useTranslation("analytics");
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
                <Trans t={t} i18nKey="coverage.empty" components={{ code: <code /> }} />
              </p>
            </Card>
          );
        return (
          <>
            <div className="stat-grid analytics-stats">
              <Stat
                label={t("coverage.title")}
                value={percent(value(last))}
                hint={
                  last
                    ? `${hasLines && last.lines ? `${t("coverage.lines_of", { covered: last.covered, lines: last.lines })} · ` : ""}${t("coverage.from", { iid: last.pipeline_iid, when: ago(last.finished_at) })}`
                    : t("coverage.none")
                }
                to={last ? `${ctx.web}/-/pipelines/${last.pipeline_iid}` : undefined}
              />
              <Stat label={t("coverage.change")} value={change == null ? "–" : points(change)} hint={first ? t("coverage.since", { day: label(first.day) }) : t("coverage.nothing")} />
              {hasLines && hasLogs && <Stat label={t("coverage.from_logs")} value={percent(last?.coverage)} hint={t("coverage.from_logs_hint")} />}
            </div>
            <div className="analytics-grid">
              <Card title={t("coverage.default")}>
                <LineChart
                  title={t("coverage.per_day")}
                  series={[...(hasLines ? [{ label: t("coverage.lines"), tone: "ok" as const }] : []), ...(hasLogs ? [{ label: t("coverage.logs"), tone: "info" as const }] : [])]}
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
                <Card title={t("coverage.by_job")}>
                  <div className="analytics-table" role="table" aria-label={t("coverage.by_job_label")}>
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
                <Card title={t("coverage.tags")}>
                  <div className="analytics-table" role="table" aria-label={t("coverage.by_tag_label")}>
                    {c.tags.map((x) => (
                      <div className="item small" role="row" key={x.tag}>
                        <span className="grow" role="cell">
                          <Link className="ref-chip" to={`${ctx.web}/-/pipelines/${x.pipeline_iid}`}>
                            {x.tag}
                          </Link>
                        </span>
                        <span className="muted" role="cell">
                          {ago(x.finished_at)}
                        </span>
                        <span className="mono" role="cell">
                          {percent(x.percent)}
                        </span>
                      </div>
                    ))}
                  </div>
                </Card>
              )}
            </div>
            <p className="small faint" style={{ margin: 0 }}>
              <Trans t={t} i18nKey="coverage.foot" components={{ code: <code /> }} />
            </p>
          </>
        );
      }}
    </Q>
  );
}

/** A group's projects side by side over the period. */
export function ProjectsTab({ scope, days }: { scope: Scope; days: Period }) {
  const { t } = useTranslation("analytics");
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
              {t("projects.none")}
            </p>
          </Card>
        ) : (
          <>
            <Card>
              <div className="table-scroll">
                <table className="table small phone-rows">
                  <thead>
                    <tr>
                      <th>{t("projects.project")}</th>
                      <th className="num">{t("projects.merged")}</th>
                      <th className="num">{t("timing.to_merge")}</th>
                      <th className="num">{t("projects.open_issues")}</th>
                      <th className="num">{t("projects.open_mrs")}</th>
                      <th className="num">{t("projects.passed")}</th>
                      <th className="num">{t("coverage.title")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {g.projects.map((p) => (
                      <tr key={p.project_id}>
                        <td>
                          <Link to={`/${p.full_path}/-/analytics${days === "90" ? "" : `?days=${days}`}`}>{p.full_path}</Link>
                        </td>
                        <td className="num" data-label={t("projects.merged")}>{p.merge_requests_merged}</td>
                        <td className="num" data-label={t("timing.to_merge")}>{p.time_to_merge_p50 == null ? "–" : span(p.time_to_merge_p50)}</td>
                        <td className="num" data-label={t("projects.open_issues")}>{p.open_issues}</td>
                        <td className="num" data-label={t("projects.open_mrs")}>{p.open_merge_requests}</td>
                        <td className="num" data-label={t("projects.passed")} title={t("projects.outcomes", { success: p.pipelines_success, failed: p.pipelines_failed })}>
                          {percent(p.pipelines_success, p.pipelines_success + p.pipelines_failed)}
                        </td>
                        <td className="num" data-label={t("coverage.title")}>{percent(p.coverage)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </Card>
            <p className="small faint" style={{ margin: 0 }}>
              {g.truncated ? t("projects.foot_most", { limit: g.limit }) : t("projects.foot")}
            </p>
          </>
        )
      }
    </Q>
  );
}
