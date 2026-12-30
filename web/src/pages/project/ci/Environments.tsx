import { Fragment, useState, type ReactElement } from "react";
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { ArrowRight, GitBranch, Play, Server, Square } from "lucide-react";
import { api, compareLink, qs, refLink, type S } from "../../../api/client";
import { useQuery, useQueryClient } from "../../../api/query";
import { StateOf, mrLook } from "../../../components/states";
import { authorOf, Avatar, awaiting, BusyButton, Empty, ListHead, Q, ShowMore, StateBadge, Tabs } from "../../../components/ui";
import { useCiLive, useProjectEvents } from "../../../shell/live";
import { ago, dayTime, until } from "../../../words";
import { runsAt, useCommits } from "../changes";
import { useDeploy, versionOf } from "../deploy";
import type { Ctx } from "../Project";
import { StatusIcon } from "./Status";
import { BehindFact, COMING, comingOf, OpenSite, Since, STATE, useStop, Version, WhenBy, whenOf, type Coming, type Deployment, type Env, type EnvRow } from "./envParts";
import { LastWeeks } from "./LastWeeks";

// one chunk for the two
export { EnvironmentPage } from "./Environment";

/** Where a change goes, one after the other, up to production. */
const WAY = ["development", "testing", "staging", "production"];

/** Environments: what runs on the way to production, what ran there lately, then the review apps. */
export function Environments({ ctx, stopped }: { ctx: Ctx; stopped: boolean }) {
  const { t } = useTranslation("ci");
  const qc = useQueryClient();
  const { id, default_branch: main } = ctx.p;
  useCiLive(id);
  // a push moves the branch, and how far behind it each one is
  useProjectEvents(id, (ev) => {
    if (ev.type === "push") void qc.invalidateQueries({ queryKey: ["environments", id] });
  });
  const q = useQuery({
    // apart from the Overview's, which has no use for how far behind each is
    queryKey: ["environments", id, stopped, "details"],
    queryFn: () => api.get<EnvRow[]>(`/projects/${id}/environments?state=${stopped ? "stopped" : "available"}&details=true`),
  });
  const last = useQuery({
    queryKey: ["environments", id, "branch", main],
    queryFn: async () => (await api.get<S["CommitInfo"][]>(`${ctx.base}/commits${qs({ ref: main!, per_page: 1 })}`))[0] ?? null,
    enabled: !stopped && !!main,
  });
  const recent = useQuery({
    queryKey: ["environments", id, "recent"],
    queryFn: () => api.get<S["RecentDeployment"][]>(`/projects/${id}/environments/recent`),
    enabled: !stopped,
  });
  return (
    <div className="stack list-page">
      <ListHead title={t("env.title")} sub={t("env.sub")} />
      <Tabs
        items={[
          { to: `${ctx.web}/-/environments`, label: t("env.tab_available"), end: true },
          { to: `${ctx.web}/-/environments/stopped`, label: t("env.tab_stopped") },
        ]}
      />
      <Q q={q} hold={awaiting(last) || awaiting(recent)}>
        {(list) => {
          if (list.length === 0)
            return (
              <Empty>
                <Server size={28} />
                <p>{t(stopped ? "env.none_stopped" : "env.none")}</p>
              </Empty>
            );
          return stopped ? <Lines ctx={ctx} list={list} most={Infinity} /> : <Available ctx={ctx} list={list} last={last.data} recent={recent.data} />;
        }}
      </Q>
    </div>
  );
}

const byName = (a: Env, b: Env) => a.name.localeCompare(b.name, undefined, { numeric: true });

function Available({ ctx, list, last, recent = [] }: { ctx: Ctx; list: EnvRow[]; last?: S["CommitInfo"] | null; recent?: S["RecentDeployment"][] }) {
  const { t } = useTranslation("ci");
  const deploy = useDeploy(ctx);
  // those where something waits, runs or failed come first in their tier, as the page opens; then none changes places
  const [order, setOrder] = useState<number[]>([]);
  const added = list.filter((e) => !order.includes(e.id)).sort((a, b) => Number(!!b.next) - Number(!!a.next) || byName(a, b));
  if (added.length) setOrder([...order, ...added.map((e) => e.id)]);
  const inOrder = [...list].sort((a, b) => order.indexOf(a.id) - order.indexOf(b.id));
  const ours = inOrder.filter((e) => !e.review_app);
  const stops = WAY.map((tier) => ours.filter((e) => e.tier === tier)).filter((envs) => envs.length);
  const others = ours.filter((e) => !WAY.includes(e.tier));
  // with none of those tiers, the others are all there is on the way
  const way = stops.length ? stops : others.length ? [others] : [];
  return (
    <>
      {way.length > 0 && <Way web={ctx.web} main={ctx.p.default_branch} last={last} stops={way} onDeploy={(e) => deploy({ env: e.name, d: e.last_deployment!, live: e.live, way: "start" })} />}
      <LastWeeks web={ctx.web} envs={[...way].reverse().flat().concat(stops.length ? others : [])} recent={recent} />
      {stops.length > 0 && others.length > 0 && <Lines ctx={ctx} title={t("env.others")} list={others} />}
      <Lines ctx={ctx} title={t("env.review_apps")} list={list.filter((e) => e.review_app)} />
    </>
  );
}

type Deploy = (e: EnvRow) => Promise<unknown>;

/** The way to production: the default branch and its last commit, then the environments of each tier. */
export function Way({ web, main, last, stops, onDeploy }: { web: string; main?: string | null; last?: S["CommitInfo"] | null; stops: EnvRow[][]; onDeploy: Deploy }) {
  const { t } = useTranslation("ci");
  // one dark foot, of the one closest to production that waits for the one reading
  const first = [...stops].reverse().flat().find((e) => e.to_start && e.next?.can_start);
  const uneven = stops.some((envs) => envs.length > 1);
  return (
    <section className="env-way-box" aria-label={t("env.title")}>
      <div className={`env-way ${stops.length > 3 ? "long" : `of-${stops.length}`}${uneven ? " uneven" : ""}`}>
        {main && last && <Branch web={web} name={main} last={last} />}
        {stops.map((envs, i) => (
          <Fragment key={envs[0].tier}>
            {(i > 0 || (main && last)) && (
              <span className="env-arrow" aria-hidden>
                <ArrowRight size={18} />
              </span>
            )}
            <Stop>
              {envs.map((e) => (
                <Place key={e.id} web={web} main={main} e={e} first={e === first} onDeploy={onDeploy} />
              ))}
            </Stop>
          </Fragment>
        ))}
      </div>
    </section>
  );
}

/** The environments of a tier: three of them, the others in place. */
function Stop({ children }: { children: ReactElement[] }) {
  const { t } = useTranslation("ci");
  const [all, setAll] = useState(false);
  // never a button for a single one
  const shown = all || children.length <= 4 ? children : children.slice(0, 3);
  return (
    <div className="env-stop">
      {shown}
      {shown.length < children.length && <ShowMore says={t("env.more", { count: children.length - shown.length })} onClick={() => setAll(true)} />}
    </div>
  );
}

/** Where it starts: the default branch, and its last commit. */
function Branch({ web, name, last }: { web: string; name: string; last: S["CommitInfo"] }) {
  return (
    <section className="env-branch env-facts" aria-label={name}>
      <header>
        <GitBranch size={16} aria-hidden />
        <h2>
          <Link to={refLink(web, "commits", name)}>{name}</Link>
        </h2>
      </header>
      <div className="env-runs">
        <Link className="sha" to={`${web}/-/commit/${last.id}`}>
          {last.id.slice(0, 8)}
        </Link>
        <WhenBy at={new Date(last.committer.time * 1000).toISOString()} name={last.author.username ?? last.author.name} />
      </div>
      <Link className="env-commit" to={`${web}/-/commit/${last.id}`} title={last.subject}>
        {last.subject}
      </Link>
    </section>
  );
}

/** How an environment stands: a deployment on its way now, else what runs there, whatever failed since (which is said
 *  beside it: what runs there still does). */
function EnvIcon({ e, size }: { e: EnvRow; size: number }) {
  const newest = e.last_deployment;
  const told = newest?.status === "running" ? newest : (e.live ?? newest);
  return told ? (
    <span className={`row-icon st-${told.status}`}>
      <StatusIcon status={told.status} size={size} />
    </span>
  ) : (
    <span className="row-icon faint">
      <Server size={size} aria-hidden />
    </span>
  );
}

/** An environment on the way: what runs there, since when, how far behind it is, then what comes to it. */
function Place({ web, main, e, first, onDeploy }: { web: string; main?: string | null; e: EnvRow; first: boolean; onDeploy: Deploy }) {
  const { t } = useTranslation("ci");
  const { live, last_deployment: newest } = e;
  const how = newest && newest.id !== live?.id ? comingOf(newest, e.to_start) : undefined;
  return (
    <section className="card env-place" aria-label={t("env.label", { name: e.name })}>
      <div className="env-facts">
        <header>
          <EnvIcon e={e} size={17} />
          <h2>
            <Link to={`${web}/-/environments/${e.id}`}>{e.name}</Link>
          </h2>
          {/* "other" says nothing, and what is called production, or production-eu, says it already */}
          {e.tier !== "other" && !e.name.toLowerCase().split(/[^a-z]+/).includes(e.tier) && <span className="pill">{t(`tier.${e.tier as "other"}`, { defaultValue: e.tier })}</span>}
        </header>
        <OpenSite e={e} small />
        {live ? (
          <div className="env-runs">
            <Version web={web} main={main} d={live} />
            <Since d={live} />
          </div>
        ) : (
          <div className="env-runs">{t("env.nothing_yet")}</div>
        )}
        {(e.behind || e.auto_stop_at) && (
          <div className="env-behind">
            <BehindFact web={web} main={main} d={live} behind={e.behind} />
            {e.auto_stop_at && <span>{t("env.stops", { when: until(e.auto_stop_at) })}</span>}
          </div>
        )}
      </div>
      {newest && how && <ComingTo web={web} e={e} d={newest} how={how} first={first} onDeploy={onDeploy} />}
    </section>
  );
}

/** What comes to an environment: the deployment that waits for someone, with what it brings there, or that runs, waits
 *  for its turn or failed, with its job. */
function ComingTo({ web, e, d, how, first, onDeploy }: { web: string; e: EnvRow; d: Deployment; how: Coming; first: boolean; onDeploy: Deploy }) {
  const { t } = useTranslation("ci");
  const already = how === "waits" ? e.next?.already : undefined;
  return (
    <footer className={`env-coming ${how}${first ? " first" : ""}`}>
      <div className="grow">
        <span className="env-coming-what">
          <Trans
            t={t}
            i18nKey={COMING[how]}
            values={{ version: versionOf(d) }}
            components={{ v: d.version ? <span className="nowrap" /> : <Link className="sha" to={`${web}/-/commit/${d.sha}`} /> }}
          />
        </span>
        {how === "failed" ? <span>{ago(whenOf(d))}</span> : e.live && e.next && <Step web={web} live={e.live} d={d} next={e.next} />}
        {already && <span>{t("env.already", { name: already.name, when: dayTime(Date.parse(already.since)) })}</span>}
      </div>
      {how === "waits"
        ? e.next?.can_start && (
            <BusyButton className={first ? "btn run" : "btn"} run={() => onDeploy(e)}>
              <Play size={13} aria-hidden /> {t("env.deploy")}
            </BusyButton>
          )
        : d.build_id != null && (
            <Link className="btn small" to={`${web}/-/jobs/${d.build_id}`}>
              {t("env.see_job")}
            </Link>
          )}
    </footer>
  );
}

/** What a deployment changes of what runs there: the commits it brings, and those it takes away. */
function Step({ web, live, d, next }: { web: string; live: Deployment; d: Deployment; next: S["NextDeployment"] }) {
  const { t } = useTranslation("ci");
  const commits = useCommits();
  const [brings, takes] = [next.commits ?? 0, next.behind ?? 0];
  if (!brings && !takes) return null;
  const away = commits(takes, brings ? 0 : next.breaking);
  return (
    <Link to={brings ? compareLink(web, runsAt(live), runsAt(d)) : compareLink(web, runsAt(d), runsAt(live))}>
      {!takes ? t("env.brings", { commits: commits(brings, next.breaking) }) : brings ? t("env.brings_takes", { brings: commits(brings, next.breaking), takes: away }) : t("env.takes", { commits: away })}
    </Link>
  );
}

const MOST = 10;

/** Environments in lines, under their heading: the last deployed first, ten of them, then the others in place. */
function Lines({ ctx, title, list, most = MOST }: { ctx: Ctx; title?: string; list: EnvRow[]; most?: number }) {
  const { t } = useTranslation("ci");
  const stop = useStop(ctx);
  const [all, setAll] = useState(false);
  if (!list.length) return null;
  const at = (e: EnvRow) => (e.last_deployment ? whenOf(e.last_deployment) : "");
  const sorted = [...list].sort((a, b) => at(b).localeCompare(at(a)));
  const shown = all || list.length <= most + 1 ? sorted : sorted.slice(0, most);
  return (
    <section className="stack env-lines" aria-label={title ?? t("env.title")}>
      {title && (
        <h2 className="section-title">
          {title}
          <span className="section-count"> {list.length}</span>
        </h2>
      )}
      <div className="list rows">
        {shown.map((e) => (
          <EnvLine key={e.id} web={ctx.web} main={ctx.p.default_branch} e={e} onStop={() => stop(e)} />
        ))}
      </div>
      {shown.length < list.length && <ShowMore says={t("env.more", { count: list.length - shown.length })} onClick={() => setAll(true)} />}
    </section>
  );
}

/** An environment in a line: a review app by the merge request it shows, another one by its name. */
export function EnvLine({ web, main, e, onStop }: { web: string; main?: string | null; e: EnvRow; onStop: () => void }) {
  const { t } = useTranslation("ci");
  const { live, last_deployment: newest, merge_request: mr } = e;
  const page = `${web}/-/environments/${e.id}`;
  const d = live ?? newest;
  const how = newest && newest.id !== live?.id ? comingOf(newest, e.to_start) : undefined;
  return (
    <section className="item env-line" aria-label={t("env.label", { name: e.name })}>
      {mr ? <Avatar name={authorOf({ author_username: mr.author?.username, imported_author: mr.imported_author })} username={mr.author?.username} title={mr.author?.name ?? mr.imported_author ?? undefined} /> : <EnvIcon e={e} size={16} />}
      <div className="grow">
        <div className="row-title">
          <Link to={mr ? `${web}/-/merge_requests/${mr.iid}` : page} className={mr ? "ellipsis" : undefined}>
            {mr?.title ?? e.name}
          </Link>
          {e.state === "stopping" && (
            <StateBadge tone={STATE.stopping.tone} icon={STATE.stopping.icon}>
              {t(STATE.stopping.label)}
            </StateBadge>
          )}
        </div>
        <div className="row-meta">
          {mr && <span>!{mr.iid}</span>}
          {/* an open one is what a review app is for */}
          {mr && mr.state !== "opened" && <StateOf look={mrLook(mr.state)} />}
          {mr && <Link to={page}>{e.name}</Link>}
          {!mr && d && <Version web={web} main={main} d={d} />}
          {d ? <WhenBy at={whenOf(d)} name={d.username} deployed={!!live} /> : <span>{t("env.nothing_yet")}</span>}
          <BehindFact web={web} main={main} d={live} behind={e.behind} />
          {how && (
            <Link className={`env-next ${how}`} to={page}>
              {/* its day tells a newer one that failed from the one that runs */}
              {mr ? (how === "failed" && live ? t("env.its_failed_when", { when: ago(whenOf(newest!)) }) : t(`env.its_${how}`)) : <Trans t={t} i18nKey={COMING[how]} values={{ version: versionOf(newest!) }} components={{ v: <span className="nowrap" /> }} />}
            </Link>
          )}
          {e.auto_stop_at && e.state === "available" && <span>{t("env.stops", { when: until(e.auto_stop_at) })}</span>}
        </div>
      </div>
      <OpenSite e={e} small />
      {e.state === "available" && e.can_stop && (
        <button type="button" className="btn small" onClick={onStop}>
          <Square size={12} aria-hidden /> {t("env.stop")}
        </button>
      )}
    </section>
  );
}
