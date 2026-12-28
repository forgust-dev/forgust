import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, qs, type S } from "../../../api/client";
import { keepPreviousData, queryOptions, useInfiniteQuery, useQueries, useQuery, useQueryClient, type QueryKey, type UseQueryOptions } from "../../../api/query";
import { keys } from "../../../prefetch";
import { useProjectEvents } from "../../../shell/live";
import { readPref, usePref, writePref } from "../../../shell/theme";
import { sameLogos, withLogos } from "../blockMark";
import type { Ctx } from "../Project";
import { commitStatusesQuery } from "../History";
import { mrCommitsQuery, mrLinesQuery } from "../mrQueries";
import { signaturesQuery } from "../Signatures";
import type { Landing, OnMap } from "./Flow";
import type { Coming, Line, RowOf } from "./rows";

// What the commits page asks for. By the branch's name, not by its commit: it moves, and the pages
// loaded, what is unfolded and what is open stay.

/** A branch's commits, 40 at a time: all of them, a block's, those a search finds. `seen`: where it was at
 *  the last visit, which tells those that came since. */
export function useLine(ctx: Ctx, gitRef: string, block: string, search: string, seen: string | undefined, enabled = true) {
  const qc = useQueryClient();
  const line = useInfiniteQuery({
    queryKey: ["graph", ctx.p.id, "line", gitRef, block, search],
    queryFn: async ({ pageParam }) => {
      const page = await api.get<S["Graph"]>(`${ctx.base}/graph${qs({ ref: gitRef, from: pageParam, block, q: search, seen })}`);
      // the menu's Files stays on the branch read here, which nothing else resolves (ProjectNav)
      qc.setQueryData<S["RefResolved"]>(keys.resolve(ctx.p.id, gitRef), { ref: gitRef, path: "", commit: page.head });
      return page;
    },
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next ?? undefined,
    placeholderData: keepPreviousData,
    enabled,
  });
  // a page left open until a new visit begins: read again in its place, as far down as it was
  const { refetch } = line;
  const since = useRef(seen);
  useEffect(() => {
    if (since.current === seen) return;
    since.current = seen;
    if (enabled) void refetch();
  }, [seen, refetch, enabled]);
  return line;
}

/** What a branch, a tag or a commit has that another one has not, 40 at a time, and how the two stand. */
export const useCompared = (ctx: Ctx, from: string, to: string, enabled: boolean) =>
  useInfiniteQuery({
    queryKey: ["graph", ctx.p.id, "against", to, from],
    queryFn: ({ pageParam }) => api.get<S["Graph"]>(`${ctx.base}/graph${qs({ ref: to, not: from, from: pageParam })}`),
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next ?? undefined,
    enabled,
  });

/** What is coming into it, and which of them cannot all land. */
export function useOpen(ctx: Ctx, gitRef: string, tree: boolean) {
  const conflicts = useQuery({
    queryKey: ["graph", ctx.p.id, "conflicts", gitRef],
    queryFn: () => api.get<S["GraphConflict"][]>(`${ctx.base}/graph/conflicts${qs({ ref: gitRef })}`),
    enabled: tree,
    // merges tried two by two: the tree does not wait for them
    meta: { later: true },
  });
  // one in conflict is never left among the others that are only counted
  const [also, setAlso] = useState("");
  const open = useQuery({
    queryKey: ["graph", ctx.p.id, "open", gitRef, also],
    queryFn: () => api.get<S["GraphOpen"]>(`${ctx.base}/graph/open${qs({ ref: gitRef, also })}`),
    enabled: tree,
    placeholderData: keepPreviousData,
  });
  const missing = useMemo(() => {
    const shown = open.data?.merge_requests.map((m) => m.iid) ?? [];
    const asked = also.split(",").map(Number);
    return [...new Set(conflicts.data?.flatMap((c) => c.iids))].filter((n) => asked.includes(n) || !shown.includes(n)).join();
  }, [open.data, conflicts.data, also]);
  useEffect(() => {
    if (open.data && conflicts.data) setAlso(missing);
  }, [open.data, conflicts.data, missing]);
  return { open, conflicts: conflicts.data };
}

/** Read again when somebody pushes, or a merge request changes (its pipeline too: the server says so);
 *  the branch alone when a job went through, which may have deployed. Not at each step of a pipeline:
 *  these reads are counted for a visitor. Several events at once, once. */
export function useGraphLive(pid: number) {
  const qc = useQueryClient();
  const timer = useRef<number>(undefined);
  const all = useRef(false);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  useProjectEvents(pid, (ev) => {
    const moved = ev.type === "push" || ev.type === "merge_request";
    if (!moved && !(ev.type === "job" && ev.status === "success")) return;
    all.current ||= moved;
    timer.current ??= window.setTimeout(() => {
      void qc.invalidateQueries({ queryKey: all.current ? ["graph", pid] : ["graph", pid, "line"] });
      timer.current = undefined;
      all.current = false;
    }, 250);
  });
}

/** What is asked of commits once they are there, a page of them at a time, told by commit: what was known
 *  of one stays while it is asked again. */
function useOfCommits<A, T, K extends QueryKey>(pages: string[][], query: (shas: string[]) => UseQueryOptions<A, Error, A, K>, read: (a: A, shas: string[]) => Iterable<[string, T]>): ReadonlyMap<string, T> {
  const asked = useQueries({ queries: pages.map(query) });
  const known = useRef<ReadonlyMap<string, T>>(new Map());
  const at = asked.map((q) => q.dataUpdatedAt).join();
  return useMemo(() => {
    const all = new Map(known.current);
    for (const [i, q] of asked.entries()) if (q.data !== undefined) for (const [sha, of] of read(q.data, pages[i])) all.set(sha, of);
    return (known.current = all);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `at` says when one of them was read
  }, [at]);
}

/** Commits by the hundred, the most that can be asked about at once: a page may end with all those of a
 *  large merge request. */
export const inHundreds = (shas: string[]) => Array.from({ length: Math.ceil(shas.length / 100) }, (_, i) => shas.slice(i * 100, (i + 1) * 100));

/** `on`: the branch whose own pipelines are told apart from the others of its commits. */
export const useStatuses = (ctx: Ctx, pages: string[][], on: string | undefined) =>
  useOfCommits(pages, (shas) => commitStatusesQuery(ctx, shas, on), (all) => all.map((s): [string, S["CommitStatus"]] => [s.sha, s]));

export const useSignaturesOf = (ctx: Ctx, pages: string[][]) => useOfCommits(pages, (shas) => signaturesQuery(ctx, shas), (all) => Object.entries(all));

/** The blocks each commit changes, what it changed to their map, those the branch can be read for, and
 *  whether the rows name them (`sameLogos`). */
export function useBlocks(ctx: Ctx, pages: string[][]) {
  const all = useRef<S["BlockChoice"][]>(undefined);
  const of = useOfCommits(
    pages,
    (shas) => ({
      // told by the Smart View's map: read again with it (useMapLive), not with each push
      queryKey: ["graph-blocks", ctx.p.id, shas.join()],
      // none was found: there are still those to choose from
      queryFn: () => withLogos(api.get<S["GraphBlocks"]>(`${ctx.base}/graph/blocks${qs({ commits: shas.join() })}`), (a) => a.changed.length),
      staleTime: Infinity,
      meta: { later: true },
    }),
    (a, shas) => {
      all.current = a.all;
      const by = new Map(shas.map((sha): [string, OnMap] => [sha, { blocks: [], changes: [] }]));
      for (const { block, commits } of a.changed) for (const c of commits) by.get(c.sha)?.blocks.push({ block, files: c.files });
      for (const c of a.map_changes) by.get(c.commit)?.changes.unshift(c);
      return by;
    },
  );
  const key = `commits.named.${ctx.p.id}`;
  const same = all.current && sameLogos(all.current);
  useEffect(() => {
    if (same !== undefined && same !== readPref(key, false)) writePref(key, same);
  }, [same, key]);
  // until they come, as this browser last knew it: names take more room than logos, and would cut titles as they come
  return { of, all: all.current ?? [], byName: same ?? readPref(key, false) };
}

/** The blocks each open merge request changes: as their list asks. One that goes in keeps its own. */
export function useMrBlocksOf(ctx: Ctx, iids: number[]) {
  const { data, isPlaceholderData } = useQuery({ ...mrLinesQuery(ctx, iids), meta: { later: true } });
  const known = useRef<ReadonlyMap<number, S["MrBlock"][]>>(undefined);
  return useMemo(() => {
    if (!data || isPlaceholderData) return known.current;
    // one it says nothing of changes none
    const told = new Map(data.map((l) => [l.iid, l.blocks.blocks]));
    return (known.current = new Map([...(known.current ?? []), ...iids.map((iid) => [iid, told.get(iid) ?? []] as const)]));
    // eslint-disable-next-line react-hooks/exhaustive-deps -- those asked for, by their numbers: another answer comes with them
  }, [data, isPlaceholderData]);
}

/** The rows unfolded, and the commits beside the branch of each: what a merge brought, or was squashed. */
export function useUnfolding(ctx: Ctx, line?: Pick<Line, "commits" | "merged">) {
  const [unfolded, setUnfolded] = useState<ReadonlySet<string>>(() => new Set());
  const onFold = useCallback((row: RowOf<"came">) => {
    setUnfolded((had) => {
      const next = new Set(had);
      if (!next.delete(row.key)) next.add(row.key);
      return next;
    });
  }, []);
  const open = (line?.commits ?? []).filter((c) => unfolded.has(c.id));
  const asked = open.flatMap((c) => {
    const mr = c.merge_request == null ? undefined : line!.merged.get(c.merge_request);
    return mr?.commits_count ? [{ id: c.id, query: mrCommitsQuery(ctx, mr.iid) }] : c.brought ? [{ id: c.id, query: broughtQuery(ctx, c) }] : [];
  });
  // they were merged: neither changes any more
  const had = useQueries({ queries: asked.map(({ query }) => ({ ...query, staleTime: Infinity, meta: { later: true } })) });
  const at = `${asked.map((a) => a.id).join()} ${had.map((q) => q.dataUpdatedAt).join()}`;
  // eslint-disable-next-line react-hooks/exhaustive-deps -- `at` says of which, and when one of them was read
  const brought = useMemo(() => new Map(asked.flatMap(({ id }, i): [string, S["CommitInfo"][]][] => (had[i].data ? [[id, had[i].data]] : []))), [at]);
  return { unfolded, onFold, brought };
}

/** What a merge brought to the branch; not the merges in it, which its count leaves out. */
const broughtQuery = (ctx: Ctx, { id, parents: [base, tip] }: { id: string; parents: string[] }) =>
  queryOptions({
    queryKey: ["graph-brought", ctx.p.id, id],
    queryFn: async () => (await api.get<S["CommitInfo"][]>(`${ctx.base}/commits${qs({ ref: tip, not: base, per_page: 100 })}`)).filter((c) => c.parents.length < 2),
  });

// ------------------------------------------------------------------ the last visit

/** Where a branch was when somebody looked at it, and when that was. */
export type Visit = { head: string; at: number };
/** By branch: this visit, and the one before. */
type Visits = Record<string, { now: Visit; was?: Visit }>;

/** Away for longer than this, one is back for a new visit. */
const AWAY = 3_600_000;
/** The branches whose visits are kept, those looked at last. */
const KEPT = 20;

const visitsKey = (pid: number) => `commits.seen.${pid}`;
/** The visit before the one that is going on at this moment. */
const before = (had: Visits[string] | undefined, at: number) => (had && at - had.now.at > AWAY ? had.now : had?.was);

/** Where the branch was at the last visit, in this browser: none the first time. Opening a commit and
 *  coming back is the same visit; an hour away, or a tab left for as long, begins another. */
export function useLastVisit(pid: number, branch: string): Visit | undefined {
  const [all] = usePref<Visits>(visitsKey(pid), {});
  // as it will be once this visit is kept (useLooked): said from the first draw on
  const [came] = useState(Date.now);
  return before(all[branch], came);
}

/** Keeps that the branch is looked at, where it is now, for as long as it is. */
export function useLooked(pid: number, branch: string, head: string | undefined) {
  useEffect(() => {
    const key = visitsKey(pid);
    if (!head) return;
    const look = () => {
      const had = readPref<Visits>(key, {});
      const now = { head, at: Date.now() };
      const next: Visits = { ...had, [branch]: { now, was: before(had[branch], now.at) } };
      const kept = Object.entries(next).sort(([, a], [, b]) => b.now.at - a.now.at);
      writePref(key, Object.fromEntries(kept.slice(0, KEPT)));
    };
    const looked = () => document.visibilityState === "visible" && look();
    looked();
    const timer = window.setInterval(looked, 60_000);
    // back to it (a new visit, perhaps), or on the way out: it was looked at until now
    document.addEventListener("visibilitychange", look);
    window.addEventListener("pagehide", look);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", look);
      window.removeEventListener("pagehide", look);
    };
  }, [pid, branch, head]);
}

/** The time, again each minute: a page left open goes from a day to the next. */
export function useMinute() {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setTimeout(() => setNow(Date.now()), 60_050 - (Date.now() % 60_000));
    return () => window.clearTimeout(timer);
  }, [now]);
  return now;
}

// ------------------------------------------------------------------ one goes in

type Shown = { line: Line; open?: S["GraphOpen"] };

/** How long its line takes to fill up to the branch, and its row to go under now (styles.css). */
const POUR_MS = 1080;
const SWAP_MS = 300;
const STILL: Landing = { pouring: new Set(), leaving: [] };

/** What is on screen of a branch while it is read again. Its two halves come one after the other: they
 *  show together. A merge request that is no longer coming and is on the branch now, whoever merged it,
 *  goes in: its line fills up to the branch, then its row goes under now. `at`: another list, which
 *  shows at once. */
export function useLanding(now: Shown, settled: boolean, at: string): Shown & { landing: Landing } {
  const [shown, setShown] = useState({ ...now, at });
  const [step, setStep] = useState<{ in: Coming[]; swapped?: boolean } | null>(null);
  const latest = useRef(now);
  latest.current = now;
  const other = shown.at !== at;
  if (other || (settled && !step && (shown.line !== now.line || shown.open !== now.open))) {
    const landed = other || !now.open ? [] : (shown.open?.merge_requests ?? []).filter((m) => now.line.merged.has(m.iid) && !now.open!.merge_requests.some((o) => o.iid === m.iid));
    if (landed.length && !matchMedia("(prefers-reduced-motion: reduce)").matches) setStep({ in: landed });
    else {
      setShown({ ...now, at });
      if (step) setStep(null);
    }
  }
  useEffect(() => {
    if (!step) return;
    const timer = window.setTimeout(
      () => {
        if (!step.swapped) setShown({ ...latest.current, at });
        setStep(step.swapped ? null : { ...step, swapped: true });
      },
      step.swapped ? SWAP_MS : POUR_MS,
    );
    return () => window.clearTimeout(timer);
  }, [step, at]);
  const landing = useMemo((): Landing => (!step ? STILL : step.swapped ? { pouring: STILL.pouring, leaving: step.in } : { pouring: new Set(step.in.map((m) => m.iid)), leaving: [] }), [step]);
  return other ? { ...now, landing: STILL } : { ...shown, landing };
}
