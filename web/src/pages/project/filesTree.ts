import { createContext, useContext, useMemo } from "react";
import { keepPreviousData, useQueries, useQuery, type UseQueryResult } from "../../api/query";
import { ancestors, api, parentOf, qs, type S } from "../../api/client";
import { fetchers, keys } from "../../prefetch";

/**
 * The project's files are one tree, on the left of the code wherever there is room for it (a
 * screen wider than a phone): it stays there from a folder to a file and back, and a folder's
 * view stays empty until a file is picked in it (`CodeLayout`, FileTree.tsx). On a phone the
 * tree is a folder's page (`FolderView`). The folders open in it stay open from page to page,
 * until the branch changes.
 */
export type FilesTree = {
  open: ReadonlySet<string>;
  toggle: (path: string) => void;
  /** Room for the tree on the left (it may be folded): a folder's view is the empty one. */
  wide: boolean;
  /** The tree shows on the left: its head holds the branch and the search, so a file has no
   *  toolbar above it (a folder's bar has its History, Edit and Clone). */
  panel: boolean;
  /** Shows the tree again where it was folded. */
  unfold: () => void;
};

export const FilesTreeContext = createContext<FilesTree>({ open: new Set(), toggle: () => {}, wide: false, panel: false, unfold: () => {} });
export const useFilesTree = () => useContext(FilesTreeContext);

/** The folders a page opens: those above what it shows, and a folder itself. */
export const opening = (path: string, folder: boolean) => (folder && path ? [...ancestors(path), path] : ancestors(path));

/** An entry of the tree, at its depth; or what stands for a folder's entries until they come, or
 *  past the panel's cap. */
export type TreeRow = { e: S["TreeEntry"]; depth: number } | { note: "loading" | "error" | "more"; dir: string; depth: number; count?: number };

/** Each folder's answer, in the order asked. */
const answers = (results: UseQueryResult<S["TreeResponse"]>[]) => results.map((r) => ({ entries: r.data?.entries, error: r.isError }));

/**
 * The tree as rows, in its order: the root's entries, and under each open folder its own. Only
 * the folders whose every parent is open are asked (one request each, the folder pages' key).
 * `cap`: at most this many entries of a folder (the panel, which links to the folder for the
 * rest); a folder's page shows them all.
 */
export function useTreeRows(pid: number, commit: string, open: ReadonlySet<string>, cap?: number) {
  const dirs = useMemo(() => [...open].filter((d) => d !== "" && ancestors(d).every((a) => open.has(a))).sort(), [open]);
  // the root's last answer stays while another branch's comes: the page keeps its shape
  const root = useQuery({ queryKey: keys.tree(pid, commit, ""), queryFn: () => fetchers.tree(pid, commit, ""), staleTime: Infinity, placeholderData: keepPreviousData });
  const subs = useQueries({
    queries: dirs.map((d) => ({ queryKey: keys.tree(pid, commit, d), queryFn: () => fetchers.tree(pid, commit, d), staleTime: Infinity })),
    combine: answers,
  });
  const rows = useMemo(() => {
    const of = new Map<string, { entries?: S["TreeEntry"][]; error: boolean }>(dirs.map((d, i) => [d, subs[i]]));
    of.set("", { entries: root.data?.entries, error: root.isError });
    const out: TreeRow[] = [];
    const walk = (dir: string, depth: number) => {
      const got = of.get(dir);
      if (!got?.entries) {
        out.push({ note: got?.error ? "error" : "loading", dir, depth }); // not words: a kind of row
        return;
      }
      const shown = cap ? got.entries.slice(0, cap) : got.entries;
      for (const e of shown) {
        out.push({ e, depth });
        if (e.kind === "tree" && open.has(e.path)) walk(e.path, depth + 1);
      }
      if (cap && got.entries.length > cap) out.push({ note: "more", dir, depth, count: got.entries.length - cap }); // not words: a kind of row
    };
    walk("", 0);
    return out;
  }, [dirs, subs, root.data, root.isError, open, cap]);
  return { rows, root, dirs };
}

type Last = { commits: Map<string, S["CommitInfo"] | null | undefined>; pending: Set<string> };

/** Each folder's answer: its entries' last commits, and whether some are still being looked for. */
const lasts = (results: UseQueryResult<S["LastCommits"]>[]) => results.map((r) => ({ data: r.data, waiting: r.isLoading || (!!r.data && !r.data.complete) }));

/**
 * The last commit of each entry of the open folders, asked per folder after its listing (slower on
 * a long history). An answer still incomplete is asked again until the server has them all.
 */
export function useLastCommits(base: string, pid: number, commit: string, dirs: string[]) {
  const all = useMemo(() => ["", ...dirs], [dirs]);
  const got = useQueries({
    queries: all.map((d) => ({
      queryKey: ["last-commits", pid, commit, d],
      queryFn: () => api.get<S["LastCommits"]>(`${base}/last_commits${qs({ ref: commit, path: d })}`),
      refetchInterval: (q: { state: { data?: S["LastCommits"] } }) => (q.state.data && !q.state.data.complete ? 4000 : false),
      staleTime: Infinity,
      meta: { later: true },
    })),
    combine: lasts,
  });
  return useMemo<Last>(() => {
    const commits = new Map<string, S["CommitInfo"] | null | undefined>();
    const pending = new Set<string>();
    got.forEach((g, i) => {
      for (const e of g.data?.entries ?? []) commits.set(e.path, e.commit);
      if (g.waiting) pending.add(all[i]);
    });
    return { commits, pending };
  }, [got, all]);
}

/** An entry's last commit is on its way: its folder's answer has not come, or not all of it. */
export const commitPending = (last: Last, path: string) => !last.commits.has(path) && last.pending.has(parentOf(path));
