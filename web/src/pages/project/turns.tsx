/* Whose turn it is on a merge request, where it is listed: the button of whoever does what comes next, or what it waits
 * for. The server says which (`services/turns.rs`); the list of merge requests, the one of issues and their board, and a
 * merge request's own page say it alike. */
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { Ban, CheckCircle2, ChevronLeft, ChevronRight, CirclePause, Clock3, Eye, FileWarning, GitMerge, GitMergeConflict, Loader2, MessageSquare, Play, ShieldAlert, Unlink, UserPlus, XCircle, type LucideIcon } from "lucide-react";
import { api, qs, type S } from "../../api/client";
import { useQueryClient } from "../../api/query";
import { PeoplePicker } from "../../components/people";
import { StateOf, mrLook } from "../../components/states";
import { StateBadge, type Tone } from "../../components/ui";
import { usePrefetch } from "../../prefetch";
import { useConfirm } from "../../shell/dialog";
import { useProjectEvents } from "../../shell/live";
import { useToast } from "../../shell/toast";
import { either, listed } from "../../words";
import { firstName } from "./blocks";
import { ClashWords } from "./clashes";
import { clashesQuery, mrQuery, mrStatusQuery, useMrAct } from "./mrQueries";
import type { Ctx } from "./Project";

type Turn = S["Turn"];
type Person = S["UserBrief"];
type Named = Pick<Person, "username"> & { name?: string | null };

const say = i18next.getFixedT(null, "turns");

export const callName = (p: Named) => firstName(p.name || p.username);
/** People as a sentence names them: "Bob", "Bob and Carol", "3 people". */
export const called = (people: Named[]) => (people.length > 2 ? say("people", { count: people.length }) : listed(people.map(callName)));
const theyApproved = (people: Named[]) => say("approved", { who: called(people), count: people.length });
/** Who did something to it, the viewer (`me`, a username) as "you". */
const by = (people: Named[], me: string | undefined, says: (key: "by" | "by_you" | "by_you_and", who: string) => string) => {
  const others = people.filter((p) => p.username !== me);
  return says(others.length === people.length ? "by" : others.length ? "by_you_and" : "by_you", called(others));
};
export const approvedBy = (people: Named[], me?: string) => by(people, me, (key, who) => i18next.t(`mergeRequests:approved_${key}`, { who }));
export const reviewedBy = (people: Named[], me?: string) => by(people, me, (key, who) => say(`path.reviewed_${key}`, { who }));
const askedChanges = (people: Named[]) => say("changes", { who: called(people), count: people.length });
/** Whom it is assigned to, the viewer first. */
export const assignedTo = (people: Person[], me?: number) =>
  people.some((p) => p.id === me)
    ? people.length > 1
      ? say("row.assigned_with", { who: called(people.filter((p) => p.id !== me)) })
      : say("row.assigned_you")
    : say("row.assigned", { who: called(people) });

/** A title without what makes it a draft (`is_draft_title` in services/mr.rs), where the draft is said beside it. */
export const plainTitle = (title: string) => title.replace(/^\s*(draft:|\[draft\]|\(draft\)|wip:|\[wip\])\s*/i, "") || title;

/** Whose turn it is, when it is somebody else's: "Bob", "Bob or Carol"; of more, nobody is named. */
export const whoseTurn = ({ yours, whose: [one, or, ...more] }: Turn) => (yours || !one || more.length ? undefined : either(callName(one), or && callName(or)));

/** What it waits for, for whoever does not do it: its words, its tone and its icon. In the language chosen: a component
 *  that calls it also calls `useTranslation`. */
export function waitOf(t: Turn): { says: string; tone: Tone; icon: LucideIcon } {
  const grey = (icon: LucideIcon, says: string) => ({ tone: "neutral" as const, icon, says });
  switch (t.step) {
    case "review":
      return grey(
        Clock3,
        t.yours ? say("wait.your_review") : t.whose.length === 1 ? say("wait.review", { name: callName(t.whose[0]) }) : t.whose.length ? say("wait.reviews", { count: t.whose.length }) : say("wait.any_review"),
      );
    case "draft":
      return grey(mrLook("opened", true).icon, i18next.t("mr_state.draft"));
    case "train":
      return { tone: "info", icon: Clock3, says: say("wait.train") };
    case "branch_gone":
      return grey(Unlink, say("wait.branch_gone"));
    case "conflicts":
      return { tone: "danger", icon: GitMergeConflict, says: say("wait.conflicts") };
    case "failed":
      return t.pipeline?.status === "canceled" ? grey(Ban, say("wait.canceled")) : { tone: "danger", icon: XCircle, says: say("wait.failed") };
    case "changes":
      return { tone: "warn", icon: FileWarning, says: t.people.length ? askedChanges(t.people) : say("wait.changes") };
    case "after":
      return grey(Clock3, say("wait.after", { iid: t.after }));
    case "hold":
      return grey(CirclePause, say("wait.hold"));
    case "running":
      return { tone: "info", icon: Loader2, says: say("wait.running") };
    case "threads":
      return grey(MessageSquare, say("wait.threads", { count: t.count }));
    case "reviewer":
      return grey(UserPlus, say("wait.reviewer"));
    case "approvals":
      return grey(Clock3, t.count ? say("wait.approvals", { count: t.count }) : say("wait.more_approvals"));
    case "no_pipeline":
      return grey(Play, say(t.pipeline ? "wait.pipeline_waits" : "wait.no_pipeline"));
    case "findings":
      return { tone: "warn", icon: ShieldAlert, says: say("wait.findings", { count: t.count }) };
    case "blocked":
      return grey(Ban, say("wait.blocked"));
    case "ready": {
      const who = t.auto ? undefined : whoseTurn(t);
      return who ? grey(Clock3, say("wait.merge", { who })) : { tone: "ok", icon: CheckCircle2, says: say(t.auto ? "wait.auto" : "wait.ready") };
    }
  }
}

/** A state among others is a pill; what is only not done yet, grey words (`bare`: without their icon, after a number). */
export function Waits({ turn, bare }: { turn: Turn; bare?: boolean }) {
  useTranslation("turns");
  if (turn.step === "draft") return <StateOf look={mrLook("opened", true)} />;
  const { says, tone, icon: Icon } = waitOf(turn);
  if (tone !== "neutral")
    return (
      <StateBadge tone={tone} icon={Icon}>
        {says}
      </StateBadge>
    );
  return <Said icon={bare ? undefined : Icon}>{says}</Said>;
}

/** Grey words in a row's last column. */
export const Said = ({ icon: Icon, children }: { icon?: LucideIcon; children: ReactNode }) => (
  <span className="turn-says">
    {Icon && <Icon size={13} aria-hidden />}
    <span>{children}</span>
  </span>
);

/** A merge request, by what it takes to say where its button leads. */
export type TurnMr = { iid: number; title: string; source_branch?: string; reviewers?: S["Reviewer"][] };

type Act = { says: string; icon: LucideIcon; to: string; bad?: boolean };

/** Where the viewer does what comes next, and what its button says. */
export function actOf(ctx: Ctx, m: TurnMr, t: Turn): Act {
  const page = `${ctx.web}/-/merge_requests/${m.iid}`;
  const pipeline = t.pipeline && `${ctx.web}/-/pipelines/${t.pipeline.iid}`;
  switch (t.step) {
    case "conflicts":
      return { says: say("act.conflicts"), icon: GitMergeConflict, to: page, bad: true };
    case "failed":
      return { says: say("act.failed"), icon: XCircle, to: t.pipeline?.job ? `${ctx.web}/-/jobs/${t.pipeline.job.id}` : (pipeline ?? page), bad: true };
    case "changes": {
      const note = m.reviewers?.find((r) => r.changes_pending && r.review_note_id != null)?.review_note_id;
      return { says: say("act.changes"), icon: FileWarning, to: note ? `${page}#note_${note}` : page };
    }
    case "threads":
      return { says: say("act.threads", { count: t.count }), icon: MessageSquare, to: page };
    case "reviewer":
    case "approvals":
      return { says: say("act.ask"), icon: UserPlus, to: page };
    case "no_pipeline":
      return pipeline || !m.source_branch ? { says: say(pipeline ? "act.pipeline" : "act.run"), icon: Play, to: pipeline ?? page } : { says: say("act.run"), icon: Play, to: `${ctx.web}/-/pipelines/new${qs({ ref: m.source_branch })}` };
    case "findings":
      return { says: say("act.findings"), icon: ShieldAlert, to: page };
    case "ready":
      return { says: say("act.merge"), icon: GitMerge, to: page };
    default:
      return { says: say("act.review"), icon: Eye, to: `${page}/diffs` };
  }
}

const Words = ({ act }: { act: Act }) => (
  <>
    <act.icon size={13} className={act.bad ? "ic-danger" : undefined} aria-hidden /> {act.says}
  </>
);

/** What a list does around a merge asked from it: its row keeps its place (`useHeld`). */
export type Around = (go: () => Promise<boolean>) => Promise<unknown>;

/** The button of what the viewer does next, or what it waits for: merged from there (`around`), and a reviewer asked
 *  from there where the list says who they are. */
export function NextStep({ ctx, m, turn, bare, around }: { ctx: Ctx; m: TurnMr; turn: Turn; bare?: boolean; around?: Around }) {
  const { t } = useTranslation(["turns", "mergeRequests"]);
  const act = actOf(ctx, m, turn);
  const pf = usePrefetch({ kind: "mr", pid: ctx.p.id, iid: m.iid }, act.to);
  // whom to ask is chosen in a list that stays open: so does its button, whatever each one asked changes
  const [asking, setAsking] = useState(false);
  const change = useMrAct(ctx, m.iid);
  const reviewers = m.reviewers;
  if (reviewers && (asking || (turn.yours && (turn.step === "reviewer" || turn.step === "approvals"))))
    return (
      <PeoplePicker
        projectId={ctx.p.id}
        label={t("act.ask")}
        selected={reviewers}
        onOpen={setAsking}
        onChange={(reviewer_ids) => void change(() => api.put(`/projects/${ctx.p.id}/merge_requests/${m.iid}`, { reviewer_ids }))}
        trigger={
          <button type="button" className="btn small">
            <UserPlus size={13} aria-hidden /> {t("act.ask")}
          </button>
        }
      />
    );
  if (!turn.yours) return <Waits turn={turn} bare={bare} />;
  if (turn.step === "ready") return <MergeHere ctx={ctx} m={m} act={act} around={around} />;
  return (
    <Link className="btn small" to={act.to} {...pf}>
      <Words act={act} />
    </Link>
  );
}

/** How it merges, and what becomes of its branch. */
export const howItMerges = (method: S["MergeMethod"], deleted: boolean) => say(`how.${method}.${deleted ? "deleted" : "kept"}`);

/** Merges one from where it is listed, by the rules of its own page: read again first, then asked about. */
function MergeHere({ ctx, m, act, around = (go) => go() }: { ctx: Ctx; m: TurnMr; act: Act; around?: Around }) {
  const { t } = useTranslation(["turns", "mergeRequests"]);
  const qc = useQueryClient();
  const confirm = useConfirm();
  const toast = useToast();
  const change = useMrAct(ctx, m.iid);
  const [busy, setBusy] = useState(false);
  const ask = async () => {
    const [mr, status, clashes] = await Promise.all([
      qc.fetchQuery({ ...mrQuery(ctx, m.iid), staleTime: 0 }),
      qc.fetchQuery({ ...mrStatusQuery(ctx, m.iid), staleTime: 0 }),
      qc.fetchQuery({ ...clashesQuery(ctx, m.iid), staleTime: 0 }),
    ]);
    const target = mr.target_branch;
    const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
    const train = status.merge_trains_enabled;
    if (mr.state !== "opened" || status.turn?.step !== "ready" || !status.user_can_merge) {
      toast.error(t("merge.not_now"));
      void qc.invalidateQueries({ queryKey: ["mrs", ctx.p.id] });
      void qc.invalidateQueries({ queryKey: ["issues", ctx.p.id] });
      return;
    }
    const method = mr.squash ? "squash" : "merge";
    const go = await confirm({
      title: t(train ? "merge.train_title" : "merge.title", { title: plainTitle(mr.title), target }),
      body: (
        <>
          <p>{train ? t("merge.train_how", { target }) : howItMerges(method, mr.remove_source_branch)}</p>
          {mr.closes_issues.length > 0 && (
            <p>
              <Trans t={t} i18nKey="merge.closes" components={{ issues: <>{listed(mr.closes_issues.map((i) => `#${i.iid}`))}</> }} />
            </p>
          )}
          {clashes.length > 0 && (
            <p>
              <ClashWords ctx={ctx} iid={m.iid} clashes={clashes} />
            </p>
          )}
        </>
      ),
      action: train ? t("mergeRequests:train.add") : t("act.merge"),
    });
    if (!go) return;
    // the head of the version read here, not the branch's own: the server refuses if they differ
    const merge = { method, sha: mr.versions[0]?.head_sha ?? status.head_sha, remove_source_branch: mr.remove_source_branch };
    if (train) await change(() => api.post(`${path}/merge_train`, { squash: mr.squash, rebase: false, remove_source_branch: mr.remove_source_branch }), t("mergeRequests:train.added"));
    else await around(() => change(() => api.post(`${path}/merge`, merge), t("mergeRequests:ready.merged", { target })));
  };
  return (
    <button
      type="button"
      className="btn small"
      disabled={busy}
      aria-busy={busy}
      onClick={() => {
        setBusy(true);
        void ask()
          .catch(toast.error)
          .finally(() => setBusy(false));
      }}
    >
      <Words act={act} />
    </button>
  );
}

/** Why it is the viewer's, among a row's facts: who asks, which job failed, who approved. */
export function whyYours(t: Turn, author?: Named | null): ReactNode {
  if (!t.yours) return null;
  const bad = (says: string) => <span className="error-text">{says}</span>;
  switch (t.step) {
    case "review":
      return author ? say("why.asks", { name: callName(author) }) : say("why.asked");
    case "failed":
      return t.pipeline?.job ? bad(t.pipeline.failed > 1 ? say("why.jobs_failed", { count: t.pipeline.failed }) : say("why.job_failed", { name: t.pipeline.job.name })) : null;
    case "conflicts":
      return t.count ? bad(say("why.files", { count: t.count })) : null;
    case "changes":
      return t.people.length ? askedChanges(t.people) : null;
    case "ready":
      return t.people.length ? theyApproved(t.people) : null;
    default:
      return null;
  }
}

/** How many comments, among a row's facts. */
export function RowComments({ count }: { count: number }) {
  const { t } = useTranslation("turns");
  const says = t("row.comments", { count });
  return (
    <span className="turn-comments" role="img" title={says} aria-label={says}>
      <MessageSquare size={13} aria-hidden /> {count}
    </span>
  );
}

// ------------------------------------------------------------------ the groups

export type TurnGroup = "yours" | "others" | "nobody" | "drafts";
export type Grouped<R> = Partial<Record<TurnGroup, { total: number; rows: R[] }>>;
const ORDER: readonly TurnGroup[] = ["yours", "others", "nobody", "drafts"];
const isGroup = (g: string | null): g is TurnGroup => ORDER.includes(g as TurnGroup);
/** The one group a list shows (`?show=`), if any: page by page, this many rows on each. */
export const groupIn = (params: URLSearchParams, open: boolean) => {
  const show = params.get("show");
  return open && isGroup(show) ? show : undefined;
};
export const GROUP_PAGE = 50;
/** To another view of the list on screen ("" takes one away), at its first page: what it is filtered by stays. */
export const listWith = (view: Record<string, string>) => qs({ ...Object.fromEntries(new URLSearchParams(window.location.search)), page: "", ...view }) || "?";

/** The rows that show: those of one group, when it is alone (`only`). */
export const rowsOf = <R,>(shown: Grouped<R>, only?: TurnGroup): R[] => ORDER.flatMap((g) => (!only || g === only ? (shown[g]?.rows ?? []) : []));

/** The rows where they were, with what is said of them now; the new ones where the server puts them; and those `acted` on,
 *  as they are, then as they became (merged from the list, the server has it no more). Its counts are those of the rows as they show. */
export function hold<R extends { id: number }>(was: Grouped<R>, now: Grouped<R>, acted: ReadonlyMap<number, R>): Grouped<R> {
  const at = new Map<number, TurnGroup>();
  const row = new Map<number, R>();
  for (const g of ORDER)
    for (const r of now[g]?.rows ?? []) {
      at.set(r.id, g);
      row.set(r.id, r);
    }
  const out: Grouped<R> = {};
  const placed = new Set<number>();
  for (const g of ORDER) {
    if (!now[g]) continue;
    const rows = (was[g]?.rows ?? []).flatMap((r) => acted.get(r.id) ?? row.get(r.id) ?? []);
    for (const r of rows) placed.add(r.id);
    out[g] = { total: now[g].total, rows };
  }
  for (const g of ORDER) {
    // after the one before it in the server's order that shows here, else first
    let after = -1;
    for (const r of now[g]?.rows ?? []) {
      const rows = out[g]!.rows;
      const here = rows.findIndex((x) => x.id === r.id);
      if (here >= 0) after = here;
      else if (!placed.has(r.id)) rows.splice(++after, 0, r);
    }
    for (const r of out[g]?.rows ?? []) {
      const from = at.get(r.id);
      if (from === g) continue;
      out[g]!.total++;
      if (from) out[from]!.total--;
    }
  }
  return out;
}

/** What a list by turn shows: the server's groups as they first came, then, while the list stays on screen, each row at its
 *  place with what is said of it since. Asked something else (a filter, a page), it is sorted anew. */
export function useHeld<R extends { id: number }>(q: { data: Grouped<R> | undefined; isFetching: boolean; isPlaceholderData: boolean }, asked: string) {
  const [acted, setActed] = useState<ReadonlyMap<number, R>>(new Map());
  const [held, setHeld] = useState<{ asked: string; data: Grouped<R>; acted: ReadonlyMap<number, R>; settled: boolean; shown: Grouped<R> }>();
  const { data, isFetching, isPlaceholderData } = q;
  // the last answer stays as it is until the one to what is asked now
  if (!isPlaceholderData) {
    if (!data) {
      if (held) setHeld(undefined);
    } else if (held?.data !== data || held.acted !== acted || held.asked !== asked) {
      // what the browser had kept shows until the server answers: sorted as of now, once
      const same = held?.asked === asked && held.settled;
      setHeld({ asked, data, acted, settled: same || !isFetching, shown: same ? hold(held.shown, data, acted) : data });
    } else if (!held.settled && !isFetching) setHeld({ ...held, settled: true });
  }
  const keep = (id: number, r?: R) =>
    setActed((all) => {
      const next = new Map(all);
      if (r) next.set(id, r);
      else next.delete(id);
      return next;
    });
  return {
    shown: held?.shown,
    /** Does something to a row that takes it off the list: it stays as it is meanwhile, whatever is read, then as it `became`. */
    around:
      (r: R, became: () => R): Around =>
      async (go) => {
        keep(r.id, r);
        keep(r.id, (await go()) ? became() : undefined);
      },
  };
}

const EVERY_MS = 4000;

/** Reads a list again as its merge requests and their pipelines move on, a few seconds apart at least: in place (`useHeld`). */
export function useTurnsLive(pid: number, key: "mrs" | "issues") {
  const qc = useQueryClient();
  const timer = useRef<number | undefined>(undefined);
  const last = useRef(0);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  useProjectEvents(pid, (ev) => {
    if (!["merge_request", "pipeline", "push"].includes(ev.type) || timer.current) return;
    timer.current = window.setTimeout(
      () => {
        timer.current = undefined;
        last.current = Date.now();
        void qc.invalidateQueries({ queryKey: [key, pid] });
      },
      Math.max(500, last.current + EVERY_MS - Date.now()),
    );
  });
}

/** The groups of a list, each under its name; `only`: one of them, page by page. Signed out, nothing waits for the reader:
 *  what is open is in progress. */
export function TurnGroups<R extends { id: number }>({ shown, only, visitor, all, row }: { shown: Grouped<R>; only?: TurnGroup; visitor: boolean; all: string; row: (r: R, group: TurnGroup) => ReactNode }) {
  const { t, i18n } = useTranslation("turns");
  const some = ORDER.filter((g) => (!only || g === only) && !!shown[g]?.rows.length);
  return (
    <div className="turn-groups">
      {only && (
        <Link className="branch-back" to={listWith({ show: "" })}>
          <ChevronLeft size={14} aria-hidden /> {all}
        </Link>
      )}
      {some.map((g) => {
        const { total, rows } = shown[g]!;
        return (
          <section key={g} aria-labelledby={`turn-${g}`}>
            <div className="branch-head">
              <div className="branch-title">
                <h2 id={`turn-${g}`}>
                  {t(g === "others" && visitor ? "group.open" : `group.${g}`)} <span className="section-count">{total.toLocaleString(i18n.language)}</span>
                </h2>
                {g === "yours" && <span className="muted small">{t("group.yours_says")}</span>}
              </div>
            </div>
            <div className="list rows turn-rows">
              {rows.map((r) => row(r, g))}
              {!only && total > rows.length && <WholeGroup group={g} total={total} />}
            </div>
          </section>
        );
      })}
    </div>
  );
}

/** To the whole of a group. */
function WholeGroup({ group, total }: { group: TurnGroup; total: number }) {
  const { t } = useTranslation("turns");
  return (
    <Link className="item branch-all" to={listWith({ show: group })}>
      {t("group.see_all", { count: total })} <ChevronRight size={14} aria-hidden />
    </Link>
  );
}
