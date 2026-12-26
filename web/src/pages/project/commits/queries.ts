import { useEffect, useMemo, useRef, useState } from "react";
import { api, qs, type S } from "../../../api/client";
import { keepPreviousData, useInfiniteQuery, useQueries, useQuery, useQueryClient, type QueryKey, type UseQueryOptions } from "../../../api/query";
import { useProjectEvents } from "../../../shell/live";
import { readPref, usePref, writePref } from "../../../shell/theme";
import { withLogos } from "../blockMark";
import type { Ctx } from "../Project";
import { commitStatusesQuery } from "../History";
import { mrLinesQuery } from "../mrQueries";
import { signaturesQuery } from "../Signatures";
import type { Landing } from "./Flow";
import type { Coming, Line } from "./rows";

// What the commits page asks for. By the branch's name, not by its commit: it moves, and the pages
// loaded, what is unfolded and what is open stay.

/** A branch's commits, 40 at a time: all of them, a block's, those a search finds. */
export const useLine = (ctx: Ctx, gitRef: string, block: string, search: string) =>
  useInfiniteQuery({
    queryKey: ["graph", ctx.p.id, "line", gitRef, block, search],
    queryFn: ({ pageParam }) => api.get<S["Graph"]>(`${ctx.base}/graph${qs({ ref: gitRef, from: pageParam, block, q: search })}`),
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next ?? undefined,
    placeholderData: keepPreviousData,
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

export const useStatuses = (ctx: Ctx, pages: string[][]) =>
  useOfCommits(pages, (shas) => commitStatusesQuery(ctx, shas), (all) => all.map((s): [string, S["CommitStatus"]] => [s.sha, s]));

export const useSignaturesOf = (ctx: Ctx, pages: string[][]) => useOfCommits(pages, (shas) => signaturesQuery(ctx, shas), (all) => Object.entries(all));

/** The blocks each commit changes, and those the branch can be read for. */
export function useBlocks(ctx: Ctx, pages: string[][]) {
  const all = useRef<S["BlockChoice"][]>([]);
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
      const by = new Map<string, S["MrBlock"][]>(shas.map((sha) => [sha, []]));
      for (const { block, commits } of a.changed) for (const c of commits) by.get(c.sha)?.push({ block, files: c.files });
      return by;
    },
  );
  return { of, all: all.current };
}

/** The blocks each open merge request changes: as their list asks. One that goes in keeps its own. */
export function useMrBlocksOf(ctx: Ctx, iids: number[]) {
  const { data } = useQuery({ ...mrLinesQuery(ctx, iids), meta: { later: true } });
  const known = useRef<ReadonlyMap<number, S["MrBlock"][]>>(undefined);
  return useMemo(() => (known.current = data ? new Map([...(known.current ?? []), ...data.map((l) => [l.iid, l.blocks.blocks] as const)]) : known.current), [data]);
}

/** What each merge unfolded brought to the branch, by the merge. */
export function useBrought(ctx: Ctx, merges: { id: string; parents: string[] }[]): ReadonlyMap<string, S["CommitInfo"][]> {
  const asked = useQueries({
    queries: merges.map(({ id, parents: [base, tip] }) => ({
      queryKey: ["graph-brought", ctx.p.id, id],
      queryFn: () => api.get<S["CommitInfo"][]>(`${ctx.base}/commits${qs({ ref: tip, not: base, per_page: 100 })}`),
      staleTime: Infinity,
      meta: { later: true },
    })),
  });
  const at = asked.map((q) => q.dataUpdatedAt).join();
  const key = merges.map((m) => m.id).join();
  // eslint-disable-next-line react-hooks/exhaustive-deps -- a merge's commits do not change
  return useMemo(() => new Map(merges.flatMap((m, i) => (asked[i].data ? [[m.id, asked[i].data as S["CommitInfo"][]]] : []))), [at, key]);
}

// ------------------------------------------------------------------ the last visit

/** Where a branch was when somebody looked at it, and when that was. */
export type Visit = { head: string; at: number };
/** By branch: this visit, and the one before. */
type Visits = Record<string, { now: Visit; was?: Visit }>;

/** Away for longer than this, one is back for a new visit. */
const AWAY = 3_600_000;
/** The branches whose visits are kept, those looked at last. */
const KEPT = 20;

/** What the visits of a branch become, seen at `head` now. */
const visited = (had: Visits[string] | undefined, now: Visit): Visits[string] => (!had ? { now } : now.at - had.now.at > AWAY ? { now, was: had.now } : { now, was: had.was });

/** Where the branch was at the last visit, in this browser: none the first time. Opening a commit and
 *  coming back is the same visit; an hour away, or a tab left for as long, begins another. */
export function useLastVisit(pid: number, branch: string, head: string | undefined): Visit | undefined {
  const key = `commits.seen.${pid}`;
  const [all] = usePref<Visits>(key, {});
  // as it will be once it is kept: said from the first draw on
  const [came] = useState(Date.now);
  useEffect(() => {
    if (!head) return;
    const look = () => {
      const had = readPref<Visits>(key, {});
      const next = { ...had, [branch]: visited(had[branch], { head, at: Date.now() }) };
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
  }, [key, branch, head]);
  return head ? visited(all[branch], { head, at: came }).was : undefined;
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
