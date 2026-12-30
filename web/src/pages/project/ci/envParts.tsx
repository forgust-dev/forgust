/* What the list of the environments, the page of each and the last two weeks say alike: what runs somewhere, since when,
 * how far behind it is, what comes to it, and the buttons that act on it. */
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { CircleCheck, Clock3, ExternalLink, GitBranch, Square, Tag, type LucideIcon } from "lucide-react";
import { api, compareLink, refLink, type S } from "../../../api/client";
import { useQueryClient } from "../../../api/query";
import type { Tone } from "../../../components/ui";
import { useConfirm } from "../../../shell/dialog";
import { useToast } from "../../../shell/toast";
import { ago, dayTime, moment } from "../../../words";
import { runsAt } from "../changes";
import type { Ctx } from "../Project";

export type Env = S["Environment"];
export type EnvRow = S["EnvironmentRow"];
export type Deployment = S["Deployed"];

export const STATE: Record<string, { label: "env.available" | "env.stopping" | "env.stopped"; tone: Tone; icon: LucideIcon }> = {
  available: { label: "env.available", tone: "ok", icon: CircleCheck },
  stopping: { label: "env.stopping", tone: "neutral", icon: Clock3 },
  stopped: { label: "env.stopped", tone: "neutral", icon: Square },
};

/** When a deployment went live, or stopped trying; one still on its way, when it was asked for. */
export const whenOf = (d: { finished_at?: string | null; created_at: string }) => d.finished_at ?? d.created_at;

/** Where the newest deployment is, when it is not what runs there: one canceled or skipped changed nothing. A job that
 *  waits for its turn starts by itself (`toStart` tells the one that waits for someone). */
export type Coming = "waits" | "queued" | "runs" | "failed";
export function comingOf(d: Deployment | null | undefined, toStart: boolean): Coming | undefined {
  if (!d) return undefined;
  if (d.status === "running") return "runs";
  if (d.status === "failed") return "failed";
  if (d.status === "created" || d.status === "blocked") return toStart ? "waits" : "queued";
}

/** What each says; its version in a tag of its own (`Trans`), which a tip leaves out (`untagged`). */
export const COMING = { waits: "env.waits", queued: "env.is_queued", runs: "env.is_deploying", failed: "env.did_fail" } as const satisfies Record<Coming, string>;
export const untagged = (said: string) => said.replaceAll("<v>", "").replaceAll("</v>", "");

/** A link to an environment's site, when it is a web address. */
export const siteOf = (e: Env) => (e.external_url && /^https?:\/\//i.test(e.external_url) ? e.external_url : null);

export function OpenSite({ e, small }: { e: Env; small?: boolean }) {
  const { t } = useTranslation("ci");
  const site = siteOf(e);
  return (
    site && (
      <a className={small ? "btn small" : "btn"} href={site} target="_blank" rel="noreferrer noopener">
        <ExternalLink size={small ? 13 : 14} aria-hidden /> {t("env.open")}
      </a>
    )
  );
}

/** What runs somewhere: its version, else its commit, and its branch when that is not the default one. */
export function Version({ web, main, d }: { web: string; main?: string | null; d: Pick<Deployment, "ref" | "tag" | "sha" | "version"> }) {
  return (
    <>
      {d.version ? (
        <Link className="ref-chip" to={refLink(web, "tree", d.version)}>
          <Tag size={12} aria-hidden /> <span className="ellipsis">{d.version}</span>
        </Link>
      ) : (
        <Link className="sha" to={`${web}/-/commit/${d.sha}`}>
          {d.sha.slice(0, 8)}
        </Link>
      )}
      {!d.tag && d.ref !== main && (
        <Link className="ref-chip" to={refLink(web, "tree", d.ref)}>
          <GitBranch size={12} aria-hidden /> <span className="ellipsis">{d.ref}</span>
        </Link>
      )}
    </>
  );
}

/** Since when it runs there. */
export function Since({ d }: { d: Deployment }) {
  const { t } = useTranslation("ci");
  return <span title={moment(whenOf(d))}>{t("env.since", { when: dayTime(Date.parse(whenOf(d))) })}</span>;
}

/** When, and by whom; `deployed`, once it runs there: a review app's line has its author's face, who may be another. */
export function WhenBy({ at, name, deployed }: { at: string; name?: string | null; deployed?: boolean }) {
  const { t } = useTranslation("ci");
  const when = ago(at);
  const says = deployed ? (name ? t("env.deployed_by", { when, name }) : t("env.deployed_when", { when })) : name ? t("env.when_by", { when, name }) : when;
  return <span title={moment(at)}>{says}</span>;
}

/** How far behind the default branch what runs there is, leading to the commits it does not have. */
export function BehindFact({ web, main: ref, d, behind }: { web: string; main?: string | null; d?: Deployment | null; behind?: S["EnvironmentBehind"] | null }) {
  const { t } = useTranslation(["ci", "common"]);
  if (!behind || !ref || !d) return null;
  const { commits: count, breaking } = behind;
  if (!count) return <span>{t("env.up_to_date", { ref })}</span>;
  return (
    <Link to={compareLink(web, runsAt(d), ref)}>
      {breaking ? t("env.behind_breaking", { count, ref, breaking: t("common:changes.breaking_n", { count: breaking }) }) : t("env.behind", { count, ref })}
    </Link>
  );
}

/** Stopping an environment, asked first in the app's dialog, with what it does. */
export function useStop(ctx: Ctx) {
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
