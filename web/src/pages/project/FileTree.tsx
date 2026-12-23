import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from "react";
import { Link, useNavigate, useNavigationType, useLocation } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { defaultRangeExtractor, useVirtualizer } from "@tanstack/react-virtual";
import { ChevronDown, ChevronRight, Folder, PanelLeftClose, PanelLeftOpen } from "lucide-react";
import { FileIcon } from "../../components/FileIcon";
import { filesLink, refLink, refName, type S } from "../../api/client";
import { fetchers, keys, usePrefetch } from "../../prefetch";
import { useMedia } from "../../shell/media";
import { useShortcuts } from "../../shell/palette";
import type { Ctx } from "./Project";
import { usePageTitle } from "../../shell/title";
import { FilesSearch, RefPicker } from "./Code";
import { FilesTreeContext, opening, useTreeRows, type FilesTree, type TreeRow } from "./filesTree";

/** A folder shows this many entries at most in the tree; past it, the search (t) finds the rest. */
const MAX = 2000;
/** A row's height (`.ft-row`, a note too): the tree draws only the rows in view. */
const ROW = 26;
/** The tree's padding above its first row (`.ft-items`). */
const PAD = 4;

/** Room for the tree on the left: a screen wider than a phone (styles.css: 701 px and more). */
const useWide = () => useMedia("(min-width: 701px)");

/**
 * A folder, a file or its blame: the project's files are one tree, on the left wherever there is
 * room for it, from a folder to a file and back; a folder's view beside it stays empty until a
 * file is picked (Code.tsx, `FolderAside`). On a phone the tree is a folder's page (`FolderView`).
 * It stays mounted from one page to the next (`kind` and `refAndPath` change, it does not), so
 * the folders opened stay open.
 */
export function CodeLayout({ ctx, kind, blame, refAndPath, children }: { ctx: Ctx; kind: "tree" | "blob"; blame?: boolean; refAndPath: string; children: ReactNode }) {
  const { t } = useTranslation("code");
  // the same request as the page's own (same key); the last answer is kept while the next one comes
  const r = useQuery({ queryKey: keys.resolve(ctx.p.id, refAndPath), queryFn: () => fetchers.resolve(ctx.p.id, refAndPath), staleTime: 5_000, placeholderData: keepPreviousData });
  // every visit opens on the tree: folded, it stays so only while the files are browsed
  const [shown, setShown] = useState(true);
  const wide = useWide();
  const res = r.data;
  const folder = kind === "tree";
  usePageTitle(res && t(!res.path ? "tree.page_title_root" : blame ? "tree.page_title_blame" : "tree.page_title", { path: res.path, ref: refName(res.ref) }));

  // the folders open: those above what is read (and a folder itself), and those opened by hand,
  // until the ref changes (another ref, not a new commit of the same one: a push while reading)
  const [open, setOpen] = useState<Set<string>>(() => new Set(res ? opening(res.path, folder) : []));
  const lastRef = useRef(res?.ref);
  // the address's own answer: the last one, kept while it comes, may be a file's (a file's path
  // opened as a folder is a request for nothing)
  const settled = !!res && !r.isPlaceholderData;
  useEffect(() => {
    if (!res || !settled) return;
    const changedRef = lastRef.current !== undefined && lastRef.current !== res.ref;
    lastRef.current = res.ref;
    setOpen((prev) => {
      const add = opening(res.path, folder);
      if (!changedRef && add.every((p) => prev.has(p))) return prev;
      return new Set([...(changedRef ? [] : prev), ...add]);
    });
  }, [res?.ref, res?.path, folder, settled]);
  const toggle = useCallback(
    (p: string) =>
      setOpen((prev) => {
        const next = new Set(prev);
        if (next.has(p)) next.delete(p);
        else next.add(p);
        return next;
      }),
    [],
  );

  // a file opened from the tree, or from another file: its page starts at its top, as a new page
  // does (not for a line asked by the address, nor back and forward: the browser's place). Code
  // and Blame are one page: switching keeps the place.
  const loc = useLocation();
  const how = useNavigationType();
  const before = useRef<{ folder: boolean; key: string } | null>(null);
  useEffect(() => {
    if (!res) return;
    const key = `${res.ref}\n${res.path}`;
    const prev = before.current;
    before.current = { folder, key };
    if (folder || !prev || how === "POP" || loc.hash) return;
    if (prev.folder || prev.key !== key) window.scrollTo(0, 0);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [folder, res?.ref, res?.path]);

  // on the left wherever there is room: the tree, or the button that brings it back
  const side = !!res && wide;
  const unfold = useCallback(() => setShown(true), [setShown]);
  const value = useMemo<FilesTree>(() => ({ open, toggle, wide, panel: side && shown, unfold }), [open, toggle, wide, side, shown, unfold]);
  return (
    <FilesTreeContext.Provider value={value}>
      <div className={`code-layout${side ? (shown ? "" : " tree-hidden") : " no-tree"}`}>
        {side ? <FileTreePanel ctx={ctx} res={res} kind={folder ? "tree" : blame ? "blame" : "blob"} open={open} toggle={toggle} shown={shown} setShown={setShown} /> : null}
        <div>{children}</div>
      </div>
    </FilesTreeContext.Provider>
  );
}

function FileTreePanel({
  ctx,
  res,
  kind,
  open,
  toggle,
  shown,
  setShown,
}: {
  ctx: Ctx;
  res: S["RefResolved"];
  kind: "tree" | "blob" | "blame";
  open: ReadonlySet<string>;
  toggle: (p: string) => void;
  shown: boolean;
  setShown: (v: boolean) => void;
}) {
  const { t } = useTranslation(["code", "common"]);
  const ref = useRef<HTMLDivElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const navigate = useNavigate();
  const path = res.path;
  const [focus, setFocus] = useState(path);
  const { rows: all } = useTreeRows(ctx.p.id, res.commit, open, MAX);
  // a submodule is another repository: named in a folder's page, not in the tree
  const rows = useMemo(() => all.filter((r) => !("e" in r) || r.e.kind !== "submodule"), [all]);
  const at = useMemo(() => new Map(rows.flatMap((r, i) => ("e" in r ? [[r.e.path, i] as const] : []))), [rows]);
  const focusAt = at.get(focus) ?? -1;
  const currentAt = at.get(path) ?? -1;
  // only the rows in view are drawn (a folder of 2,000 files is 2,000 rows): the one with the focus
  // and the one read always are, so Tab comes into the tree and what is read is marked
  const v = useVirtualizer({
    count: rows.length,
    getScrollElement: () => box.current,
    estimateSize: () => ROW,
    overscan: 20,
    scrollMargin: PAD,
    rangeExtractor: (range) => [...new Set([...defaultRangeExtractor(range), focusAt, currentAt].filter((i) => i >= 0))].sort((x, y) => x - y),
  });
  useEffect(() => setFocus(path), [res.ref, path]);
  // what is read, in view in the panel (the panel scrolls, not the page), once its folders above
  // have come: an address opened as is has them come one by one
  const shownFor = useRef<string | null>(null);
  useEffect(() => {
    const key = `${res.ref}\n${path}`;
    const el = box.current;
    if (shownFor.current === key || !el || currentAt < 0) return;
    shownFor.current = key;
    const top = PAD + currentAt * ROW;
    if (top < el.scrollTop || top > el.scrollTop + el.clientHeight - 30) el.scrollTop = top - el.clientHeight / 3;
  }, [res.ref, path, currentAt]);

  // the keys move the focus along the rows, drawn or not: the row it comes to is scrolled into
  // view, then focused once drawn
  const moved = useRef(false);
  useLayoutEffect(() => {
    if (!moved.current) return;
    moved.current = false;
    box.current?.querySelector<HTMLElement>(`[data-index="${focusAt}"]`)?.focus();
  }, [focusAt]);
  const entries = useMemo(() => rows.flatMap((r, i) => ("e" in r ? [i] : [])), [rows]);
  const go = (i: number) => {
    const r = rows[i];
    if (!r || !("e" in r)) return;
    v.scrollToIndex(i);
    moved.current = true;
    if (i === focusAt) box.current?.querySelector<HTMLElement>(`[data-index="${i}"]`)?.focus();
    setFocus(r.e.path);
  };
  /** The entry `by` entries away from row `from` (notes are passed over), kept within the tree. */
  const step = (from: number, by: number) => {
    const k = entries.findIndex((i) => i >= from);
    const here = k < 0 ? entries.length : k;
    return entries[Math.max(0, Math.min(entries.length - 1, here + by))];
  };
  const focusIn = () => !!box.current?.contains(document.activeElement) && focusAt >= 0;
  // j and k from anywhere on the page: down and up the tree, from what is read when the tree has
  // no focus yet; then its own keys (arrows, Enter) take over
  useShortcuts(
    {
      j: () => go(focusIn() ? step(focusAt, 1) : currentAt >= 0 ? step(currentAt, 1) : step(0, 0)),
      k: () => go(focusIn() ? step(focusAt, -1) : currentAt >= 0 ? step(currentAt, -1) : step(0, 0)),
    },
    shown,
  );

  if (!shown)
    return (
      <div className="file-tree hidden-tree">
        <button type="button" className="icon-btn" onClick={() => setShown(true)} title={t("tree.show")} aria-label={t("tree.show")}>
          <PanelLeftOpen size={16} />
        </button>
      </div>
    );

  // keys while focus is in it: the page's own wait
  const keys_ = (e: KeyboardEvent) => {
    const item = (document.activeElement as HTMLElement | null)?.closest<HTMLElement>('[role="treeitem"]');
    if (!item || !box.current?.contains(item)) return;
    const i = Number(item.dataset.index);
    const p = item.dataset.path!;
    const dir = item.dataset.dir === "1";
    const handled = () => {
      e.preventDefault();
      e.stopPropagation();
    };
    if (e.key === "ArrowDown") (handled(), go(step(i, 1)));
    else if (e.key === "ArrowUp") (handled(), go(step(i, -1)));
    else if (e.key === "Home") (handled(), go(step(0, 0)));
    else if (e.key === "End") (handled(), go(entries[entries.length - 1]));
    else if (e.key === "ArrowRight" && dir) {
      handled();
      if (!open.has(p)) toggle(p);
      else go(step(i, 1));
    } else if (e.key === "ArrowLeft") {
      handled();
      if (dir && open.has(p)) toggle(p);
      else {
        const up = at.get(p.split("/").slice(0, -1).join("/"));
        if (up !== undefined) go(up);
      }
    } else if (e.key === "Enter" || e.key === " ") {
      handled();
      navigate(item.dataset.to!);
    }
  };

  return (
    <nav className="file-tree" aria-label={t("tree.title")} ref={ref}>
      {/* the branch heads the tree, with the search and the fold: a file has no toolbar above it */}
      <div className="ft-head">
        <RefPicker ctx={ctx} current={res.ref} path={path} kind={kind} />
        <FilesSearch ctx={ctx} icon />
        <button type="button" className="icon-btn" onClick={() => setShown(false)} title={t("tree.hide")} aria-label={t("tree.hide")}>
          <PanelLeftClose size={16} />
        </button>
      </div>
      <div className="ft-items" role="tree" aria-label={t("tree.label")} onKeyDown={keys_} ref={box}>
        <div role="presentation" style={{ position: "relative", height: v.getTotalSize() }}>
          {v.getVirtualItems().map((vi) => {
            const r: TreeRow = rows[vi.index];
            const style = { position: "absolute", top: 0, left: 0, right: 0, transform: `translateY(${vi.start - PAD}px)`, "--depth": r.depth } as CSSProperties;
            return "note" in r ? (
              <div key={`note:${r.dir}`} className="ft-row ft-note" style={style}>
                {r.note === "more" ? t("tree.more", { count: r.count ?? 0 }) : r.note === "error" ? t("tree.failed") : t("common:loading")}
              </div>
            ) : (
              <Entry key={r.e.path} index={vi.index} depth={r.depth} style={style} ctx={ctx} gitRef={res.ref} e={r.e} open={open} toggle={toggle} current={path} focus={focus} />
            );
          })}
        </div>
      </div>
    </nav>
  );
}

function Entry({
  index,
  depth,
  style,
  ctx,
  gitRef,
  e,
  open,
  toggle,
  current,
  focus,
}: {
  index: number;
  depth: number;
  style: CSSProperties;
  ctx: Ctx;
  gitRef: string;
  e: S["TreeEntry"];
  open: ReadonlySet<string>;
  toggle: (p: string) => void;
  current: string;
  focus: string;
}) {
  const dir = e.kind === "tree";
  const expanded = dir && open.has(e.path);
  const to = dir ? filesLink(ctx.web, gitRef, e.path) : refLink(ctx.web, "blob", gitRef, e.path);
  // what a pointer rests on comes ahead: the file (or the folder) opens on its data
  const pf = usePrefetch({ kind: dir ? "tree" : "blob", pid: ctx.p.id, refAndPath: `${gitRef}/${e.path}` });
  return (
    <div
      role="treeitem"
      aria-level={depth + 1}
      aria-expanded={dir ? expanded : undefined}
      aria-current={e.path === current ? "page" : undefined}
      aria-label={e.name}
      tabIndex={e.path === focus ? 0 : -1}
      className="ft-row"
      style={style}
      data-index={index}
      data-path={e.path}
      data-dir={dir ? "1" : undefined}
      data-to={to}
    >
      {dir ? (
        <button type="button" tabIndex={-1} className="ft-toggle" aria-hidden onClick={() => toggle(e.path)}>
          {expanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        </button>
      ) : (
        <span className="ft-toggle" />
      )}
      <Link tabIndex={-1} className="ft-name" to={to} {...pf}>
        {dir ? <Folder size={15} className="ic-folder" aria-hidden /> : <FileIcon name={e.name} size={15} />}
        <span className="ellipsis">{e.name}</span>
      </Link>
    </div>
  );
}
