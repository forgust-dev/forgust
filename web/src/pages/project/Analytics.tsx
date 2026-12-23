import { Link, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useProjectEvents } from "../../shell/live";
import { api, botName, type S } from "../../api/client";
import { ago, listed } from "../../words";
import { Card, ListHead, Q, Stat, Tabs } from "../../components/ui";
import { CiTab, CoverageTab, ProjectsTab } from "./AnalyticsCi";
import { Segmented } from "../../components/controls";
import { ColumnChart, Distribution, LineChart, Timeline, day, span } from "../../components/charts";
import type { TFunction } from "i18next";
import type { Ctx } from "./Project";

const PERIODS = ["30", "90", "365"] as const;
export type Period = (typeof PERIODS)[number];

/** A timing's median as the number, its 90th percentile and how many it covers under it. */
function TimingStat({ label, time, of, waiting }: { label: string; time: S["Timing"]; of: "issue" | "mr"; waiting?: number }) {
  const { t } = useTranslation("analytics");
  const hint = time.count === 0 ? t("timing.none") : t(`timing.${of}`, { count: time.count, p90: span(time.p90) });
  return <Stat label={label} value={time.count === 0 ? "–" : span(time.p50)} hint={waiting ? `${hint} · ${t("timing.waiting", { n: waiting })}` : hint} />;
}

/** Who commits to the default branch: new and returning people, per week, the most active. */
function Contributors({ scope, c }: { scope: Scope; c?: S["Contributors"] }) {
  const { t } = useTranslation("analytics");
  return (
    <div className="analytics-wide">
      <Card title={t("people.title")}>
        {!c ? null : !c.counted ? (
          <p className="small muted" style={{ margin: 0 }}>
            {t("people.counting")}
          </p>
        ) : c.commits === 0 ? (
          <p className="small muted" style={{ margin: 0 }}>
            {t("people.none")}
          </p>
        ) : (
          <div className="analytics-pair">
            <div className="stack">
              <dl className="analytics-facts small">
                <dt>{t("people.authors")}</dt>
                <dd>
                  <Trans t={t} i18nKey="people.authors_of" values={{ authors: c.authors, fresh: c.new_authors, back: c.returning_authors }} components={{ n: <span className="mono" /> }} />
                </dd>
                <dt>{t("people.commits")}</dt>
                <dd className="mono">{c.commits}</dd>
                {c.bus_factor != null && (
                  <>
                    <dt title={t("people.half_hint")}>{t("people.half")}</dt>
                    <dd>{t("people.persons", { count: c.bus_factor })}</dd>
                  </>
                )}
                {c.bots.length > 0 && (
                  <>
                    <dt title={t("people.bots_hint")}>{t("people.bots")}</dt>
                    <dd>{listed(c.bots.map((b) => t("people.bot", { name: botName(b.name), count: b.commits })))}</dd>
                  </>
                )}
              </dl>
              {/* a week's column is its active authors; the new ones are a part of them, on top */}
              <ColumnChart
                title={t("people.per_week")}
                stacked
                per="week"
                series={[
                  { label: t("people.returning"), tone: "neutral" },
                  { label: t("people.new"), tone: "ok" },
                ]}
                points={c.weeks.map((w) => ({ label: day(w.week), values: [Math.max(0, w.active - w.new), w.new] }))}
              />
              {c.truncated && (
                <p className="small faint" style={{ margin: 0 }}>
                  {t("people.truncated")}
                </p>
              )}
            </div>
            <Distribution
              title={t("people.most")}
              label={t("people.most_label")}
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
            {t("people.foot")}
            {scope.ctx && (
              <>
                {" "}
                <Link to={`${scope.web}/-/commits`}>{t("people.commits")}</Link>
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
  const { t } = useTranslation("analytics");
  return (
    <Card title={t("reviews.title")}>
      {!c ? null : c.reviews === 0 ? (
        <p className="small muted" style={{ margin: 0 }}>
          {t("reviews.none")}
        </p>
      ) : (
        <div className="stack">
          <dl className="analytics-facts small">
            <dt>{t("reviews.reviewers")}</dt>
            <dd>
              <span className="mono">{c.reviewers}</span> · {t("reviews.count", { count: c.reviews })}
            </dd>
            {c.review_bus_factor != null && (
              <>
                <dt title={t("reviews.half_hint")}>{t("reviews.half")}</dt>
                <dd>{t("people.persons", { count: c.review_bus_factor })}</dd>
              </>
            )}
          </dl>
          <Distribution
            label={t("reviews.most_label")}
            rows={c.top_reviewers.slice(0, 10).map((r) => ({ key: r.username, label: <Link to={`/${r.username}`}>{r.name || r.username}</Link>, value: r.reviews }))}
          />
        </div>
      )}
    </Card>
  );
}

function ages(t: TFunction<"analytics">, a: S["OpenAge"]) {
  return [
    { label: t("ages.week"), value: a.week },
    { label: t("ages.month"), value: a.month },
    { label: t("ages.quarter"), value: a.quarter },
    { label: t("ages.year"), value: a.year },
    { label: t("ages.older"), value: a.older },
  ];
}

export type AnalyticsTab = "health" | "ci" | "coverage" | "projects";

/** Whose analytics: a project's (with its context) or a group's (its projects and its subgroups'). */
export type Scope = { api: string; web: string; ctx?: Ctx };

/** A project's analytics: its health, its CI, its coverage, over a period kept in the address. */
export function Analytics({ scope, tab }: { scope: Scope; tab: AnalyticsTab }) {
  const { t } = useTranslation("analytics");
  const [params, setParams] = useSearchParams();
  const days: Period = PERIODS.find((p) => p === params.get("days")) ?? "90";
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
      <ListHead title={t("title")} sub={t(!scope.ctx && tab === "health" ? "sub.group_health" : `sub.${tab}`)}>
        <Segmented label={t("period.label")} value={days} onChange={setDays} options={PERIODS.map((value) => ({ value, label: t(`period.${value}`) }))} />
      </ListHead>
      <Tabs
        items={[
          { to: `${scope.web}/-/analytics${keep}`, label: t("tabs.health"), end: true },
          { to: `${scope.web}/-/analytics/ci${keep}`, label: t("tabs.ci") },
          scope.ctx ? { to: `${scope.web}/-/analytics/coverage${keep}`, label: t("tabs.coverage") } : { to: `${scope.web}/-/analytics/projects${keep}`, label: t("tabs.projects") },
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
  const { t } = useTranslation("analytics");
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
                <TimingStat label={t("timing.first_response")} time={i.first_response} of="issue" waiting={i.waiting} />
                <TimingStat label={t("timing.first_review")} time={m.first_review} of="mr" waiting={m.waiting_review} />
                <TimingStat label={t("timing.to_merge")} time={m.time_to_merge} of="mr" />
                <Stat
                  label={t("releases.title")}
                  value={r.count}
                  hint={
                    r.latest
                      ? `${r.interval_p50 != null ? `${t("releases.every", { span: span(r.interval_p50) })} · ` : ""}${t("releases.latest", { tag: r.latest.tag_name, when: ago(r.latest.released_at) })}`
                      : t("releases.none")
                  }
                  to={scope.ctx ? `${scope.web}/-/releases` : undefined}
                />
              </div>

              <div className="analytics-grid">
                <Card title={t("mrs.title")}>
                  <ColumnChart
                    title={t("per_week")}
                    per="week"
                    sub={t("mrs.sub", { opened: m.opened, merged: m.merged, closed: m.closed })}
                    series={[
                      { label: t("mrs.opened"), tone: "ok" },
                      { label: t("mrs.merged"), tone: "merged" },
                    ]}
                    points={weeks.map((w) => ({
                      label: w.label,
                      values: [w.merge_requests_opened, w.merge_requests_merged],
                    }))}
                  />
                </Card>
                <Card title={t("issues.title")}>
                  <ColumnChart
                    title={t("per_week")}
                    per="week"
                    sub={t("issues.sub", { opened: i.opened, closed: i.closed })}
                    series={[
                      { label: t("issues.opened"), tone: "ok" },
                      { label: t("issues.closed"), tone: "neutral" },
                    ]}
                    points={weeks.map((w) => ({
                      label: w.label,
                      values: [w.issues_opened, w.issues_closed],
                    }))}
                  />
                </Card>
                <Card title={t("timing.to_merge")}>
                  <LineChart
                    title={t("mrs.median")}
                    per="week"
                    // the tile's measure, by its name: one wait for a review, not two
                    sub={m.first_review.count > 0 ? t("mrs.first_review", { span: span(m.first_review.p50) }) : undefined}
                    series={[{ label: t("timing.to_merge"), tone: "merged" }]}
                    points={weeks.map((w) => ({
                      label: w.label,
                      values: [w.merge_p50 ?? null],
                    }))}
                    format={span}
                  />
                </Card>
                <Card title={t("open_for")}>
                  <div className="analytics-pair">
                    <Distribution title={t("issues.title")} label={t("issues.by_age")} rows={ages(t, i.open_age)} />
                    <Distribution title={t("mrs.title")} label={t("mrs.by_age")} rows={ages(t, m.open_age)} />
                  </div>
                </Card>
                <Contributors scope={scope} c={cq.data} />
                <Reviews c={cq.data} />
                <Card title={t("releases.title")}>
                  <div className="stack">
                    {r.releases.length === 0 ? (
                      <p className="small muted" style={{ margin: 0 }}>
                        {r.latest ? t("releases.none_period", { tag: r.latest.tag_name, when: ago(r.latest.released_at) }) : t("releases.none_yet")}
                      </p>
                    ) : (
                      <Timeline
                        label={t("releases.title")}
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
                        <dt>{t("releases.from_merge")}</dt>
                        <dd>
                          <Trans
                            t={t}
                            i18nKey="releases.mrs"
                            count={cq.data.merge_to_release.count}
                            values={{ span: span(cq.data.merge_to_release.p50) }}
                            components={{ n: <span className="mono" /> }}
                          />
                        </dd>
                        {cq.data.fix_to_release.count > 0 && (
                          <>
                            <dt>{t("releases.for_fixes")}</dt>
                            <dd>
                              <Trans
                                t={t}
                                i18nKey="releases.fixes"
                                count={cq.data.fix_to_release.count}
                                values={{ span: span(cq.data.fix_to_release.p50) }}
                                components={{ n: <span className="mono" /> }}
                              />
                            </dd>
                          </>
                        )}
                      </dl>
                    )}
                  </div>
                </Card>
              </div>
              <p className="small faint" style={{ margin: 0 }}>
                {t("foot")}
              </p>
            </>
          );
        }}
      </Q>
    </>
  );
}
