import { useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, CalendarDays, ChevronDown, ChevronRight, Clock3, ExternalLink, Folder, GitBranch, Layers, Rocket, Server, ShieldCheck, Square, Tag, Timer, CircleCheck, Radio, type LucideIcon } from "lucide-react";
import { api, refLink, type S } from "../../../api/client";
import { ago, moment, until } from "../../../words";
import { Empty, ListHead, Q, Tabs, StateBadge, type Tone } from "../../../components/ui";
import { useConfirm } from "../../../shell/dialog";
import { useToast } from "../../../shell/toast";
import { useCiLive } from "../../../shell/live";
import type { Ctx } from "../Project";
import { StatusIcon, duration, statusWord } from "./Status";
import { DecisionCard, useDeployDecision } from "../decisions";
import { StateMark, mrLook } from "../../../components/states";
import { DetailHead } from "../../../components/DetailHead";
import { usePageTitle } from "../../../shell/title";

type Env = S["Environment"];
type Deployment = S["Deployment"];
/** A deployment of an environment's page, with where it came from. */
type Deployed = S["DeploymentRow"];

/** Production first, as GitLab orders them. */
const TIERS = ["production", "staging", "testing", "development", "other"];
const tierRank = (t: string) => (TIERS.indexOf(t) + TIERS.length + 1) % (TIERS.length + 1);

const STATE: Record<string, { label: "env.available" | "env.stopping" | "env.stopped"; tone: Tone; icon: LucideIcon }> = {
  available: { label: "env.available", tone: "ok", icon: CircleCheck },
  stopping: { label: "env.stopping", tone: "neutral", icon: Clock3 },
  stopped: { label: "env.stopped", tone: "neutral", icon: Square },
};

/** Who may deploy to a protected environment, by the role it asks for at least. */
const DEPLOYERS: Record<string, "env.only_developer" | "env.only_maintainer" | "env.only_owner"> = {
  developer: "env.only_developer",
  maintainer: "env.only_maintainer",
  owner: "env.only_owner",
};

/** A link to an environment's site, when it is a web address. */
const siteOf = (e: Env) => (e.external_url && /^https?:\/\//i.test(e.external_url) ? e.external_url : null);

/** The folder of `review/feature-x`: review apps fold together. */
const folderOf = (name: string) => {
  const i = name.indexOf("/");
  return i > 0 ? name.slice(0, i) : null;
};

/** Stopping an environment, asked first in the app's dialog, with what it does. */
function useStop(ctx: Ctx) {
  const { t } = useTranslation("ci");
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  return async (e: Env) => {
    const ok = await confirm({
      title: t("env.stop_title", { name: e.name }),
      body: t(e.stop_build_id ? "env.stop_job_body" : "env.stop_body"),
      action: t("env.stop_action"),
      danger: true,
    });
    if (!ok) return;
    try {
      await api.post(`/projects/${ctx.p.id}/environments/${e.id}/stop`);
      toast.ok(t(e.stop_build_id ? "env.stopping_name" : "env.stopped_name", { name: e.name }));
      qc.invalidateQueries({ queryKey: ["environments", ctx.p.id] });
      qc.invalidateQueries({ queryKey: ["environment", ctx.p.id, e.id] });
    } catch (err) {
      toast.error(err);
    }
  };
}

/** Environments: where jobs deploy, what runs in each, stopping them. */
export function Environments({ ctx, stopped }: { ctx: Ctx; stopped: boolean }) {
  const { t } = useTranslation("ci");
  useCiLive(ctx.p.id);
  const stop = useStop(ctx);
  const q = useQuery({
    queryKey: ["environments", ctx.p.id, stopped],
    queryFn: () => api.get<S["EnvironmentRow"][]>(`/projects/${ctx.p.id}/environments?state=${stopped ? "stopped" : "available"}`),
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
      <Q q={q}>
        {(list) => {
          if (list.length === 0)
            return (
              <Empty>
                <Server size={28} />
                <p>{t(stopped ? "env.none_stopped" : "env.none")}</p>
              </Empty>
            );
          // the ones of their own first, by tier; then each folder (review/…) as a group
          const top = list.filter((e) => !folderOf(e.name)).sort((a, b) => tierRank(a.tier) - tierRank(b.tier) || a.name.localeCompare(b.name));
          const folders = new Map<string, S["EnvironmentRow"][]>();
          for (const e of list) {
            const f = folderOf(e.name);
            if (f) folders.set(f, [...(folders.get(f) ?? []), e]);
          }
          return (
            <div className="list rows env-list">
              {top.map((e) => (
                <EnvRow key={e.id} ctx={ctx} e={e} onStop={stop} />
              ))}
              {[...folders].map(([name, envs]) => (
                <EnvFolder key={name} ctx={ctx} name={name} envs={envs} onStop={stop} />
              ))}
            </div>
          );
        }}
      </Q>
    </div>
  );
}

/** A folder of environments (review apps): open when it holds a few. */
function EnvFolder({ ctx, name, envs, onStop }: { ctx: Ctx; name: string; envs: S["EnvironmentRow"][]; onStop: (e: Env) => void }) {
  const { t } = useTranslation("ci");
  const [open, setOpen] = useState(envs.length <= 3);
  const newest = envs.map((e) => e.last_deployment?.created_at ?? "").sort().at(-1);
  const sorted = [...envs].sort((a, b) => (b.last_deployment?.created_at ?? "").localeCompare(a.last_deployment?.created_at ?? ""));
  return (
    <div className="list-group">
      <button type="button" className="item env-folder" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? <ChevronDown size={15} /> : <ChevronRight size={15} />}
        <Folder size={16} className="faint" />
        <span className="row-title">{name}</span>
        <span className="section-count">{envs.length}</span>
        <span className="grow" />
        {newest && <span className="row-time kept">{t("env.last_deployed", { when: ago(newest) })}</span>}
      </button>
      {open &&
        sorted.map((e) => (
          <EnvRow key={e.id} ctx={ctx} e={e} short={e.name.slice(name.length + 1)} onStop={onStop} />
        ))}
    </div>
  );
}

function EnvRow({ ctx, e, short, onStop }: { ctx: Ctx; e: S["EnvironmentRow"]; short?: string; onStop: (e: Env) => void }) {
  const { t } = useTranslation("ci");
  const d = e.last_deployment;
  const site = siteOf(e);
  return (
    <section className={`item env-row${short ? " in-folder" : ""}`} aria-label={t("env.label", { name: e.name })}>
      <span className={`row-icon ${d ? `st-${d.status}` : "faint"}`}>{d ? <StatusIcon status={d.status} size={16} /> : <Server size={16} />}</span>
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title">
          <Link to={`${ctx.web}/-/environments/${e.id}`} className="ellipsis">
            {short ?? e.name}
          </Link>
          {/* production's tier is production: said once */}
          {e.tier !== (short ?? e.name) && <span className="pill">{t(`tier.${e.tier as "other"}`, { defaultValue: e.tier })}</span>}
          {e.state !== "available" && (
            <StateBadge tone="neutral" icon={STATE[e.state]?.icon ?? Square}>
              {STATE[e.state] ? t(STATE[e.state].label) : e.state}
            </StateBadge>
          )}
        </div>
        <div className="row-meta">
          {d ? (
            <>
              <span>
                #{d.iid} {statusWord(d.status).toLowerCase()}
              </span>
              <Link className="ref-chip small" to={refLink(ctx.web, "tree", d.ref)}>
                {d.tag ? <Tag size={11} /> : <GitBranch size={11} />}
                {d.ref}
              </Link>
              <Link className="sha" to={`${ctx.web}/-/commit/${d.sha}`}>
                {d.sha.slice(0, 8)}
              </Link>
              {d.username && <span>{t("by", { name: d.username })}</span>}
              {/* when it went live, as its page and the Overview say */}
              <span title={moment(d.finished_at ?? d.created_at)}>{ago(d.finished_at ?? d.created_at)}</span>
            </>
          ) : (
            <span>{t("env.never")}</span>
          )}
          {e.auto_stop_at && e.state === "available" && <span>{t("env.stops", { when: until(e.auto_stop_at) })}</span>}
        </div>
      </div>
      {site && (
        <a className="btn small" href={site} target="_blank" rel="noreferrer noopener">
          <ExternalLink size={13} /> {t("env.open")}
        </a>
      )}
      {e.state === "available" && e.can_stop && (
        <button className="btn small" onClick={() => onStop(e)}>
          {t("env.stop")}
        </button>
      )}
    </section>
  );
}

/** An environment's page: what runs there, its deployments, and what to do about it. */
export function EnvironmentPage({ ctx, id }: { ctx: Ctx; id: number }) {
  const { t } = useTranslation("ci");
  useCiLive(ctx.p.id);
  const q = useQuery({ queryKey: ["environment", ctx.p.id, id], queryFn: () => api.get<S["EnvironmentDetail"]>(`/projects/${ctx.p.id}/environments/${id}`) });
  usePageTitle(q.data && t("env.page_title", { name: q.data.name }));
  return <Q q={q}>{(e) => <EnvironmentView ctx={ctx} e={e} />}</Q>;
}

function EnvironmentView({ ctx, e }: { ctx: Ctx; e: S["EnvironmentDetail"] }) {
  const { t } = useTranslation("ci");
  const nav = useNavigate();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const stop = useStop(ctx);
  // what runs there: the latest deployment that went through
  const live = e.state === "available" ? e.deployments.find((d) => d.status === "success") : undefined;
  const last = e.deployments[0];
  const site = siteOf(e);
  const state = STATE[e.state] ?? { tone: "neutral", icon: Square };
  const tier = t(`tier.${e.tier as "other"}`, { defaultValue: e.tier });
  const remove = async () => {
    const ok = await confirm({
      title: t("env.delete_title", { name: e.name }),
      body: t("env.delete_body"),
      action: t("env.delete_action"),
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(`/projects/${ctx.p.id}/environments/${e.id}`);
      toast.ok(t("env.deleted", { name: e.name }));
      qc.invalidateQueries({ queryKey: ["environments", ctx.p.id] });
      nav(`${ctx.web}/-/environments/stopped`);
    } catch (err) {
      toast.error(err);
    }
  };
  return (
    <div className="stack env-page">
      <DetailHead
        state={
          <>
            <StateBadge tone={state.tone} icon={state.icon} className="mr-state">
              {STATE[e.state] ? t(STATE[e.state].label) : e.state}
            </StateBadge>
            {e.tier !== e.name && <span>{tier}</span>}
            <span>{t("created", { when: ago(e.created_at) })}</span>
          </>
        }
        title={e.name}
        words={
          <>
            {e.state === "available" && e.can_stop && (
              <button className="btn" onClick={() => stop(e)}>
                <Square size={13} /> {t("env.stop")}
              </button>
            )}
            {site && (
              <a className="btn" href={site} target="_blank" rel="noreferrer noopener">
                <ExternalLink size={14} /> {t("env.open")}
              </a>
            )}
          </>
        }
        // deleting history is a maintainer's, as the API has it
        remove={e.state === "stopped" && ctx.p.can_admin && { label: t("env.delete_label", { name: e.name }), title: t("env.delete_this"), onClick: remove }}
      />
      {last && e.state === "available" && <DeployDecision ctx={ctx} e={e} d={last} />}
      <div className="repo-layout env-layout">
        <section className="repo-main stack" style={{ gap: 8 }} aria-label={t("env.deployments")}>
          <h2 className="section-title">
            {t("env.deployments")}<span className="section-count"> {e.deployments.length}</span>
          </h2>
          {e.deployments.length === 0 ? (
            <Empty>{t("env.nothing")}</Empty>
          ) : (
            <div className="list rows">
              {e.deployments.map((d) => (
                <DeploymentRow key={d.id} ctx={ctx} d={d} live={d.id === live?.id} />
              ))}
            </div>
          )}
        </section>
        <aside className="repo-about" aria-label={t("env.about_name", { name: e.name })}>
          {live && (
            <section className="side-card ci-card" aria-label={t("env.now")}>
              <h2>{t("env.now")}</h2>
              <p className="row wrap" style={{ gap: 6 }}>
                <span>#{live.iid}</span>
                <Link className="ref-chip" to={refLink(ctx.web, "tree", live.ref)}>
                  {live.tag ? <Tag size={12} /> : <GitBranch size={12} />}
                  {live.ref}
                </Link>
                <Link className="sha" to={`${ctx.web}/-/commit/${live.sha}`}>
                  {live.sha.slice(0, 8)}
                </Link>
                <span>
                  {live.username && `${t("by", { name: live.username })} · `}
                  {ago(live.finished_at ?? live.created_at)}
                </span>
              </p>
              {(live.pipeline_iid != null || live.merge_request) && (
                <p className="row wrap small" style={{ gap: 8, margin: 0 }}>
                  <Trans t={t} i18nKey="env.from" components={{ origin: <DeploymentOrigin ctx={ctx} d={live} /> }} />
                </p>
              )}
              {live.build_id && (
                <Link className="ci-link" to={`${ctx.web}/-/jobs/${live.build_id}`}>
                  {t("env.its_job")} <ArrowRight size={14} />
                </Link>
              )}
            </section>
          )}
          <section className="side-card">
            <h2>{t("env.about")}</h2>
            <ul>
              {site && (
                <li>
                  <ExternalLink size={15} />
                  <a className="ellipsis" href={site} target="_blank" rel="noreferrer noopener">
                    {site.replace(/^https?:\/\//i, "")}
                  </a>
                </li>
              )}
              <li>
                <Layers size={15} />
                <span>{t("env.tier", { tier })}</span>
              </li>
              {e.protected && (
                <li>
                  <ShieldCheck size={15} />
                  <span>{t(DEPLOYERS[e.deploy_role ?? ""] ?? "env.only_some")}</span>
                </li>
              )}
              <li>
                <Rocket size={15} />
                <span>
                  {t("env.count", { count: e.deployments.length })}
                </span>
              </li>
              {e.auto_stop_at && e.state === "available" && (
                <li>
                  <Timer size={15} />
                  <span title={moment(e.auto_stop_at)}>{t("env.stops_itself", { when: until(e.auto_stop_at) })}</span>
                </li>
              )}
              {e.stop_build_id && (
                <li>
                  <Square size={15} />
                  <Link to={`${ctx.web}/-/jobs/${e.stop_build_id}`}>{t("env.stop_job")}</Link>
                </li>
              )}
              <li>
                <CalendarDays size={15} />
                <span>{t("env.created", { when: ago(e.created_at) })}</span>
              </li>
            </ul>
          </section>
        </aside>
      </div>
    </div>
  );
}

/** The page's emphasized card, when the latest deployment waits on someone (useDeployDecision). */
function DeployDecision({ ctx, e, d }: { ctx: Ctx; e: S["EnvironmentDetail"]; d: Deployment }) {
  const { decision } = useDeployDecision(ctx, e, d);
  return decision && <DecisionCard d={decision} />;
}

/** One deployment: where from, by whom, how it went; the live one is marked. */
/** The pipeline and merge request a deployment came from, as links. */
function DeploymentOrigin({ ctx, d }: { ctx: Ctx; d: Deployed }) {
  const { t } = useTranslation("ci");
  return (
    <>
      {d.pipeline_iid != null && <Link to={`${ctx.web}/-/pipelines/${d.pipeline_iid}`}>{t("pipeline_ref", { iid: d.pipeline_iid })}</Link>}
      {d.merge_request && (
        <Link to={`${ctx.web}/-/merge_requests/${d.merge_request.iid}`} title={d.merge_request.title}>
          <StateMark look={mrLook(d.merge_request.state)} size={12} /> !{d.merge_request.iid}
        </Link>
      )}
    </>
  );
}

function DeploymentRow({ ctx, d, live }: { ctx: Ctx; d: Deployed; live: boolean }) {
  const { t } = useTranslation("ci");
  // how long its job ran: the wait for someone to start it apart
  const took = d.job_duration ?? null;
  // when it went live (or stopped trying), as the card beside says
  const at = d.finished_at ?? d.created_at;
  return (
    <div className={`item deploy-row${live ? " live" : ""}`}>
      <span className={`row-icon st-${d.status}`}>
        <StatusIcon status={d.status} size={16} />
      </span>
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title">
          <span>#{d.iid}</span>
          <Link className="ref-chip" to={refLink(ctx.web, "tree", d.ref)}>
            {d.tag ? <Tag size={12} /> : <GitBranch size={12} />}
            {d.ref}
          </Link>
          {live && (
            <StateBadge tone="ok" icon={Radio}>
              {t("env.live")}
            </StateBadge>
          )}
        </div>
        <div className="row-meta">
          <span>{statusWord(d.status).toLowerCase()}</span>
          <Link className="sha" to={`${ctx.web}/-/commit/${d.sha}`}>
            {d.sha.slice(0, 8)}
          </Link>
          <DeploymentOrigin ctx={ctx} d={d} />
          {d.username && <span>{t("by", { name: d.username })}</span>}
          <span className="row-when" title={moment(at)}>
            {ago(at)}
          </span>
          {took != null && took > 0 && <span>{t("env.took", { time: duration(took) })}</span>}
        </div>
      </div>
      {d.build_id && (
        <Link className="btn small" to={`${ctx.web}/-/jobs/${d.build_id}`}>
          {t("env.job")}
        </Link>
      )}
      <span className="row-time" title={moment(at)}>
        {ago(at)}
      </span>
    </div>
  );
}
