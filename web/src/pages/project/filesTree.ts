import { createContext, useContext, useMemo, type MouseEvent } from "react";
import { useNavigate } from "react-router-dom";
import { keepPreviousData, useQueries, useQuery, type UseQueryResult } from "@tanstack/react-query";
import { ancestors, api, parentOf, qs, type S } from "../../api/client";
import { fetchers, keys } from "../../prefetch";

/**
 * The project's files are one tree: on a folder it is the page, beside a file it is a panel on
 * the left (`CodeLayout`, FileTree.tsx). The folders open in it are the same in both, from one
 * page to the next, until the branch changes.
 */
export type FilesTree = {
  open: ReadonlySet<string>;
  toggle: (path: string) => void;
  /** A file's page has the tree beside it (a wide screen, the tree not folded): the tree's head
   *  holds the branch and the search, so the file has no toolbar above it. */
  panel: boolean;
  /** A file opened would have the tree beside it (on a folder's page too): the tree can move
   *  between its two shapes (`useFilesMorph`). */
  beside: boolean;
};

export const FilesTreeContext = createContext<FilesTree>({ open: new Set(), toggle: () => {}, panel: false, beside: false });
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
        out.push({ note: got?.error ? "error" : "loading", dir, depth });
        return;
      }
      const shown = cap ? got.entries.slice(0, cap) : got.entries;
      for (const e of shown) {
        out.push({ e, depth });
        if (e.kind === "tree" && open.has(e.path)) walk(e.path, depth + 1);
      }
      if (cap && got.entries.length > cap) out.push({ note: "more", dir, depth, count: got.entries.length - cap });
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

/** How long a move waits for the page it goes to (its tree and its file), the old one held still
 *  meanwhile: a page not there by then comes after. */
const MORPH_WAIT_MS = 400;

/** From a folder's page to a file, the tree narrows to the left (`narrow`); back to a folder, it
 *  widens (`widen`). */
type Way = "narrow" | "widen";

/** The move under way: one begun over another ends the first, which leaves the second's marks. */
let moving = 0;

/** A plain click, which a move may take: not one opening a tab or a window. */
export const plainClick = (e: MouseEvent) => e.button === 0 && !e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey;

/**
 * The tree moving between its two shapes, a view transition (styles.css, `data-files-morph`):
 * from a folder's page the tree narrows to the left, its columns going, and the file comes in;
 * back to a folder it widens from the left. The page's frame stays. Only where a file has the
 * tree beside it, where the browser can, and not when less motion is asked: otherwise the page
 * just changes.
 */
export function useFilesMorph() {
  const navigate = useNavigate();
  const { beside } = useFilesTree();
  return (to: string, way: Way) => {
    if (!beside || typeof document.startViewTransition !== "function" || matchMedia("(prefers-reduced-motion: reduce)").matches) {
      navigate(to);
      return;
    }
    const root = document.documentElement;
    const layout = () => document.querySelector<HTMLElement>(".code-layout");
    // where the old page was: the new one may start scrolled elsewhere (a file at its top)
    const top = layout()?.getBoundingClientRect().top ?? 0;
    const ready =
      way === "narrow"
        ? () => !!document.querySelector("nav.file-tree .ft-row") && !!document.querySelector(".code-layout .card.blob")
        : // the folder's page, gone down to the folder: measured before that, the pictures would jump
          () => !!document.querySelector(".files-tree[data-landed]") && !document.querySelector("nav.file-tree");
    const me = ++moving;
    root.dataset.filesMorph = way;
    const t = document.startViewTransition(
      () =>
        new Promise<void>((done) => {
          navigate(to);
          const start = performance.now();
          // timers, not frames: the page is held still while this waits
          const wait = () => {
            if (!ready() && performance.now() - start < MORPH_WAIT_MS) return void setTimeout(wait, 16);
            root.style.setProperty("--files-morph-dy", `${top - (layout()?.getBoundingClientRect().top ?? top)}px`);
            done();
          };
          wait();
        }),
    );
    const end = () => {
      if (moving !== me) return;
      delete root.dataset.filesMorph;
      root.style.removeProperty("--files-morph-dy");
    };
    t.finished.then(end, end);
    // skipped (another one began, the tab hidden): the page has changed all the same
    t.ready.catch(() => {});
  };
}

