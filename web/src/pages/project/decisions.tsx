import type { ReactNode } from "react";
import { Trans, useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "../../api/query";
import type { TFunction } from "i18next";
import { ChevronDown, Clock3, Package, Play, RotateCcw, ShieldAlert, X, XCircle, type LucideIcon } from "lucide-react";
import { api, enc, qs, type S } from "../../api/client";
import { ago } from "../../words";
import { Menu, type MenuItem } from "../../components/controls";
import { DecideCard, type DecideRow } from "../../components/decide";
import { awaiting, BusyButton } from "../../components/ui";
import { useConfirm } from "../../shell/dialog";
import { attentionQuery } from "../../prefetch";
import { useAct, useToast } from "../../shell/toast";
import { runsAt, useChangeRows, useChanges } from "./changes";
import { useTags } from "./Code";
import { jobOf, useDeploy, versionOf } from "./deploy";
import type { Ctx } from "./Project";

/**
 * What there is to decide or to act on in a section, in the language chosen: its page draws it as its dark card (one at
 * most), and the project's Overview draws the most pressing one so, the others as rows. One
 * source for both, so the two say the same thing and offer the same action.
 */
export type Decision = {
  key: string;
  /** the card's name for assistive tech */
  label: string;
  icon: LucideIcon;
  /** what kind of decision it is, after the icon: "Waiting for you", "To triage" */
  eyebrow: string;
  /** something failed or is critical: in red */
  late?: boolean;
  title: ReactNode;
  sub?: ReactNode;
  act: { label: ReactNode; to?: string; run?: () => Promise<unknown> };
  /** a second, lighter way, the card's only: open the log, compare */
  more?: ReactNode;
  /** it may be put away, by the one it asks, for themselves alone: until when, to choose from */
  dismiss?: MenuItem[];
  rowsTitle?: ReactNode;
  rows?: DecideRow[];
  foot?: ReactNode;
};

/** A decision, and whether what it is made of is still on its way (the Overview waits for it). */
type Asked = { decision: Decision | null; pending: boolean };

function Act({ d, className }: { d: Decision; className: string }) {
  const { to, run, label } = d.act;
  return to ? (
    <Link className={className} to={to}>
      {label}
    </Link>
  ) : (
    <BusyButton className={className} run={run!}>
      {label}
    </BusyButton>
  );
}

/** A decision as its page's dark card. */
export function DecisionCard({ d }: { d: Decision }) {
  const { t } = useTranslation("mergeRequests");
  const Icon = d.icon;
  return (
    <DecideCard
      label={d.label}
      late={d.late}
      eyebrow={
        <>
          <Icon size={14} aria-hidden /> {d.eyebrow}
        </>
      }
      title={d.title}
      sub={d.sub}
      actions={
        <>
          <Act d={d} className="btn run wrap" />
          {d.more}
          {d.dismiss && (
            <Menu
              title={t("decide.dismiss_title")}
              align="start"
              items={d.dismiss}
              trigger={
                <button type="button" className="link-btn">
                  {t("decide.dismiss")} <ChevronDown size={14} aria-hidden />
                </button>
              }
            />
          )}
        </>
      }
      rowsTitle={d.rowsTitle}
      rows={d.rows}
      foot={d.foot}
    />
  );
}

/** A decision as a row of a list: what, in a line, and its action. */
export function DecisionRow({ d }: { d: Decision }) {
  const { t } = useTranslation("mergeRequests");
  const Icon = d.icon;
  return (
    <div className="item decision-row">
      <span className={`row-icon${d.late ? " late" : ""}`}>
        <Icon size={16} aria-label={d.eyebrow} />
      </span>
      <div className="grow">
        <div className="row-title">{d.title}</div>
        {/* a sentence: one part of the row's facts */}
        {d.sub && (
          <div className="row-meta">
            <span>{d.sub}</span>
          </div>
        )}
      </div>
      <Act d={d} className="btn small wrap" />
      {d.dismiss && (
        <Menu
          title={t("decide.dismiss_title")}
          items={d.dismiss}
          trigger={
            <button type="button" className="icon-btn" title={t("decide.dismiss")} aria-label={t("decide.dismiss")}>
              <X size={14} />
            </button>
          }
        />
      )}
    </div>
  );
}

/** Before running a job: those that ask for a confirmation (`manual_confirmation`)
 *  ask it in the app's dialog. True to go on. */
export function useConfirmRun() {
  const { t } = useTranslation("mergeRequests");
  const confirm = useConfirm();
  return (j: S["JobDto"]) => (j.manual_confirmation ? confirm({ title: t("decide.run_title", { name: j.name }), body: j.manual_confirmation, action: t("decide.run", { name: j.name }) }) : Promise.resolve(true));
}

/**
 * An environment's latest deployment, when it waits on the one reading, who may deploy there (`env.may`): a manual
 * job to start, or a failed one to run again. None otherwise. `live`: what runs there meanwhile, which it takes the
 * place of: what it brings is said beside.
 */
export function useDeployDecision(ctx: Ctx, env: { name: string; may: boolean } | undefined, d: S["Deployed"] | null | undefined, live?: S["Deployed"] | null): Asked {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const qc = useQueryClient();
  const deploy = useDeploy(ctx);
  const changeRows = useChangeRows(ctx.web);
  const wanted = !!env?.may && !!d && d.build_id != null && d.status !== "success" && d.status !== "running";
  const job = useQuery({ ...jobOf(ctx, d?.build_id ?? 0), enabled: wanted });
  const changes = useChanges(ctx, wanted ? d.sha : undefined, live?.sha);
  const run = useAct(() => {
    qc.invalidateQueries({ queryKey: ["environment", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["environments", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["job", ctx.p.id] });
  });
  // the first try only: a failing request's retries don't hold the page
  const pending = wanted && (awaiting(job) || awaiting(changes));
  const j = job.data;
  if (!wanted || !j || !j.can_run) return { decision: null, pending };
  // its title says its tag, or its commit; here the other one
  const where = d.tag ? (
    <span className="mono">{d.sha.slice(0, 8)}</span>
  ) : (
    <>
      <span className="mono">{d.ref}</span> @<span className="mono">{d.sha.slice(0, 8)}</span>
    </>
  );
  const what = { version: versionOf(d), env: env.name };
  // each has commits the other does not: neither a step ahead nor one back, nothing is said
  const c = changes.data;
  const step = c && !c.commits !== !c.behind ? c : undefined;
  const brings = step && live && { rowsTitle: whatItBrings(t, step), ...changeRows(step, runsAt(live), runsAt(d)) };
  if (j.status === "manual") {
    return {
      pending,
      decision: {
        ...brings,
        key: "deploy",
        label: t("decide.waiting"),
        icon: Clock3,
        eyebrow: t("decide.waiting"),
        title: t("decide.deploy", what),
        sub: <Trans t={t} i18nKey="decide.manual" values={{ job: j.name }} components={{ where, job: <span className="mono" /> }} />,
        act: {
          label: (
            <>
              <Play size={14} /> {t("decide.start")}
            </>
          ),
          run: () => deploy({ env: env.name, d, live, way: "start" }),
        },
      },
    };
  }
  if (j.status === "failed") {
    return {
      pending,
      decision: {
        ...brings,
        key: "deploy",
        label: t("decide.deploy_failed"),
        late: true,
        icon: XCircle,
        eyebrow: j.finished_at ? t("decide.failed_when", { when: ago(j.finished_at) }) : t("decide.failed"),
        title: t("decide.failed_title", what),
        sub: (
          <Trans
            t={t}
            i18nKey={j.failure_reason ? "decide.failed_why" : "decide.failed_sub"}
            values={{ why: j.failure_reason && t(`common:failure.${j.failure_reason as "script_failure"}`, { defaultValue: j.failure_reason.replaceAll("_", " ") }) }}
            components={{ where }}
          />
        ),
        act: {
          label: (
            <>
              <RotateCcw size={14} /> {t("decide.again")}
            </>
          ),
          run: () => run(() => api.post(`/projects/${ctx.p.id}/jobs/${j.id}/retry`), t("decide.retrying", { name: j.name })),
        },
        more: <Link to={`${ctx.web}/-/jobs/${j.id}`}>{t("decide.open_log")}</Link>,
      },
    };
  }
  return { decision: null, pending };
}

/** The default branch's open findings, as the triage reads them: the same request everywhere. */
export const useOpenFindings = (ctx: Ctx, enabled: boolean) =>
  useQuery({
    queryKey: ["security", ctx.p.id, "detected", "triage"],
    queryFn: () => api.get<S["SecurityOverview"]>(`/projects/${ctx.p.id}/security/findings${qs({ state: "detected", per_page: 100 })}`),
    enabled,
  });

type Finding = S["Finding"];

/** Where a finding is, in a few words: a file and line, a package, or an image. */
export function whereText(f: Finding) {
  if (f.report_type === "dependency_scanning" && f.package_name) return `${f.package_name}@${f.package_version ?? "?"}`;
  if (f.report_type === "container_scanning") return f.image ?? f.package_name ?? "";
  return f.file ? `${f.file}${f.start_line ? `:${f.start_line}` : ""}` : "";
}

/**
 * The critical and high findings still open on the default branch, to fix or to dismiss. `open`:
 * the open findings when the page already has them; `onOpen`: how the page opens one (else a
 * link to the Security page, which opens it). None when there are none.
 */
export function useTriageDecision(ctx: Ctx, counts: S["SecurityCounts"] | undefined, open?: Finding[], onOpen?: (f: Finding) => void): Asked {
  const { t } = useTranslation("mergeRequests");
  const urgent = counts ? counts.critical + counts.high : 0;
  const q = useOpenFindings(ctx, urgent > 0 && !open);
  if (!counts || urgent === 0) return { decision: null, pending: false };
  const rank = (f: Finding) => (f.severity === "critical" ? 0 : 1);
  const top = (open ?? q.data?.findings ?? [])
    .filter((f) => f.severity === "critical" || f.severity === "high")
    .sort((a, b) => rank(a) - rank(b))
    .slice(0, 4);
  const to = (f: Finding) => `${ctx.web}/-/security?finding=${f.id}`;
  // the Security page lists them under the card; elsewhere they are on that page
  const more = top.length > 0 ? urgent - top.length : 0;
  const foot = more <= 0 ? undefined : onOpen ? t("decide.more_below", { count: more }) : <Link to={`${ctx.web}/-/security`}>{t("decide.more_security", { count: more })}</Link>;
  const title =
    counts.critical === 0
      ? t("decide.high", { count: counts.high })
      : counts.high === 0
        ? t("decide.critical", { count: counts.critical })
        : t("decide.both", { critical: t("decide.both_critical", { count: counts.critical }), high: t("decide.both_high", { count: counts.high }) });
  const said = (f: Finding) => t(f.severity === "critical" ? "decide.is_critical" : "decide.is_high", { title: f.title });
  return {
    pending: !open && awaiting(q),
    decision: {
      key: "triage",
      label: t("decide.triage"),
      late: counts.critical > 0,
      icon: ShieldAlert,
      eyebrow: t("decide.triage"),
      title,
      sub: t("decide.triage_sub"),
      act: top[0] ? { label: t("decide.first"), ...(onOpen ? { run: async () => onOpen(top[0]) } : { to: to(top[0]) }) } : { label: t("decide.open_findings"), to: `${ctx.web}/-/security` },
      rows: top.map((f) => ({
        key: String(f.id),
        tone: f.severity === "critical" ? "bad" : "warn",
        text: onOpen ? (
          <button type="button" className="decide-link" onClick={() => onOpen(f)} title={said(f)}>
            {f.title}
          </button>
        ) : (
          <Link className="decide-link" to={to(f)} title={said(f)}>
            {f.title}
          </Link>
        ),
        aside: whereText(f),
      })),
      foot,
    },
  };
}

/** What a deployment brings in the place of the one that runs, or that it takes away what came since. */
function whatItBrings(t: TFunction<["mergeRequests", "common"]>, { commits, behind, breaking }: S["GraphChanges"]) {
  if (!commits) return t("decide.goes_back", { count: behind });
  if (!breaking) return t("decide.brings", { count: commits });
  return t("decide.brings_breaking", { count: commits, breaking: t("common:changes.breaking_n", { count: breaking }) });
}

/**
 * The reminder of what is not released yet, put away by whoever it asks, for themselves (the server
 * keeps it: the phone knows what the desktop did): until the next release, or for good.
 */
function useReleaseReminder(ctx: Ctx) {
  const { t } = useTranslation("mergeRequests");
  const qc = useQueryClient();
  const toast = useToast();
  const attention = useQuery({ ...attentionQuery(ctx.p.id), enabled: ctx.p.can_push });
  const path = `/projects/${ctx.p.id}/release_reminder`;
  const change = (send: () => Promise<unknown>, done?: () => void) =>
    send()
      .then(() => qc.refetchQueries({ queryKey: attentionQuery(ctx.p.id).queryKey }))
      .then(done, toast.error);
  const show = () => void change(() => api.del(path));
  return {
    pending: awaiting(attention),
    hidden: !!attention.data?.release_reminder_hidden,
    show,
    hide: (for_good: boolean) => void change(() => api.put(path, { for_good }), () => toast.ok(t("decide.dismissed"), { detail: t("decide.dismissed_back"), undo: show })),
  };
}

/** The last release out, among the newest ones: by the numbers, as the server says (`latest`), else the newest. */
export const latestOf = (list: S["ReleaseDto"][] = []) => list.find((r) => r.latest) ?? list.find((r) => !r.upcoming_release);

/**
 * For those who release: what is not released yet. The newest tag newer than the latest release
 * that has none, with its own commits since that release; else what the default branch gained
 * since it. None when everything is released, or when nothing ever was.
 */
export function useUnreleasedDecision(ctx: Ctx, latest: S["ReleaseDto"] | undefined): Asked & { showAgain?: () => void } {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const tags = useTags(ctx, { enabled: ctx.p.can_push });
  const changeRows = useChangeRows(ctx.web);
  const ref = ctx.p.default_branch ?? "main";
  const released = latest ? (tags.data?.find((x) => x.name === latest.tag_name)?.commit?.committed_at ?? 0) : 0;
  // the tags made since the latest release that have none, the newest first
  const fresh = (tags.data ?? [])
    .filter((x) => !x.release && x.can_release && (!latest || (x.commit?.committed_at ?? 0) > released))
    .sort((a, b) => (b.commit?.committed_at ?? 0) - (a.commit?.committed_at ?? 0));
  const first = fresh[0];
  const reminder = useReleaseReminder(ctx);
  // what the card is about: that tag, else the default branch
  const to = first?.name ?? ref;
  const since = useChanges(ctx, ctx.p.can_push && tags.data ? to : undefined, latest?.tag_name);
  const pending = ctx.p.can_push && (awaiting(tags) || (!!latest && awaiting(since)) || reminder.pending);
  if (!ctx.p.can_push || !tags.data || (latest && !since.data)) return { decision: null, pending };
  const count = since.data?.commits ?? 0;
  if (fresh.length === 0 && count === 0) return { decision: null, pending };
  if (reminder.hidden) return { decision: null, pending, showAgain: reminder.show };
  const breaking = since.data?.breaking ? t("common:changes.breaking_n", { count: since.data.breaking }) : undefined;
  const what = latest && { count, ref, name: first?.name, tag: latest.tag_name, when: ago(latest.released_at), breaking };
  return {
    pending,
    decision: {
      key: "unreleased",
      label: t("decide.unreleased"),
      icon: Package,
      eyebrow: t("decide.unreleased"),
      // the title says what the button does: release the tag, else what the branch gained
      title: first ? (fresh.length === 1 ? t("decide.no_release", { name: first.name }) : t("decide.tags_no_release", { count: fresh.length })) : t(breaking ? "decide.on_since_breaking" : "decide.on_since", what!),
      sub: latest
        ? first && count > 0
          ? t(breaking ? "decide.in_since_breaking" : "decide.in_since", what!)
          : t("decide.was_released", { name: latest.name, when: ago(latest.released_at) })
        : t("decide.give_notes"),
      act: { label: first ? t("decide.release", { name: first.name }) : t("decide.create"), to: `${ctx.web}/-/releases/new${first ? `?tag=${enc(first.name)}` : ""}` },
      ...(latest &&
        since.data &&
        count > 0 && {
          rowsTitle: first ? t("decide.in", { name: first.name }) : t("decide.contents"),
          ...changeRows(since.data, latest.tag_name, to),
        }),
      dismiss: [
        { label: t("decide.until_release"), icon: <Clock3 size={15} />, onSelect: () => reminder.hide(false) },
        { label: t("decide.for_good"), icon: <X size={15} />, onSelect: () => reminder.hide(true) },
      ],
    },
  };
}
