import { useSearchParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { api, timeAgo, type S } from "../../api/client";
import { Card, ListHead, Q, Stat, Tabs } from "../../components/ui";
import { CiTab, CoverageTab } from "./AnalyticsCi";
import { Segmented } from "../../components/controls";
import { ColumnChart, Distribution, LineChart, Timeline, span } from "../../components/charts";
import type { Ctx } from "./Project";

export const PERIODS = [
  { value: "30", label: "30 days" },
  { value: "90", label: "90 days" },
  { value: "365", label: "1 year" },
] as const;
export type Period = (typeof PERIODS)[number]["value"];

export const week = (d: string) =>
  new Date(`${d}T00:00:00`).toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
  });
export const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** A timing's median as the number, its 90th percentile and how many it covers under it. */
function TimingStat({ label, t, of, extra }: { label: string; t: S["Timing"]; of: string; extra?: string }) {
  const hint = t.count === 0 ? `none yet${extra ? ` · ${extra}` : ""}` : `median of ${plural(t.count, of)} · 90 % within ${span(t.p90)}${extra ? ` · ${extra}` : ""}`;
  return <Stat label={label} value={t.count === 0 ? "–" : span(t.p50)} hint={hint} />;
}

function ages(a: S["OpenAge"]) {
  return [
    { label: "Under a week", value: a.week },
    { label: "1–4 weeks", value: a.month },
    { label: "1–3 months", value: a.quarter },
    { label: "3–12 months", value: a.year },
    { label: "Over a year", value: a.older },
  ];
}

export type AnalyticsTab = "health" | "ci" | "coverage";

const SUBS: Record<AnalyticsTab, string> = {
  health: "How fast this project answers, reviews and merges, and how often it releases.",
  ci: "How long pipelines take and how often they pass, which jobs fail or are slow, how long jobs wait for a runner.",
  coverage: "How much of the code the tests run, on the default branch and at each tag.",
};

/** A project's analytics: its health, its CI, its coverage, over a period kept in the address. */
export function Analytics({ ctx, tab }: { ctx: Ctx; tab: AnalyticsTab }) {
  const [params, setParams] = useSearchParams();
  const days: Period = PERIODS.some((p) => p.value === params.get("days")) ? (params.get("days") as Period) : "90";
  const setDays = (d: Period) =>
    setParams(
      (p) => {
        if (d === "90") p.delete("days");
        else p.set("days", d);
        return p;
      },
      { replace: true },
    );
  const keep = days === "90" ? "" : `?days=${days}`;
  return (
    <div className="stack" style={{ gap: 20 }}>
      <ListHead title="Analytics" sub={SUBS[tab]}>
        <Segmented label="Period" value={days} onChange={setDays} options={[...PERIODS]} />
      </ListHead>
      <Tabs
        items={[
          { to: `${ctx.web}/-/analytics${keep}`, label: "Health", end: true },
          { to: `${ctx.web}/-/analytics/ci${keep}`, label: "CI" },
          { to: `${ctx.web}/-/analytics/coverage${keep}`, label: "Coverage" },
        ]}
      />
      {tab === "health" && <HealthTab ctx={ctx} days={days} />}
      {tab === "ci" && <CiTab ctx={ctx} days={days} />}
      {tab === "coverage" && <CoverageTab ctx={ctx} days={days} />}
    </div>
  );
}

function HealthTab({ ctx, days }: { ctx: Ctx; days: Period }) {
  const q = useQuery({
    queryKey: ["analytics", ctx.p.id, "health", days],
    queryFn: () => api.get<S["ProjectHealth"]>(`/projects/${ctx.p.id}/analytics/health?days=${days}`),
    placeholderData: (prev) => prev,
  });
  return (
    <>
      <Q q={q}>
        {(h) => {
          const i = h.issues;
          const m = h.merge_requests;
          const r = h.releases;
          const weeks = h.weeks.map((w) => ({ ...w, label: week(w.week) }));
          return (
            <>
              <div className="stat-grid analytics-stats">
                <TimingStat label="First response to an issue" t={i.first_response} of="issue" extra={i.waiting ? `${i.waiting} waiting` : undefined} />
                <TimingStat label="First review of a merge request" t={m.first_review} of="merge request" extra={m.waiting_review ? `${m.waiting_review} waiting` : undefined} />
                <TimingStat label="Time to merge" t={m.time_to_merge} of="merge request" />
                <Stat
                  label="Releases"
                  value={r.count}
                  hint={
                    r.latest ? `${r.interval_p50 != null ? `one every ${span(r.interval_p50)} · ` : ""}latest ${r.latest.tag_name}, ${timeAgo(r.latest.released_at)}` : "none yet"
                  }
                  to={`${ctx.web}/-/releases`}
                />
              </div>

              <div className="analytics-grid">
                <Card title="Merge requests">
                  <ColumnChart
                    title="Per week"
                    sub={`${m.opened} opened · ${m.merged} merged · ${m.closed} closed`}
                    series={[
                      { label: "Opened", tone: "ok" },
                      { label: "Merged", tone: "merged" },
                    ]}
                    points={weeks.map((w) => ({
                      label: w.label,
                      values: [w.merge_requests_opened, w.merge_requests_merged],
                    }))}
                  />
                </Card>
                <Card title="Issues">
                  <ColumnChart
                    title="Per week"
                    sub={`${i.opened} opened · ${i.closed} closed`}
                    series={[
                      { label: "Opened", tone: "ok" },
                      { label: "Closed", tone: "neutral" },
                    ]}
                    points={weeks.map((w) => ({
                      label: w.label,
                      values: [w.issues_opened, w.issues_closed],
                    }))}
                  />
                </Card>
                <Card title="Time to merge">
                  <LineChart
                    title="Median per week"
                    sub={m.first_response.count > 0 ? `first response to a merge request: ${span(m.first_response.p50)}` : undefined}
                    series={[{ label: "Time to merge", tone: "merged" }]}
                    points={weeks.map((w) => ({
                      label: w.label,
                      values: [w.merge_p50 ?? null],
                    }))}
                    format={span}
                  />
                </Card>
                <Card title="Open for">
                  <div className="analytics-pair">
                    <Distribution title="Issues" label="Open issues by age" rows={ages(i.open_age)} />
                    <Distribution title="Merge requests" label="Open merge requests by age" rows={ages(m.open_age)} />
                  </div>
                </Card>
                <div className="analytics-wide">
                  <Card title="Releases">
                    {r.releases.length === 0 ? (
                      <p className="small muted" style={{ margin: 0 }}>
                        {r.latest ? `None in this period: the latest is ${r.latest.tag_name}, ${timeAgo(r.latest.released_at)}.` : "No release yet."}
                      </p>
                    ) : (
                      <Timeline
                        label="Releases"
                        from={new Date(h.since)}
                        to={new Date()}
                        marks={r.releases.map((x) => ({
                          at: new Date(x.released_at),
                          label: x.tag_name,
                          href: `${ctx.web}/-/releases/${encodeURIComponent(x.tag_name)}`,
                        }))}
                      />
                    )}
                  </Card>
                </div>
              </div>
              <p className="small faint" style={{ margin: 0 }}>
                A response is a comment by someone other than the author, or their closing it; a review is an approval, changes asked for, a comment on a line of the diff, or a
                merge by someone else. Confidential issues, internal comments and what bots write are not counted.
              </p>
            </>
          );
        }}
      </Q>
    </>
  );
}
