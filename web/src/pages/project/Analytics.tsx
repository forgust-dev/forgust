import { Link, useSearchParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useProjectEvents } from "../../shell/live";
import { api, botName, listAnd, plural, timeAgo, type S } from "../../api/client";
import { Card, ListHead, Q, Stat, Tabs } from "../../components/ui";
import { CiTab, CoverageTab, ProjectsTab } from "./AnalyticsCi";
import { Segmented } from "../../components/controls";
import { ColumnChart, Distribution, LineChart, Timeline, day, span } from "../../components/charts";
import type { Ctx } from "./Project";

const PERIODS = [
  { value: "30", label: "30 days" },
  { value: "90", label: "90 days" },
  { value: "365", label: "1 year" },
] as const;
export type Period = (typeof PERIODS)[number]["value"];

/** A timing's median as the number, its 90th percentile and how many it covers under it. */
function TimingStat({ label, t, of, extra }: { label: string; t: S["Timing"]; of: string; extra?: string }) {
  const hint = t.count === 0 ? `none yet${extra ? ` · ${extra}` : ""}` : `median of ${plural(t.count, of)} · 90% within ${span(t.p90)}${extra ? ` · ${extra}` : ""}`;
  return <Stat label={label} value={t.count === 0 ? "–" : span(t.p50)} hint={hint} />;
}

/** Who commits to the default branch: new and returning people, per week, the most active. */
function Contributors({ scope, c }: { scope: Scope; c?: S["Contributors"] }) {
  return (
    <div className="analytics-wide">
      <Card title="Contributors">
        {!c ? null : !c.counted ? (
          <p className="small muted" style={{ margin: 0 }}>
            Counting the commits of the default branch…
          </p>
        ) : c.commits === 0 ? (
          <p className="small muted" style={{ margin: 0 }}>
            No commit on the default branch in this period.
          </p>
        ) : (
          <div className="analytics-pair">
            <div className="stack">
              <dl className="analytics-facts small">
                <dt>Authors</dt>
                <dd>
                  <span className="mono">{c.authors}</span> · {c.new_authors} new · {c.returning_authors} returning
                </dd>
                <dt>Commits</dt>
                <dd className="mono">{c.commits}</dd>
                {c.bus_factor != null && (
                  <>
                    <dt title="The fewest authors who wrote half of the commits">Half of the commits by</dt>
                    <dd>{plural(c.bus_factor, "person", "people")}</dd>
                  </>
                )}
                {c.bots.length > 0 && (
                  <>
                    <dt title="Their commits are not counted above">Bots</dt>
                    <dd>{listAnd(c.bots.map((b) => `${botName(b.name)} (${plural(b.commits, "commit")})`))}</dd>
                  </>
                )}
              </dl>
              {/* a week's column is its active authors; the new ones are a part of them, on top */}
              <ColumnChart
                title="Authors per week"
                stacked
                per="week"
                series={[
                  { label: "Returning", tone: "neutral" },
                  { label: "New", tone: "ok" },
                ]}
                points={c.weeks.map((w) => ({ label: day(w.week), values: [Math.max(0, w.active - w.new), w.new] }))}
              />
              {c.truncated && (
                <p className="small faint" style={{ margin: 0 }}>
                  The history is long: only its newest commits are counted.
                </p>
              )}
            </div>
            <Distribution
              title="Most commits"
              label="Authors with the most commits"
              rows={c.top.slice(0, 10).map((a, i) => ({
                // one row per person: two people can share a name if they have accounts
                key: String(i),
                label: a.username ? <Link to={`/${a.username}`}>{a.name || a.username}</Link> : a.name,
                value: a.commits,
              }))}
            />
          </div>
        )}
        {c?.counted && (
          <p className="small faint" style={{ margin: "12px 0 0" }}>
            Commits of the default branch, merges and bots left out; one person per account or name, as the repository's .mailmap names them.
            {scope.ctx && (
              <>
                {" "}
                <Link to={`${scope.web}/-/commits`}>Commits</Link>
              </>
            )}
          </p>
        )}
      </Card>
    </div>
  );
}

/** Who reviews merge requests, and how many do most of it. */
function Reviews({ c }: { c?: S["Contributors"] }) {
  return (
    <Card title="Reviews">
      {!c ? null : c.reviews === 0 ? (
        <p className="small muted" style={{ margin: 0 }}>
          No review in this period.
        </p>
      ) : (
        <div className="stack">
          <dl className="analytics-facts small">
            <dt>Reviewers</dt>
            <dd>
              <span className="mono">{c.reviewers}</span> · {plural(c.reviews, "review")}
            </dd>
            {c.review_bus_factor != null && (
              <>
                <dt title="The fewest reviewers who did half of the reviews">Half of the reviews by</dt>
                <dd>{plural(c.review_bus_factor, "person", "people")}</dd>
              </>
            )}
          </dl>
          <Distribution
            label="Reviewers with the most reviews"
            rows={c.top_reviewers.slice(0, 10).map((r) => ({ key: r.username, label: <Link to={`/${r.username}`}>{r.name || r.username}</Link>, value: r.reviews }))}
          />
        </div>
      )}
    </Card>
  );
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

export type AnalyticsTab = "health" | "ci" | "coverage" | "projects";

/** Whose analytics: a project's (with its context) or a group's (its projects and its subgroups'). */
export type Scope = { api: string; web: string; ctx?: Ctx };

const SUBS: Record<AnalyticsTab, string> = {
  health: "How fast this project answers, reviews and merges, and how often it releases.",
  ci: "How long pipelines take and how often they pass, which jobs fail or are slow, how long jobs wait for a runner.",
  coverage: "How much of the code the tests run, on the default branch and at each tag.",
  projects: "The group's projects side by side: merges, open work, pipelines, coverage.",
};

/** A project's analytics: its health, its CI, its coverage, over a period kept in the address. */
export function Analytics({ scope, tab }: { scope: Scope; tab: AnalyticsTab }) {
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
      <ListHead title="Analytics" sub={!scope.ctx && tab === "health" ? "How fast the group's projects answer, review and merge, and how often they release." : SUBS[tab]}>
        <Segmented label="Period" value={days} onChange={setDays} options={[...PERIODS]} />
      </ListHead>
      <Tabs
        items={[
          { to: `${scope.web}/-/analytics${keep}`, label: "Health", end: true },
          { to: `${scope.web}/-/analytics/ci${keep}`, label: "CI" },
          scope.ctx ? { to: `${scope.web}/-/analytics/coverage${keep}`, label: "Coverage" } : { to: `${scope.web}/-/analytics/projects${keep}`, label: "Projects" },
        ]}
      />
      {tab === "health" && <HealthTab scope={scope} days={days} />}
      {tab === "ci" && <CiTab scope={scope} days={days} />}
      {tab === "coverage" && scope.ctx && <CoverageTab ctx={scope.ctx} days={days} />}
      {tab === "projects" && <ProjectsTab scope={scope} days={days} />}
    </div>
  );
}

function HealthTab({ scope, days }: { scope: Scope; days: Period }) {
  const q = useQuery({
    queryKey: ["analytics", scope.api, "health", days],
    queryFn: () => api.get<S["ProjectHealth"]>(`${scope.api}/analytics/health?days=${days}`),
    placeholderData: (prev) => prev,
  });
  const cq = useQuery({
    queryKey: ["analytics", scope.api, "contributors", days],
    queryFn: () => api.get<S["Contributors"]>(`${scope.api}/analytics/contributors?days=${days}`),
    placeholderData: (prev) => prev,
    // a group's first count runs in the background, project by project: ask again for two minutes at most
    // (a project's page hears it, below)
    refetchInterval: (query) => (!scope.ctx && query.state.data && !query.state.data.counted && query.state.dataUpdateCount < 40 ? 3000 : false),
  });
  // counted again in the background (a push, a release): read again
  const qc = useQueryClient();
  useProjectEvents(scope.ctx?.p.id, (ev) => {
    if (ev.type === "contributors") qc.invalidateQueries({ queryKey: ["analytics", scope.api, "contributors"] });
  });
  return (
    <>
      <Q q={q}>
        {(h) => {
          const i = h.issues;
          const m = h.merge_requests;
          const r = h.releases;
          const weeks = h.weeks.map((w) => ({ ...w, label: day(w.week) }));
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
                  to={scope.ctx ? `${scope.web}/-/releases` : undefined}
                />
              </div>

              <div className="analytics-grid">
                <Card title="Merge requests">
                  <ColumnChart
                    title="Per week"
                    per="week"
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
                    per="week"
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
                    per="week"
                    // the tile's measure, by its name: one wait for a review, not two
                    sub={m.first_review.count > 0 ? `first review of a merge request: ${span(m.first_review.p50)}` : undefined}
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
                <Contributors scope={scope} c={cq.data} />
                <Reviews c={cq.data} />
                <Card title="Releases">
                  <div className="stack">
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
                          label: scope.ctx ? x.tag_name : `${x.project_path} ${x.tag_name}`,
                          href: `/${x.project_path}/-/releases/${encodeURIComponent(x.tag_name)}`,
                        }))}
                      />
                    )}
                    {cq.data && cq.data.merge_to_release.count > 0 && (
                      <dl className="analytics-facts small">
                        <dt>From merge to release</dt>
                        <dd>
                          <span className="mono">{span(cq.data.merge_to_release.p50)}</span> median of {plural(cq.data.merge_to_release.count, "merge request")}
                        </dd>
                        {cq.data.fix_to_release.count > 0 && (
                          <>
                            <dt>For fixes</dt>
                            <dd>
                              <span className="mono">{span(cq.data.fix_to_release.p50)}</span> median of {plural(cq.data.fix_to_release.count, "fix", "fixes")}
                            </dd>
                          </>
                        )}
                      </dl>
                    )}
                  </div>
                </Card>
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
