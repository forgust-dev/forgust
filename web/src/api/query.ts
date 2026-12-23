import { useCallback, useEffect, useLayoutEffect, useReducer, useRef, useSyncExternalStore } from "react";
import { focusManager, hashKey, notifyManager, useInfiniteQuery as infinite, useQueries as many, useQuery as one, useQueryClient, type Query, type QueryClient, type QueryKey, type QueryState, type UseQueryOptions } from "@tanstack/react-query";
import { isRefusal } from "./client";
import { ifItStays, useArriving, useAsk, useLeft } from "../shell/arrive";

/*
 * TanStack Query as the app uses it: import it from here. `useQuery`, `useQueries` and
 * `useInfiniteQuery` are its own, but that a page on its way asks as it is drawn, not once it is on
 * screen: it arrives with its answers (shell/arrive.ts). The page left keeps those it had until then:
 * what it showed may be gone (deleted, just now), and reading it again would say so on the way out.
 */
export * from "@tanstack/react-query";

declare module "@tanstack/react-query" {
  interface Register {
    // `later`: the page does not wait for it (slow, or small: nothing else on the page moves when it comes)
    queryMeta: { later?: boolean };
  }
}

type Asked = { meta?: { later?: boolean }; gcTime?: number };

// eslint-disable-next-line @typescript-eslint/no-explicit-any -- typed as TanStack's own
type Any = any;

/** Asked for a moment ago, and not had: a page that waited for it says so as it comes, and does not ask
 *  again (`retryOnMount`, main.tsx). */
export const justFailed = (state: Pick<QueryState, "status" | "errorUpdatedAt"> | undefined) => state?.status === "error" && Date.now() - state.errorUpdatedAt < 1000;

/** For a page on its way: `fetch` one thing now, and wait for it; `null` once it is on screen. */
function useAskNow() {
  const ask = useAsk();
  return (
    ask &&
    ((options: Asked, fetch: () => Promise<unknown>) => {
      // kept nowhere: asked before its page is there, it would be gone by then
      if (options.gcTime === 0) return;
      const asked = fetch();
      if (!options.meta?.later) ask(asked);
    })
  );
}

/** An answer to what was `asked`; in a page being left, the one it had (none to something else: a folder
 *  opened meanwhile). */
function useKept<T>(q: T, asked: QueryKey): T {
  const left = useLeft();
  const had = useRef({ q, asked });
  const [, again] = useReducer((n: number) => n + 1, 0);
  useLayoutEffect(() => {
    if (left) return ifItStays(again);
    had.current = { q, asked };
  });
  return left && hashKey(had.current.asked) === hashKey(asked) ? had.current.q : q;
}

/** TanStack's hook for one query, and what fetches for it ahead. */
const arriving = (use: Any, fetch: (qc: QueryClient, options: Any) => Promise<unknown>) => (options: Any, client?: Any) => {
  const qc = useQueryClient(client);
  const now = useAskNow();
  const arrives = useArriving();
  // a part on screen already, gone from a thing to another (a path, a file): refused that one, it would ask
  // for it again at each draw, then as it comes (`retryOnMount` is for those that mount)
  const mounted = useRef(false);
  const refused = mounted.current && arrives && justFailed(qc.getQueryState(options.queryKey)) ? { yet: true } : null;
  const q = use(refused ? { ...options, enabled: () => !refused.yet && options.enabled !== false } : options, client);
  useEffect(() => {
    mounted.current = true;
    if (refused) refused.yet = false;
  });
  if (now && q.isLoading) now(options, () => fetch(qc, options));
  return useKept(q, options.queryKey);
};

export const useQuery: typeof one = arriving(one, (qc, options) => qc.prefetchQuery(options));
export const useInfiniteQuery: typeof infinite = arriving(infinite, (qc, options) => qc.prefetchInfiniteQuery(options));

export const useQueries: typeof many = (options: Any, client?: Any): Any => {
  const all = many(options, client);
  const qc = useQueryClient(client);
  const now = useAskNow();
  // from the cache: what `combine` makes of them no longer says which are loading
  if (now) {
    for (const q of options.queries) {
      const state = qc.getQueryState(q.queryKey);
      if (q.enabled !== false && state?.data === undefined && !justFailed(state)) now(q, () => qc.prefetchQuery(q));
    }
  }
  return useKept(
    all,
    options.queries.map((q: { queryKey: QueryKey }) => q.queryKey),
  );
};

/** On screen, and could not be read again (the network, a restart; not refused). Asking for more of a
 *  list is not that: its button says so. */
const missed = { type: "active", predicate: ({ state }: Query) => state.status === "error" && state.data !== undefined && !isRefusal(state.error) && !state.fetchMeta?.fetchMore } as const;
/** How often what was missed is asked for again (ms), the window looked at. */
const AGAIN = 10_000;

/** Whether something on screen could not be read again: it stays as it was (`readError`, components/ui.tsx),
 *  without what was just sent, and is asked for again until it is read; `trying`, and at once with `again`. */
export function useMissed() {
  const qc = useQueryClient();
  const state = useSyncExternalStore(
    useCallback((then: () => void) => qc.getQueryCache().subscribe(notifyManager.batchCalls(then)), [qc]),
    () => {
      const all = qc.getQueryCache().findAll(missed);
      return !all.length ? "none" : all.some((q) => q.state.fetchStatus === "fetching") ? "trying" : "missed";
    },
  );
  // one still on its way goes on: a server slow to answer would never be read
  const again = useCallback(() => void qc.refetchQueries(missed, { cancelRefetch: false }), [qc]);
  const some = state !== "none";
  useEffect(() => {
    if (!some) return;
    const timer = window.setInterval(() => focusManager.isFocused() && again(), AGAIN);
    return () => window.clearInterval(timer);
  }, [some, again]);
  return { some, trying: state === "trying", again };
}

/**
 * What the parts of a page ask for once its first answer is here (its comments, its reactions), asked
 * with it: a round trip less before it shows, on a full load too. A part asks for the same query.
 */
export function useAhead(...queries: (UseQueryOptions<Any, Any, Any, Any> | false | null | undefined)[]) {
  const qc = useQueryClient();
  const now = useAskNow();
  const ahead = queries.filter((q) => !!q && q.enabled !== false) as UseQueryOptions<Any, Any, Any, Any>[];
  // not again once it failed: its part says so
  if (now) for (const q of ahead) if ((qc.getQueryState(q.queryKey)?.status ?? "pending") === "pending") now(q as Asked, () => qc.prefetchQuery(q));
  const keys = JSON.stringify(ahead.map((q) => q.queryKey));
  useEffect(() => {
    for (const q of ahead) if (!justFailed(qc.getQueryState(q.queryKey))) void qc.prefetchQuery(q);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [keys]);
}
