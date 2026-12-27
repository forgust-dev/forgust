/* The rows of a branch's commits, the same in List and in Tree: what came to it, a merge request on one
 * row, and in Tree what is coming and what is pushed to the branches still open. Nothing is asked for nor
 * drawn here: what was read of the branch goes in, its rows come out. Days and hours are this browser's. */
import type { S } from "../../../api/client";
import { readinessChecks, readinessScore } from "../../../components/readiness";
import { isActive } from "../ci/Status";

export type Commit = S["GraphCommit"];
export type Coming = S["ComingMergeRequest"];

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;

/** The day a moment is in: its midnight. */
export const dayOf = (at: number) => new Date(at).setHours(0, 0, 0, 0);
export const dayBefore = (day: number) => dayOf(day - 1);

// ------------------------------------------------------------------ what was read

/** A branch's commits, its pages end to end, and what is said of it whole. */
export type Line = Pick<S["Graph"], "head" | "branch" | "ahead" | "named" | "against"> & {
  commits: Commit[];
  merged: Map<number, S["GraphMergeRequest"]>;
  released: Map<string, S["GraphRelease"][]>;
  environments: S["GraphEnvironment"][];
  /** There is nothing before the oldest of them. */
  whole: boolean;
  /** Compared with another one, what is under the oldest of them: that one, or, when it went on, where
   *  the two split. */
  foot?: "base" | "split";
};

export function lineOf(pages: S["Graph"][]): Line {
  const released: Line["released"] = new Map();
  for (const r of pages.flatMap((p) => p.releases)) released.set(r.commit, [...(released.get(r.commit) ?? []), r]);
  const [{ head, branch, ahead, named, against }] = pages;
  const all = !pages.at(-1)?.next;
  return {
    head,
    branch,
    ahead,
    named,
    against,
    commits: pages.flatMap((p) => p.commits),
    merged: new Map(pages.flatMap((p) => p.merge_requests).map((m) => [m.iid, m])),
    released,
    environments: [...new Map(pages.flatMap((p) => p.environments).map((e) => [e.id, e])).values()],
    whole: all && !against?.base,
    foot: all && against?.base ? (against.behind ? "split" : "base") : undefined,
  };
}

/** What came to the branch at once: a merge request, with its commits when a rebase put them there, or a
 *  commit pushed to it. */
export type Landed = { commits: Commit[]; mr?: S["GraphMergeRequest"]; releases: S["GraphRelease"][]; at: number };

/** What a commit says it does: one without a message, its sha. */
export const subjectOf = (c: { id: string; subject: string }) => c.subject || c.id.slice(0, 8);

export const breaks = (l: Landed) => !!l.mr?.breaking || l.commits.some((c) => c.breaking);

/** `cuts`: the commits a line passes just above, which begin a row. */
export function landings(line: Line, cuts: (string | undefined)[], now: number): Landed[] {
  const out: Landed[] = [];
  for (const c of line.commits) {
    const mr = c.merge_request == null ? undefined : line.merged.get(c.merge_request);
    const releases = line.released.get(c.id) ?? [];
    const last = out.at(-1);
    if (mr && last?.mr === mr && !cuts.includes(c.id)) {
      last.commits.push(c);
      last.releases.push(...releases);
    } else out.push({ commits: [c], mr, releases: [...releases], at: Date.parse(mr?.merged_at ?? "") || c.committer.time * 1000 });
  }
  // the branch's order is the true one: a commit made days ago and pushed today came with today's, so
  // none is told older than the one it is on
  let at = 0;
  for (const l of [...out].reverse()) l.at = at = Math.max(at, Math.min(l.at, now));
  return out;
}

// ------------------------------------------------------------------ what is coming

/** A branch that is not in yet: an open merge request's, or one without. */
export type Lane = {
  /** `!12`, or the branch's name. */
  id: string;
  name: string;
  mr?: Coming;
  commits: Commit[];
  /** The commit of the branch it left, and when that one was made. */
  base?: string | null;
  baseAt: number;
  /** The one it is stacked on. */
  on?: string;
  /** In since a moment ago: its rows fold away. */
  gone?: boolean;
};

export const laneOfMr = (m: Coming, shown: Coming[]): Lane => ({
  id: `!${m.iid}`,
  name: m.source_branch,
  mr: m,
  commits: m.commits,
  base: m.base,
  baseAt: Date.parse(m.base_at ?? ""),
  on: shown.some((o) => o.iid === m.on) ? `!${m.on}` : undefined,
});

export const laneOfBranch = (b: S["ComingBranch"]): Lane => ({ id: b.name, name: b.name, commits: b.commits, base: b.base, baseAt: Date.parse(b.base_at ?? "") });

/** What a search finds among the open ones, which the server did not look through: one named, by its title
 *  or its branch, whole; else its commits that say it. */
export function findIn(lane: Lane, search: string): Lane | undefined {
  const q = search.toLowerCase();
  const says = (s?: string) => !!s?.toLowerCase().includes(q);
  if (says(lane.name) || says(lane.mr?.title) || (lane.mr && `!${lane.mr.iid}`.startsWith(q))) return lane;
  const commits = lane.commits.filter((c) => says(c.subject) || (q.length >= 4 && c.id.startsWith(q)));
  return commits.length ? { ...lane, commits } : undefined;
}

/** Where each open branch is drawn, from the branch out, and its tone (1 to 6): both kept as long as it is
 *  on screen, so that one that lands leaves its place empty and nothing else moves. */
export type Place = { at: number; tone: number };
const TONES = 6;

export function placesOf(lanes: Lane[], had: ReadonlyMap<string, Place>): ReadonlyMap<string, Place> {
  const kept = lanes.map((l) => had.get(l.id)?.at);
  const stay = kept.every((at, i) => at !== undefined && (i === 0 || at > kept[i - 1]!));
  const taken = new Set(lanes.flatMap((l) => had.get(l.id)?.tone ?? []));
  const out = new Map<string, Place>();
  for (const [i, l] of lanes.entries()) {
    let tone = had.get(l.id)?.tone;
    if (tone === undefined) {
      const own = l.mr ? l.mr.iid : [...l.name].reduce((h, c) => (h * 31 + c.charCodeAt(0)) >>> 0, 0);
      // its own, else the next one nobody on screen has
      const free = Array.from({ length: TONES }, (_, k) => ((own + k) % TONES) + 1).find((n) => !taken.has(n));
      tone = free ?? (own % TONES) + 1;
      taken.add(tone);
    }
    out.set(l.id, { at: stay ? kept[i]! : i, tone });
  }
  return out;
}

/** How an open merge request stands: its checks, as its own page counts them. */
export const scoreOf = (m: Coming) => (m.status ? readinessScore(readinessChecks(m.status, undefined, m.approvals)) : undefined);

/** The next one that can get in comes first: the train's order, then how few checks are left, then who has
 *  waited longest since a push. Drafts and those in conflict with the branch come last, and one stacked on
 *  another after it. */
export function inOrder(open: Coming[]): Coming[] {
  const rank = (m: Coming) => {
    const score = scoreOf(m);
    const pushed = m.commits[0]?.committer.time ?? 0;
    return [m.status?.train_position ?? Infinity, m.draft || !m.status || m.status.conflicts.length > 0 ? 1 : 0, score ? score.total - score.passed : 0, m.status?.can_merge ? 0 : 1, pushed, m.iid];
  };
  const ranked = open.map((m) => ({ m, rank: rank(m) }));
  ranked.sort((a, b) => {
    const i = a.rank.findIndex((v, k) => v !== b.rank[k]);
    return i < 0 ? 0 : a.rank[i] < b.rank[i] ? -1 : 1;
  });
  const left = ranked.map((r) => r.m);
  const out: Coming[] = [];
  while (left.length) {
    const free = left.findIndex((m) => !left.some((o) => o.iid === m.on));
    out.push(...left.splice(Math.max(free, 0), 1));
  }
  return out;
}

/** Where one is in its stack, from the branch up: 2 of 3. */
export function stackOf(m: Coming, open: Coming[]): Pick<S["StackBadge"], "position" | "size"> | undefined {
  const under = (x: Coming): number => 1 + Math.max(0, ...open.filter((o) => o.iid === x.on).map(under));
  const over = (x: Coming): number => 1 + Math.max(0, ...open.filter((o) => o.on === x.iid).map(over));
  const [position, size] = [under(m), under(m) + over(m) - 1];
  return size > 1 ? { position, size } : undefined;
}

/** Open merge requests that cannot all land as they are, in the order they are shown, and the files they
 *  disagree on. `at`: how many others it is drawn beside. */
export type Clash = { iids: number[]; files: string[]; at: number };

/** `shown`: from the top. Those tied by one another make one clash. */
export function clashesOf(pairs: S["GraphConflict"][], shown: number[]): Clash[] {
  const out: Clash[] = [];
  for (const p of pairs) {
    if (!p.iids.every((n) => shown.includes(n))) continue;
    const met = out.filter((c) => c.iids.some((n) => p.iids.includes(n)));
    const all = { iids: [...new Set([...met.flatMap((c) => c.iids), ...p.iids])], files: [...new Set([...met.flatMap((c) => c.files), ...p.files])], at: 0 };
    out.splice(0, out.length, ...out.filter((c) => !met.includes(c)), all);
  }
  for (const c of out) c.iids.sort((a, b) => shown.indexOf(a) - shown.indexOf(b));
  const ends = (c: Clash) => [shown.indexOf(c.iids[0]), shown.indexOf(c.iids.at(-1)!)];
  out.sort((a, b) => ends(a)[0] - ends(b)[0]);
  for (const [i, c] of out.entries()) c.at = out.slice(0, i).filter((o) => ends(o)[1] > ends(c)[0]).length;
  return out;
}

/** What was pushed to a branch in one go, as far as its commits tell: one person's, each less than an hour
 *  after the one before. */
export type Push = {
  lane: Lane;
  commits: Commit[];
  at: number;
  /** The merge request was opened on it. */
  opened: boolean;
};

const authorOf = (c: Commit) => c.author.username ?? c.author.email;

function pushesOf(lane: Lane, now: number): Push[] {
  const out: Push[] = [];
  for (const c of lane.commits) {
    const last = out.at(-1);
    const next = last?.commits.at(-1);
    if (last && next && authorOf(next) === authorOf(c) && (next.committer.time - c.committer.time) * 1000 < HOUR) last.commits.push(c);
    else out.push({ lane, commits: [c], at: Math.min(c.committer.time * 1000, now), opened: false });
  }
  if (lane.mr) {
    // the last one there when it was opened, a minute more for clocks that disagree; all were made again
    // since (a rebase): the first
    const opened = Date.parse(lane.mr.created_at) + MINUTE;
    const on = out.find((p) => p.at <= opened) ?? out.at(-1);
    if (on) on.opened = true;
  }
  return out;
}

/** The push of the branch under it that a stacked one goes on from. */
export const leaves = (lane: Lane, under: Push[]) => {
  const parent = lane.commits.at(-1)?.parents[0];
  return under.find((p) => p.commits.some((c) => c.id === parent)) ?? under.at(0);
};

// ------------------------------------------------------------------ how the branch stood

/** How the branch stood, by its commits' pipelines: broken from one that fails until one that passes. */
export type Health = {
  /** The commits it was broken at. */
  red: Set<string>;
  /** Those that broke it, and for how long: none while nothing passed since. */
  broke: Map<string, number | undefined>;
  /** Those whose pipeline is still running. */
  runs: Set<string>;
};

/** By the pipelines a push to it started (`on_ref`): a tag's that failed, or another branch's, did not break
 *  it. `looked`: some of its commits alone (a search, a block), each telling its own pipeline. A canceled
 *  pipeline, or none, changes nothing; who broke it is said once a commit before is known to have passed. */
export function healthOf(landed: Landed[], statuses: ReadonlyMap<string, S["CommitStatus"]>, whole: boolean, looked: boolean): Health {
  const health: Health = { red: new Set(), broke: new Map(), runs: new Set() };
  let stood: "fine" | "broken" | undefined = whole ? "fine" : undefined;
  let by: { id: string; at: number } | undefined;
  for (const l of [...landed].reverse()) {
    for (const c of [...l.commits].reverse()) {
      const s = statuses.get(c.id)?.on_ref?.status;
      if (s && isActive(s)) health.runs.add(c.id);
      if (looked) {
        if (s === "failed") health.red.add(c.id);
        continue;
      }
      if (s === "success") {
        if (by) health.broke.set(by.id, l.at - by.at);
        stood = "fine";
        by = undefined;
      } else if (s === "failed" && stood !== "broken") {
        by = stood === "fine" ? { id: c.id, at: l.at } : undefined;
        if (by) health.broke.set(by.id, undefined);
        stood = "broken";
      }
      if (stood === "broken") health.red.add(c.id);
    }
  }
  return health;
}

// ------------------------------------------------------------------ its rows

/** What the column of times says of a row: its time, or its day. */
export type When = { at: number; day?: boolean };

/** What one row stands for: one thing, updates of dependencies that follow one another, a day's merges. */
export type As = "one" | "updates" | "day";

export type Row =
  | { kind: "more"; key: string; count: number }
  | { kind: "next"; key: string; lane: Lane; mr: Coming }
  | { kind: "clash"; key: string; clash: Clash; apart: boolean }
  | { kind: "none"; key: string }
  | { kind: "now"; key: string }
  | { kind: "day"; key: string; day: number }
  | { kind: "seen"; key: string }
  | { kind: "live"; key: string }
  | { kind: "push"; key: string; push: Push; when?: When }
  | { kind: "came"; key: string; its: Landed[]; as: As; at: number; when?: When; open: boolean }
  /** The one it is compared with; or the last commit both have, when that one went on. */
  | { kind: "base" | "split"; key: string }
  /** One of those a row stands for, once unfolded: `beside` the branch, what a merge brought, or what a
   *  merge request was `squashed` from (its number), which the branch does not have. */
  | { kind: "sub"; key: string; of: string; landed?: Landed; commit?: { id: string; subject: string; breaking?: boolean }; rest?: number; beside?: boolean; squashed?: number };

export type RowOf<K extends Row["kind"]> = Extract<Row, { kind: K }>;

export type Shown = {
  tree: boolean;
  landed: Landed[];
  whole: boolean;
  foot?: Line["foot"];
  /** The nearest to now first; branches without a merge request after them. */
  lanes: Lane[];
  clashes: Clash[];
  /** The open merge requests that are not shown. */
  more: number;
  /** A search: what is found is told whole, however old. */
  found: boolean;
  /** The first commit the last visit had already seen. */
  seen?: string;
  /** The newest commit in production; `under`: none of those shown is. */
  live?: string | "under";
  unfolded: ReadonlySet<string>;
  /** The commits beside the branch, by the one there: what a merge brought, or was squashed. */
  brought: ReadonlyMap<string, S["CommitInfo"][]>;
  now: number;
};

type Item = { at: number; landed?: Landed; push?: Push; mark?: "seen" | "live" };

/** What happened, from now down: what came to the branch in its own order, and between, by their time, the
 *  pushes to those that are open. */
function happened({ tree, landed, whole, lanes, seen, live, now }: Shown): Item[] {
  const pushes = new Map<string, Push[]>();
  for (const lane of tree ? lanes : []) {
    const its = pushesOf(lane, now);
    const under = lane.on && pushes.get(lane.on);
    // it is over where it left from, whatever the clocks said
    const base = landed.find((l) => l.commits.some((c) => c.id === lane.base))?.at ?? (lane.baseAt || 0);
    let low = Math.max(base, (under && leaves(lane, under)?.at) || 0);
    for (const p of [...its].reverse()) p.at = low = Math.max(p.at, low + 1);
    pushes.set(lane.id, its);
  }
  // what is older than the page comes with the page it is of
  const from = whole ? 0 : (landed.at(-1)?.at ?? 0);
  const pushed = [...pushes.values()].flat().filter((p) => p.at >= from);
  pushed.sort((a, b) => b.at - a.at);
  const out: Item[] = [];
  for (const l of landed) {
    while (pushed.length && pushed[0].at > l.at) out.push({ at: pushed[0].at, push: pushed.shift() });
    for (const mark of ["seen", "live"] as const) if ((mark === "seen" ? seen : live) === l.commits[0].id) out.push({ at: l.at, mark });
    out.push({ at: l.at, landed: l });
  }
  out.push(...pushed.map((push) => ({ at: push.at, push })));
  if (live === "under" && landed.length) out.push({ at: 0, mark: "live" });
  return out;
}

const isUpdate = (l: Landed) => !l.releases.length && !!l.mr?.update;

export function rowsOf(shown: Shown): Row[] {
  const { tree, lanes, clashes, more, found, unfolded, brought } = shown;
  const rows: Row[] = [];
  if (tree) {
    const next = lanes.filter((l) => l.mr).reverse();
    if (more > 0) rows.push({ kind: "more", key: "more", count: more });
    for (const [i, lane] of next.entries()) {
      rows.push({ kind: "next", key: lane.id, lane, mr: lane.mr! });
      const clash = clashes.find((c) => c.iids[0] === lane.mr!.iid);
      if (clash) rows.push({ kind: "clash", key: `clash${lane.id}`, clash, apart: clash.iids.length > 2 || next[i + 1]?.mr?.iid !== clash.iids[1] });
    }
    if (!next.some((l) => !l.gone)) rows.push({ kind: "none", key: "none" });
  }
  rows.push({ kind: "now", key: "now" });

  const today = dayOf(shown.now);
  const yesterday = dayBefore(today);
  // the further back, the less the tree says: before yesterday, a day's merges take one row
  const far = (at: number) => tree && !found && dayOf(at) < yesterday;
  const items = happened(shown);
  // of such a day, what was pushed to the open ones first, so that its merges follow one another
  for (let i = 0; i < items.length; i++) {
    const same = (x: Item | undefined) => !!x && far(x.at) && !x.mark && !x.landed?.releases.length && dayOf(x.at) === dayOf(items[i].at);
    if (!same(items[i])) continue;
    let end = i + 1;
    while (same(items[end])) end++;
    const run = items.slice(i, end);
    items.splice(i, run.length, ...run.filter((x) => x.push), ...run.filter((x) => x.landed));
    i = end - 1;
  }

  let day = tree ? today : 0;
  let told = -1;
  let groups = 0;
  for (let i = 0; i < items.length; i++) {
    const { at, landed, push, mark } = items[i];
    if (mark) {
      rows.push({ kind: mark, key: mark });
      continue;
    }
    const turned = dayOf(at) !== day;
    if (turned) {
      day = dayOf(at);
      told = -1;
      groups = 0;
      if (!tree || day === yesterday) rows.push({ kind: "day", key: `day${day}`, day });
    }
    const its = landed ? [landed] : [];
    const whole = far(at);
    if (landed && !landed.releases.length) {
      const alike = (x: Item | undefined) => !!x?.landed && dayOf(x.at) === day && !x.landed.releases.length && (whole || (isUpdate(landed) && isUpdate(x.landed)));
      while (alike(items[i + 1])) its.push(items[++i].landed!);
    }
    const as: As = its.length < 2 ? "one" : whole ? "day" : "updates";
    const minute = Math.floor(at / MINUTE);
    // a day the tree has no title for is said by its first row, and a time that repeats is left out
    const when = turned && tree && day < yesterday ? { at, day: true } : as === "day" || minute === told ? undefined : { at };
    told = minute;
    if (push) {
      rows.push({ kind: "push", key: `push${push.lane.id}/${push.commits.at(-1)!.id}`, push, when });
      continue;
    }
    // the same while more of it comes in
    const key = as === "one" ? its[0].commits[0].id : as === "day" ? `merged${day}/${groups++}` : `updates${its.at(-1)!.commits.at(-1)!.id}`;
    const subs: RowOf<"sub">[] = [];
    if (unfolded.has(key)) {
      const [one] = its;
      const own = brought.get(one.commits[0].id);
      if (as !== "one") for (const l of its) subs.push({ kind: "sub", key: `${key}/${l.commits[0].id}`, of: key, landed: l });
      else if (one.commits.length > 1) for (const c of one.commits) subs.push({ kind: "sub", key: `${key}/${c.id}`, of: key, commit: c });
      else if (own) {
        const squashed = one.mr?.commits_count ? one.mr.iid : undefined;
        const shown = squashed ? own.slice(0, SQUASHED) : own;
        for (const c of shown) subs.push({ kind: "sub", key: `${key}/${c.id}`, of: key, commit: c, beside: true, squashed });
        const rest = besideOf(one) - shown.length;
        if (rest > 0) subs.push({ kind: "sub", key: `${key}/rest`, of: key, rest, beside: true, squashed });
      }
    }
    rows.push({ kind: "came", key, its, as, at, when, open: subs.length > 0 }, ...subs);
  }
  if (shown.foot) rows.push({ kind: shown.foot, key: shown.foot });
  return rows;
}

/** Of one that was squashed, the commits shown under it: its page has them all. */
const SQUASHED = 10;

/** How many commits one change has beside the branch: those a merge brought, or those that were squashed.
 *  A merge request does not say it had one, its title does; a merge without one does: nothing else leads
 *  to its commit. */
function besideOf({ mr, commits: [on] }: Landed): number {
  const brought = on.brought ?? 0;
  return mr?.commits_count ?? (mr && brought === 1 ? 0 : brought);
}

/** What unfolds a row: what it stands for, the commits it has on the branch, or those beside it. */
export function foldsOf(row: RowOf<"came">): number {
  const [one] = row.its;
  return row.as !== "one" ? row.its.length : one.commits.length > 1 ? one.commits.length : besideOf(one);
}
