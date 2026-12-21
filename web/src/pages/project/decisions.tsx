import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Clock3, GitCommitHorizontal, Package, Play, RotateCcw, ShieldAlert, Tag, XCircle, type LucideIcon } from "lucide-react";
import { api, enc, qs, timeAgo, type S } from "../../api/client";
import { DecideCard, type DecideRow } from "../../components/decide";
import { awaiting } from "../../components/ui";
import { useConfirm } from "../../shell/dialog";
import { useAct } from "../../shell/toast";
import { useTags } from "./Code";
import type { Ctx } from "./Project";

/**
 * What there is to decide or to act on in a section: its page draws it as its dark card (one at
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
  act: { label: ReactNode; to?: string; run?: () => void };
  /** a second, lighter way, the card's only: open the log, compare */
  more?: ReactNode;
  rowsTitle?: ReactNode;
  rows?: DecideRow[];
  foot?: ReactNode;
};

/** A decision, and whether what it is made of is still on its way (the Overview waits for it). */
type Asked = { decision: Decision | null; pending: boolean };

function Act({ d, className }: { d: Decision; className: string }) {
  return d.act.to ? (
    <Link className={className} to={d.act.to}>
      {d.act.label}
    </Link>
  ) : (
    <button type="button" className={className} onClick={d.act.run}>
      {d.act.label}
    </button>
  );
}

/** A decision as its page's dark card. */
export function DecisionCard({ d }: { d: Decision }) {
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
          <Act d={d} className="btn run" />
          {d.more}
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
      <Act d={d} className="btn small" />
    </div>
  );
}

/** Before running a job: those that ask for a confirmation (`manual_confirmation`)
 *  ask it in the app's dialog. True to go on. */
export function useConfirmRun() {
  const confirm = useConfirm();
  return (j: S["JobDto"]) => (j.manual_confirmation ? confirm({ title: `Run ${j.name}?`, body: j.manual_confirmation, action: `Run ${j.name}` }) : Promise.resolve(true));
}

/**
 * An environment's latest deployment, when it waits on someone who can run it: a manual job
 * to start, or a failed one to run again. None otherwise.
 */
export function useDeployDecision(ctx: Ctx, env: { name: string } | undefined, d: S["Deployment"] | null | undefined): Asked {
  const qc = useQueryClient();
  const confirmRun = useConfirmRun();
  const wanted = !!d && d.build_id != null && d.status !== "success" && d.status !== "running";
  const job = useQuery({
    queryKey: ["job", ctx.p.id, d?.build_id],
    queryFn: () => api.get<S["JobDetail"]>(`/projects/${ctx.p.id}/jobs/${d!.build_id}`),
    enabled: wanted,
  });
  const run = useAct(() => {
    qc.invalidateQueries({ queryKey: ["environment", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["environments", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["job", ctx.p.id] });
  });
  // the first try only: a failing request's retries don't hold the page
  const pending = wanted && awaiting(job);
  const j = job.data;
  if (!env || !d || !j || !j.can_run) return { decision: null, pending };
  const where = (
    <>
      <span className="mono">{d.ref}</span> @<span className="mono">{d.sha.slice(0, 8)}</span>
    </>
  );
  if (j.status === "manual") {
    return {
      pending,
      decision: {
        key: "deploy",
        label: "Waiting for you",
        icon: Clock3,
        eyebrow: "Waiting for you",
        title: `Deploy #${d.iid} to ${env.name}`,
        sub: (
          <>
            {where}: {j.name} is a manual job, it runs when someone starts it.
          </>
        ),
        act: {
          label: (
            <>
              <Play size={14} /> Start
            </>
          ),
          run: async () => {
            if (await confirmRun(j)) run(() => api.post(`/projects/${ctx.p.id}/jobs/${j.id}/play`), `Started ${j.name}`);
          },
        },
      },
    };
  }
  if (j.status === "failed") {
    return {
      pending,
      decision: {
        key: "deploy",
        label: "The deployment failed",
        late: true,
        icon: XCircle,
        eyebrow: `Failed${j.finished_at ? ` ${timeAgo(j.finished_at)}` : ""}`,
        title: `Deploy #${d.iid} to ${env.name} failed`,
        sub: (
          <>
            {where}
            {j.failure_reason ? `: ${j.failure_reason.replaceAll("_", " ")}` : ""}. Look at its log, or run it again.
          </>
        ),
        act: {
          label: (
            <>
              <RotateCcw size={14} /> Run again
            </>
          ),
          run: () => run(() => api.post(`/projects/${ctx.p.id}/jobs/${j.id}/retry`), `Retrying ${j.name}`),
        },
        more: <Link to={`${ctx.web}/-/jobs/${j.id}`}>Open the log</Link>,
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
  const foot = more <= 0 ? undefined : onOpen ? `And ${more} more below.` : <Link to={`${ctx.web}/-/security`}>And {more} more in Security.</Link>;
  const parts = [counts.critical > 0 && `${counts.critical} critical`, counts.high > 0 && `${counts.high} high`].filter(Boolean).join(" and ");
  return {
    pending: !open && awaiting(q),
    decision: {
      key: "triage",
      label: "To triage",
      late: counts.critical > 0,
      icon: ShieldAlert,
      eyebrow: "To triage",
      title: `${parts} finding${urgent === 1 ? "" : "s"}`,
      sub: "Open on the default branch: fix them, or dismiss them with a reason.",
      act: top[0] ? { label: "Look at the first", ...(onOpen ? { run: () => onOpen(top[0]) } : { to: to(top[0]) }) } : { label: "Open the findings", to: `${ctx.web}/-/security` },
      rows: top.map((f) => ({
        key: String(f.id),
        tone: f.severity === "critical" ? "bad" : "warn",
        text: onOpen ? (
          <button type="button" className="decide-link" onClick={() => onOpen(f)} title={`${f.severity}: ${f.title}`}>
            {f.title}
          </button>
        ) : (
          <Link className="decide-link" to={to(f)} title={`${f.severity}: ${f.title}`}>
            {f.title}
          </Link>
        ),
        aside: whereText(f),
      })),
      foot,
    },
  };
}

/**
 * For those who release: what is not released yet. Tags newer than the latest release that have
 * none, and what the default branch gained since it. None when everything is released, or when
 * nothing ever was.
 */
export function useUnreleasedDecision(ctx: Ctx, latest: S["ReleaseDto"] | undefined): Asked {
  const tags = useTags(ctx, ctx.p.can_push);
  const ref = ctx.p.default_branch ?? "main";
  const since = useQuery({
    queryKey: ["compare", ctx.p.id, latest?.tag_name, ref, "commits"],
    // the commits only: the diff stops at one file
    queryFn: () => api.get<S["CompareResponse"]>(`${ctx.base}/compare${qs({ from: latest!.tag_name, to: ref, limit: 1 })}`),
    enabled: ctx.p.can_push && !!latest,
    staleTime: 60_000,
  });
  const pending = ctx.p.can_push && (awaiting(tags) || (!!latest && awaiting(since)));
  if (!ctx.p.can_push || !tags.data || (latest && !since.data)) return { decision: null, pending };
  const released = latest ? (tags.data.find((t) => t.name === latest.tag_name)?.commit?.committed_at ?? 0) : 0;
  const fresh = tags.data.filter((t) => !t.release && (!latest || (t.commit?.committed_at ?? 0) > released));
  const commits = since.data?.commits ?? [];
  if (fresh.length === 0 && commits.length === 0) return { decision: null, pending };
  // the commit list stops at 250
  const count = commits.length >= 250 ? "250+" : String(commits.length);
  const tagRows = fresh.slice(0, 2);
  const commitRows = commits.slice(0, 4 - tagRows.length);
  const hidden = commits.length - commitRows.length;
  const rows: DecideRow[] = [
    ...tagRows.map((t) => ({
      key: `tag:${t.name}`,
      icon: <Tag size={15} className="row-ic" />,
      text: (
        <>
          <code>{t.name}</code> {t.commit?.subject}
        </>
      ),
      aside: <Link to={`${ctx.web}/-/releases/new?tag=${enc(t.name)}`}>Release it</Link>,
    })),
    ...commitRows.map((c) => ({
      key: c.id,
      icon: <GitCommitHorizontal size={15} className="row-ic" />,
      text: <Link to={`${ctx.web}/-/commit/${c.id}`}>{c.subject}</Link>,
      aside: c.id.slice(0, 8),
    })),
  ];
  const first = fresh[0];
  return {
    pending,
    decision: {
      key: "unreleased",
      label: "Not released yet",
      icon: Package,
      eyebrow: "Not released yet",
      // the title says what the button does: release the tag, else what the branch gained
      title: first ? (fresh.length === 1 ? `${first.name} has no release` : `${fresh.length} tags have no release`) : `${count} commit${commits.length === 1 ? "" : "s"} on ${ref} since ${latest!.tag_name}`,
      sub: latest
        ? first && commits.length > 0
          ? `${count} commit${commits.length === 1 ? "" : "s"} on ${ref} since ${latest.tag_name}, released ${timeAgo(latest.released_at)}.`
          : `${latest.name} was released ${timeAgo(latest.released_at)}.`
        : "Give a tag its notes and files.",
      act: { label: first ? `Release ${first.name}` : "Create release", to: `${ctx.web}/-/releases/new${first ? `?tag=${enc(first.name)}` : ""}` },
      more: latest && commits.length > 0 && (
        <Link to={`${ctx.web}/-/compare/${latest.tag_name}...${ref}`}>
          Compare {latest.tag_name}…{ref}
        </Link>
      ),
      rowsTitle: tagRows.length === 0 && commitRows.length > 0 ? `Latest on ${ref}` : undefined,
      rows,
      foot: hidden > 0 ? `And ${hidden} more commit${hidden === 1 ? "" : "s"}.` : undefined,
    },
  };
}
