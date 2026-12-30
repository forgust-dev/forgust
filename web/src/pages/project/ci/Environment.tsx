import { useEffect, useState } from "react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { ChevronDown, Play, Radio, RotateCcw, Square, Undo2 } from "lucide-react";
import { api, type S } from "../../../api/client";
import { useQuery, useQueryClient } from "../../../api/query";
import { DetailHead } from "../../../components/DetailHead";
import { StateMark, mrLook } from "../../../components/states";
import { BusyButton, Empty, Q, StateBadge } from "../../../components/ui";
import { useConfirm } from "../../../shell/dialog";
import { useCiLive } from "../../../shell/live";
import { usePageTitle } from "../../../shell/title";
import { useToast } from "../../../shell/toast";
import { ago, moment, until } from "../../../words";
import { ChangeList, ChangeTitle, deployedAt, FirstChanges, useCommits } from "../changes";
import { DecisionCard, useDeployDecision } from "../decisions";
import { useDeploy, versionOf } from "../deploy";
import type { Ctx } from "../Project";
import { StatusIcon, duration, statusWord } from "./Status";
import { BehindFact, comingOf, OpenSite, siteOf, STATE, useStop, Version, whenOf } from "./envParts";

type Detail = S["EnvironmentDetail"];
/** A deployment of an environment's page, with what it brought. */
type Deployed = S["DeploymentRow"];

/** Who may deploy to a protected environment, by the role it asks for at least. */
const DEPLOYERS: Record<string, "env.only_developer" | "env.only_maintainer" | "env.only_owner"> = {
  developer: "env.only_developer",
  maintainer: "env.only_maintainer",
  owner: "env.only_owner",
};

/** The page holds the last hundred: one with fewer holds them all. */
const PAGE = 100;

/** An environment's page: what waits for you there, what runs, and what each deployment brought, with the way back. */
export function EnvironmentPage({ ctx, id }: { ctx: Ctx; id: number }) {
  const { t } = useTranslation("ci");
  useCiLive(ctx.p.id);
  const q = useQuery({ queryKey: ["environment", ctx.p.id, id], queryFn: () => api.get<Detail>(`/projects/${ctx.p.id}/environments/${id}`) });
  const e = q.data;
  usePageTitle(e && t("env.page_title", { name: e.name }));
  const newest = e?.state === "available" ? e.deployments[0] : undefined;
  const { decision, pending } = useDeployDecision(ctx, e && newest && { name: e.name, may: newest.can_run }, newest, e?.deployments.find((d) => d.iid === e.live));
  // the card comes with the page; later, it takes the place of a row
  const [shown, setShown] = useState<number>();
  if (e && !pending && shown !== e.id) setShown(e.id);
  return (
    <Q q={q} hold={pending && shown !== e?.id}>
      {(e) => (
        <div className="stack env-page">
          <Head ctx={ctx} e={e} />
          {decision && <DecisionCard d={decision} />}
          <Deployments ctx={ctx} e={e} apart={decision ? newest : undefined} />
        </div>
      )}
    </Q>
  );
}

function Head({ ctx, e }: { ctx: Ctx; e: Detail }) {
  const { t } = useTranslation("ci");
  const nav = useNavigate();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const stop = useStop(ctx);
  const state = STATE[e.state];
  const [site, mr] = [siteOf(e), e.merge_request];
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
    <DetailHead
      state={
        <>
          <StateBadge tone={state?.tone ?? "neutral"} icon={state?.icon ?? Square} className="mr-state">
            {state ? t(state.label) : e.state}
          </StateBadge>
          {/* "other" says nothing */}
          {e.tier !== e.name && e.tier !== "other" && <span>{t(`tier.${e.tier as "other"}`, { defaultValue: e.tier })}</span>}
          {mr && (
            <span>
              <StateMark look={mrLook(mr.state)} size={14} /> <Link to={`${ctx.web}/-/merge_requests/${mr.iid}`}>{mr.title}</Link> !{mr.iid}
            </span>
          )}
          {site && (
            <a href={site} target="_blank" rel="noreferrer noopener">
              {site.replace(/^https?:\/\//i, "").replace(/\/$/, "")}
            </a>
          )}
          <BehindFact web={ctx.web} main={ctx.p.default_branch} d={e.deployments.find((d) => d.iid === e.live)} behind={e.behind} />
          {e.protected && <span>{t(DEPLOYERS[e.deploy_role ?? ""] ?? "env.only_some")}</span>}
          {e.auto_stop_at && e.state === "available" && <span title={moment(e.auto_stop_at)}>{t("env.stops", { when: until(e.auto_stop_at) })}</span>}
          <span title={moment(e.created_at)}>{t("created", { when: ago(e.created_at) })}</span>
        </>
      }
      title={e.name}
      words={
        <>
          {e.state === "available" && e.can_stop && (
            <button type="button" className="btn" onClick={() => stop(e)}>
              <Square size={13} aria-hidden /> {t("env.stop_action")}
            </button>
          )}
          <OpenSite e={e} />
        </>
      }
      // deleting history is a maintainer's, as the API has it
      remove={e.state === "stopped" && ctx.p.can_admin && { label: t("env.delete_label", { name: e.name }), title: t("env.delete_this"), onClick: remove }}
    />
  );
}

/** What was deployed there, the newest first; `apart`: the one that has the page's card. */
function Deployments({ ctx, e, apart }: { ctx: Ctx; e: Detail; apart?: Deployed }) {
  const { t } = useTranslation("ci");
  const [all, setAll] = useState(false);
  const { hash } = useLocation();
  // one of them named by the address, as the last weeks do
  useEffect(() => {
    if (hash.startsWith("#deployment-")) document.getElementById(hash.slice(1))?.scrollIntoView({ block: "center" });
  }, [hash]);
  const live = e.deployments.find((d) => d.iid === e.live);
  // the last one that waits is still to come, unless another one went through since: a roll back is none
  const waits = e.deployments.find((d) => d.to_start);
  const went = e.deployments.filter((d) => d.status === "success");
  const before = new Set(went.filter((d) => waits && d.iid < waits.iid).map((d) => d.sha));
  const coming = waits && went.every((d) => d.iid < waits.iid || before.has(d.sha)) ? waits : undefined;
  const never = (d: Deployed) => (d.to_start && d !== coming) || d.status === "canceled" || d.status === "skipped";
  const list = e.deployments.filter((d) => d !== apart);
  const ran = list.filter((d) => !never(d));
  const others = list.filter(never);
  const whole = e.deployments.length < PAGE;
  const row = (d: Deployed) => (
    <DeploymentRow
      key={d.id}
      ctx={ctx}
      e={e}
      d={d}
      live={live}
      before={e.deployments.find((x) => x.iid === d.brought?.since)}
      first={whole && d.status === "success" && !e.deployments.some((x) => x.status === "success" && x.iid < d.iid)}
      named={hash === `#deployment-${d.iid}`}
    />
  );
  const open = all || !ran.length;
  return (
    <section className="stack" style={{ gap: 8 }} aria-label={t("env.deployments")}>
      <h2 className="section-title">
        {t("env.deployments")}
        {whole && list.length > 0 && <span className="section-count"> {list.length}</span>}
      </h2>
      {list.length === 0 ? (
        <Empty>{t(apart ? "env.nothing_else" : "env.nothing")}</Empty>
      ) : (
        <div className="list rows">
          {ran.map(row)}
          {!open && others.length > 0 && (
            <div className="item">
              <button type="button" className="btn small flow-fold" aria-expanded={false} onClick={() => setAll(true)}>
                {t("env.never_ran", { count: others.length })} <ChevronDown size={13} aria-hidden />
              </button>
            </div>
          )}
          {open && others.map(row)}
        </div>
      )}
    </section>
  );
}

/** A deployment: its version, by whom, then what it brought, which unfolds under it, and the way back to it.
 *  `before`: the one that ran there before it. */
function DeploymentRow({ ctx, e, d, live, before, first, named }: { ctx: Ctx; e: Detail; d: Deployed; live?: Deployed; before?: Deployed; first: boolean; named: boolean }) {
  const { t } = useTranslation(["ci", "common"]);
  const commits = useCommits();
  const deploy = useDeploy(ctx);
  const [open, setOpen] = useState(false);
  const { brought: b } = d;
  // a single change is told whole on the row
  const several = b && b.commits > 1 && before ? { ...b, before } : undefined;
  const how = comingOf(d, d.to_start);
  const at = whenOf(d);
  const start = d.to_start && d.can_run && e.state === "available";
  return (
    <div className={`item deploy-row${d === live ? " live" : ""}${named ? " named" : ""}`} id={`deployment-${d.iid}`}>
      <span className={`row-icon st-${d.status}`}>
        <StatusIcon status={d.status} size={16} />
      </span>
      <div className="grow">
        <div className="row-title">
          <Version web={ctx.web} main={ctx.p.default_branch} d={d} />
          {d === live && (
            <StateBadge tone="ok" icon={Radio}>
              {t("env.live")}
            </StateBadge>
          )}
          {several && !several.back && several.breaking > 0 && <span className="pill">{t("common:changes.breaking_n", { count: several.breaking })}</span>}
          <span className="deploy-by">
            {d.status !== "success" && <span className={`env-next ${how ?? ""}`}>{how ? t(`env.its_${how}`) : statusWord(d.status).toLowerCase()}</span>}
            {d.username && <span>{t("by", { name: d.username })}</span>}
            {d.build_id != null && (
              <Link to={`${ctx.web}/-/jobs/${d.build_id}`} title={d.job_duration ? t("env.took", { time: duration(d.job_duration) }) : undefined}>
                {t("env.job_of_it")}
              </Link>
            )}
            <span className="row-when" title={moment(at)}>
              {ago(at)}
            </span>
          </span>
        </div>
        <div className="deploy-says">
          {b?.back && before ? (
            t("env.back_from", { version: versionOf(before) })
          ) : b && b.commits > 1 ? (
            <FirstChanges of={b.changes} />
          ) : b?.changes[0] ? (
            <ChangeTitle web={ctx.web} c={b.changes[0]} />
          ) : b ? (
            t("env.same_again")
          ) : first ? (
            t("env.first_here")
          ) : (
            d.title
          )}
        </div>
      </div>
      {several ? (
        <button type="button" className="btn small flow-fold" aria-expanded={open} onClick={() => setOpen(!open)}>
          {several.back ? t("env.went_back", { count: several.commits }) : commits(several.commits, 0)} <ChevronDown size={13} aria-hidden />
        </button>
      ) : null}
      {start && (
        <BusyButton className="btn small deploy-again" run={() => deploy({ env: e.name, d, live, way: "start" })}>
          <Play size={12} aria-hidden /> {t("env.deploy")}
        </BusyButton>
      )}
      {d.again && live && (
        <BusyButton
          className="btn small deploy-again"
          disabled={e.busy}
          title={e.busy ? t("env.busy") : undefined}
          run={() => deploy({ env: e.name, d, live, way: d.again! })}
        >
          {d.again === "back" ? <Undo2 size={13} aria-hidden /> : <RotateCcw size={13} aria-hidden />} {t(d.again === "back" ? "env.roll_back" : "env.deploy_again")}
        </BusyButton>
      )}
      <span className="row-time" title={moment(at)}>
        {ago(at)}
      </span>
      {several && open && <ChangeList ctx={ctx} from={deployedAt(several.before)} to={deployedAt(d)} />}
    </div>
  );
}
