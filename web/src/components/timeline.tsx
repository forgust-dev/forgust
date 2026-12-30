import type { ReactNode } from "react";
import i18next from "i18next";
import { useTranslation } from "react-i18next";
import { CalendarClock, Check, CircleCheck, Clock3, Dot, Eye, FileWarning, GitBranch, GitBranchPlus, GitCommitHorizontal, GitMerge, Hand, Layers, Link2, Lock, Milestone, RotateCcw, Tag, Undo2, UserMinus, UserPlus, X } from "lucide-react";
import { useSession } from "../session";
import { useLastVisit, useLooked } from "../shell/visits";
import { clock, inLocale, moment } from "../words";
import { Segmented } from "./controls";

/** "Today", "Yesterday", or the date. */
export function dayLabel(at: string) {
  const d = new Date(at);
  const today = new Date();
  const days = Math.round((new Date(today.toDateString()).getTime() - new Date(d.toDateString()).getTime()) / 86_400_000);
  if (days === 0) return i18next.t("date.today");
  if (days === 1) return i18next.t("date.yesterday");
  return inLocale(d, { weekday: "short", day: "numeric", month: "short", year: d.getFullYear() === today.getFullYear() ? undefined : "numeric" });
}

/** The version of the merge request that a push made, when the note is a push's: "pushed 2 commits
 *  (version 3)", or, by nobody known, "2 commits were pushed (version 3)" (`push_words`, services/mr.rs);
 *  an older one says "added version 3 (2 commits)". */
export function pushOf(body: string): number | undefined {
  const m = /^(?:(?:force-)?pushed \d+ commits?|\d+ commits? (?:was|were) (?:force-)?pushed|updated the branch|the branch was updated) \(version (\d+)\)$|^added version (\d+) \(\d+ commits?\)$/.exec(body);
  return m ? Number(m[1] ?? m[2]) : undefined;
}

/** The icon of a system note (what Forgust writes of a merge request or an issue), and its tone:
 *  a closed issue is done, grey and ticked as its state, a closed merge request is dropped. */
export function systemEvent(body: string, of: "issue" | "merge request" = "merge request"): { icon: ReactNode; tone: string } { // not words: a kind
  if (body.startsWith("merged")) return { icon: <GitMerge size={12} />, tone: "merged" };
  if (body === "approved") return { icon: <Check size={12} />, tone: "ok-solid" };
  if (pushOf(body) != null || body.startsWith("applied a suggestion")) return { icon: <GitCommitHorizontal size={12} />, tone: "" };
  if (body.startsWith("changed the target branch to ")) return { icon: <GitBranch size={12} />, tone: "" };
  if (body === "closed") return of === "issue" ? { icon: <CircleCheck size={12} />, tone: "" } : { icon: <X size={12} />, tone: "bad" };
  if (body.startsWith("assigned") || body.startsWith("requested review from")) return { icon: <UserPlus size={12} />, tone: "" };
  if (body.startsWith("unassigned") || body.startsWith("removed review request for")) return { icon: <UserMinus size={12} />, tone: "" };
  if (body.startsWith("changed due date") || body === "removed due date") return { icon: <CalendarClock size={12} />, tone: "" };
  if (body.startsWith("mentioned in")) return { icon: <Link2 size={12} />, tone: "" };
  if (body === "reopened" || body === "revoked approval") return { icon: <RotateCcw size={12} />, tone: "" };
  if (body.startsWith("added ~") || body.startsWith("removed ~")) return { icon: <Tag size={12} />, tone: "" };
  if (body.startsWith("changed milestone") || body.startsWith("removed milestone")) return { icon: <Milestone size={12} />, tone: "" };
  if (body === "requested changes") return { icon: <FileWarning size={12} />, tone: "bad" };
  // it waits to merge by itself (its steps' clock), in a stack, or on hold
  if (body.includes("auto-merge") || body.includes("the merge train")) return { icon: <Clock3 size={12} />, tone: "" };
  if (/^stacked on |stacked on top$|^removed from its stack|^retargeted to |^could not be rebased /.test(body)) return { icon: <Layers size={12} />, tone: "" };
  if (/^(put|took) this merge request o(n|ff) hold/.test(body)) return { icon: <Hand size={12} />, tone: "" };
  if (/^(asked for a|canceled the|opened !\d+, the) backport to /.test(body)) return { icon: <GitBranchPlus size={12} />, tone: "" };
  if (/^opened !\d+, which reverts this$/.test(body)) return { icon: <Undo2 size={12} />, tone: "" };
  if (body === "made the issue confidential") return { icon: <Lock size={12} />, tone: "" };
  if (body === "made the issue visible to everyone") return { icon: <Eye size={12} />, tone: "" };
  return { icon: <Dot size={12} />, tone: "" };
}

type Note = { system: boolean; body: string; created_at: string; author_username?: string | null };

/** What a system note adds to a list and takes from it, in the server's words: "assigned to @a and
 *  unassigned @b" (services/people.rs), "added ~"a" and removed ~"b"" (services/issues.rs). */
type SetKind = { on: string; off: string; items: (s: string) => string[]; join: (xs: string[]) => string; back: (xs: string) => string };
const people = (s: string) => s.match(/@[\w.-]*\w/g) ?? [];
const listed = (xs: string[]) => (xs.length < 2 ? xs.join("") : `${xs.slice(0, -1).join(", ")} and ${xs[xs.length - 1]}`); // not words: the server's (noteWords says them)
const SET_KINDS: Record<string, SetKind> = {
  assignees: { on: "assigned to", off: "unassigned", items: people, join: listed, back: (xs) => `assigned and unassigned ${xs}` }, // not words: the server's (noteWords says them)
  reviewers: { on: "requested review from", off: "removed review request for", items: people, join: listed, back: (xs) => `requested review from ${xs} and took it back` }, // not words: the server's (noteWords says them)
  labels: { on: "added", off: "removed", items: (s) => s.match(/~"[^"]+"/g) ?? [], join: (xs) => xs.join(" "), back: (xs) => `added and removed ${xs}` }, // not words: the server's (noteWords says them)
};

function setChange(body: string): { kind: string; on: string[]; off: string[] } | null {
  for (const [kind, k] of Object.entries(SET_KINDS)) {
    let on = "";
    let off = "";
    if (body.startsWith(`${k.on} `)) {
      const parts = body.slice(k.on.length + 1).split(` and ${k.off} `);
      on = parts[0] ?? "";
      off = parts[1] ?? "";
    } else if (body.startsWith(`${k.off} `)) off = body.slice(k.off.length + 1);
    else continue;
    const change = { kind, on: k.items(on), off: k.items(off) };
    if (change.on.length + change.off.length > 0) return change;
  }
  return null;
}

/** A note of what holds one value, the last one set counting: the milestone, the due date. */
const lastWins = (body: string) => /^(?:changed|removed) (milestone|due date)\b/.exec(body)?.[1] ?? null;

/** Several changes of one list in a row, in the end: who was added and stayed, who was taken off
 *  and stayed off (added then taken off is no change); back where it was, what was touched. */
function netBody(kind: string, changes: { on: string[]; off: string[] }[]) {
  const k = SET_KINDS[kind];
  const first = new Map<string, boolean>();
  const last = new Map<string, boolean>();
  for (const c of changes)
    for (const [xs, isOn] of [
      [c.on, true],
      [c.off, false],
    ] as const)
      for (const x of xs) {
        if (!first.has(x)) first.set(x, isOn);
        last.set(x, isOn);
      }
  const on = [...last].filter(([x, v]) => v && first.get(x)).map(([x]) => x);
  const off = [...last].filter(([x, v]) => !v && !first.get(x)).map(([x]) => x);
  if (on.length && off.length) return `${k.on} ${k.join(on)} and ${k.off} ${k.join(off)}`; // not words: the server's (noteWords says them)
  if (on.length) return `${k.on} ${k.join(on)}`;
  if (off.length) return `${k.off} ${k.join(off)}`;
  return k.back(k.join([...last.keys()]));
}

/**
 * One person's changes within a minute, in a row: one line for each list they changed (assignees,
 * reviewers, labels) with what changed in the end, at the place of the first; the last milestone and
 * due date they set; a suggestion applied, not the push of its commit too; the rest as it is. A picker
 * that saves on each click writes a note each.
 */
export function mergeRuns<T extends Note>(notes: T[]): T[] {
  const out: T[] = [];
  for (let i = 0; i < notes.length; ) {
    const head = notes[i];
    let j = i + 1;
    if (head.system) {
      const t0 = Date.parse(head.created_at);
      while (j < notes.length && notes[j].system && notes[j].author_username === head.author_username && Date.parse(notes[j].created_at) - t0 <= 60_000) j++;
    }
    out.push(...mergeRun(notes.slice(i, j)));
    i = j;
  }
  return out;
}

function mergeRun<T extends Note>(run: T[]): T[] {
  if (run.length < 2) return run;
  const sets = new Map<string, { at: number; changes: { on: string[]; off: string[] }[] }>();
  const lasts = new Map<string, number>();
  const changes = run.map((n) => setChange(n.body));
  let suggested = run.filter((n) => n.body.startsWith("applied a suggestion")).length;
  run.forEach((n, i) => {
    const c = changes[i];
    if (c) {
      const s = sets.get(c.kind) ?? { at: i, changes: [] };
      s.changes.push(c);
      sets.set(c.kind, s);
    } else {
      const k = lastWins(n.body);
      if (k) lasts.set(k, i);
    }
  });
  return run.flatMap((n, i) => {
    const c = changes[i];
    if (c) {
      const s = sets.get(c.kind)!;
      if (s.at !== i) return [];
      return s.changes.length === 1 ? [n] : [{ ...n, body: netBody(c.kind, s.changes) }];
    }
    if (suggested > 0 && n.body.startsWith("pushed 1 commit ")) {
      suggested--;
      return [];
    }
    const k = lastWins(n.body);
    return k && lasts.get(k) !== i ? [] : [n];
  });
}

/** `isNew`: the reader has not seen it (`useNews`). */
export type LogEntry = { at: string; key: string; icon: ReactNode; tone?: string; boxed?: boolean; isNew?: boolean; body: ReactNode };

type Dated = { created_at: string; author_username?: string | null };

/** What is new on an issue's or a merge request's page since the reader last looked at it in this browser, but for what
 *  they did themselves. `of` is which one ("!12"), `all` everything on it, to remember how far it was read. */
export function useNews(pid: number, of: string, all: Dated[]): (x: Dated) => boolean {
  const { user } = useSession();
  const list = `activity.seen.${pid}`;
  const was = useLastVisit(list, of);
  const last = all.reduce<string | undefined>((a, x) => (a && Date.parse(a) >= Date.parse(x.created_at) ? a : x.created_at), undefined);
  useLooked(list, of, last);
  return (x) => !!was && Date.parse(x.created_at) > Date.parse(was.head) && !(user && x.author_username === user.username);
}

/** What an activity shows: everything, its comments alone, or its history alone (what changed, its pipelines). */
export type ActivityShows = "all" | "comments" | "history";

/** An issue's or a merge request's activity head: its title, then what it shows. */
export function ActivityHead({ shows, onShow }: { shows: ActivityShows; onShow: (v: ActivityShows) => void }) {
  const { t } = useTranslation();
  return (
    <div className="activity-head">
      <h2>{t("activity.title")}</h2>
      <span className="rule" />
      <Segmented
        label={t("activity.show")}
        value={shows}
        onChange={onShow}
        options={[
          { value: "all", label: t("activity.all") },
          { value: "comments", label: t("activity.comments") },
          { value: "history", label: t("activity.history") },
        ]}
      />
    </div>
  );
}

/** The first comments of the threads, and the replies under each (`parent_id`), in their order. */
export function threadsOf<T extends { id: number; parent_id?: number | null }>(notes: T[]) {
  const roots = notes.filter((n) => !n.parent_id);
  const replies = new Map<number, T[]>();
  for (const n of notes) if (n.parent_id) replies.set(n.parent_id, [...(replies.get(n.parent_id) ?? []), n]);
  return { roots, replies };
}

/** Entries by day, each with its time and icon: the activity of a merge request,
 *  an issue or a person, oldest or newest first as given. */
export function Timeline({ entries, empty }: { entries: LogEntry[]; empty?: ReactNode }) {
  const { t } = useTranslation();
  let lastDay = "";
  const news = entries.filter((e) => e.isNew).length;
  const from = entries.findIndex((e) => e.isNew);
  return (
    <div className="timeline">
      {entries.length === 0 && <p className="muted small">{empty ?? t("activity.empty")}</p>}
      {entries.map((e, i) => {
        const day = dayLabel(e.at);
        const sep = day !== lastDay;
        lastDay = day;
        return (
          <div key={e.key}>
            {i === from && <div className="tl-new">{t("activity.new_since", { count: news })}</div>}
            {sep && <div className="tl-day">{day}</div>}
            <div className={`tl-row ${e.boxed ? "boxed" : ""}`}>
              <time dateTime={e.at} title={moment(e.at)}>
                {clock(e.at)}
              </time>
              <span className={`tl-icon ${e.tone ?? ""}`}>{e.icon}</span>
              <div className="tl-body">{e.body}</div>
            </div>
          </div>
        );
      })}
    </div>
  );
}
