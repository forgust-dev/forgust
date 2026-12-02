import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from "react";
import { Link, useNavigate, useNavigationType, useLocation } from "react-router-dom";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { ChevronDown, ChevronRight, FileText, Folder, PanelLeftClose, PanelLeftOpen } from "lucide-react";
import { filesLink, refLink, refName, type S } from "../../api/client";
import { fetchers, keys, usePrefetch } from "../../prefetch";
import { usePref } from "../../shell/theme";
import { useShortcuts } from "../../shell/palette";
import type { Ctx } from "./Project";
import { usePageTitle } from "../../shell/title";
import { CloneMenu, EditLink, FilesSearch, RefPicker } from "./Code";
import { FilesTreeContext, opening, useTreeRows, type FilesTree } from "./filesTree";

/** A folder shows this many entries at most in the tree; past it, the search (t) finds the rest. */
const MAX = 2000;

/** Room for the tree on the left: a screen wider than a phone (styles.css: 701 px and more). */
function useWide() {
  const query = "(min-width: 701px)";
  const [wide, setWide] = useState(() => matchMedia(query).matches);
  useEffect(() => {
    const m = matchMedia(query);
    const change = () => setWide(m.matches);
    m.addEventListener("change", change);
    return () => m.removeEventListener("change", change);
  }, []);
  return wide;
}

/**
 * A folder, a file or its blame: the project's files are one tree, on the left wherever there is
 * room for it, from a folder to a file and back; a folder's view beside it stays empty until a
 * file is picked (Code.tsx, `FolderAside`). On a phone the tree is a folder's page (`FolderView`).
 * It stays mounted from one page to the next (`kind` and `refAndPath` change, it does not), so
 * the folders opened stay open.
 */
export function CodeLayout({ ctx, kind, blame, refAndPath, children }: { ctx: Ctx; kind: "tree" | "blob"; blame?: boolean; refAndPath: string; children: ReactNode }) {
  // the same request as the page's own (same key); the last answer is kept while the next one comes
  const r = useQuery({ queryKey: keys.resolve(ctx.p.id, refAndPath), queryFn: () => fetchers.resolve(ctx.p.id, refAndPath), staleTime: 5_000, placeholderData: keepPreviousData });
  const [shown, setShown] = usePref("code.filetree", true);
  const wide = useWide();
  const res = r.data;
  const folder = kind === "tree";
  usePageTitle(res && `${blame ? "Blame of " : ""}${res.path || "Files"} at ${refName(res.ref)}`);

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
  const ref = useRef<HTMLDivElement>(null);
  const navigate = useNavigate();
  const path = res.path;
  const [focus, setFocus] = useState(path);
  const { rows } = useTreeRows(ctx.p.id, res.commit, open, MAX);
  useEffect(() => setFocus(path), [res.ref, path]);
  // what is read, in view in the panel (the panel scrolls, not the page), once its folders above
  // have come: an address opened as is has them come one by one
  const shownFor = useRef<string | null>(null);
  useEffect(() => {
    const key = `${res.ref}\n${path}`;
    if (shownFor.current === key) return;
    const box = ref.current?.querySelector<HTMLElement>(".ft-items");
    const cur = box?.querySelector<HTMLElement>('[aria-current="page"]');
    if (!box || !cur) return;
    shownFor.current = key;
    if (cur.offsetTop < box.scrollTop || cur.offsetTop > box.scrollTop + box.clientHeight - 30) box.scrollTop = cur.offsetTop - box.clientHeight / 3;
  }, [res.ref, path, rows]);

  const items = () => [...(ref.current?.querySelectorAll<HTMLElement>('[role="treeitem"]') ?? [])];
  const go = (list: HTMLElement[], i: number) => {
    const t = list[Math.max(0, Math.min(list.length - 1, i))];
    if (!t) return;
    setFocus(t.dataset.path!);
    t.focus();
  };
  // j and k from anywhere on the page: down and up the tree, from what is read when the tree has
  // no focus yet; then its own keys (arrows, Enter) take over
  useShortcuts(
    {
      j: () => {
        const list = items();
        const at = list.findIndex((x) => x === document.activeElement);
        go(list, at >= 0 ? at + 1 : list.findIndex((x) => x.getAttribute("aria-current") === "page") + 1);
      },
      k: () => {
        const list = items();
        const at = list.findIndex((x) => x === document.activeElement);
        const cur = list.findIndex((x) => x.getAttribute("aria-current") === "page");
        go(list, at >= 0 ? at - 1 : cur >= 0 ? cur - 1 : 0);
      },
    },
    shown,
  );

  if (!shown)
    return (
      <div className="file-tree hidden-tree">
        <button type="button" className="icon-btn" onClick={() => setShown(true)} title="Show the files" aria-label="Show the files">
          <PanelLeftOpen size={16} />
        </button>
      </div>
    );

  // keys while focus is in it: the page's own wait
  const keys_ = (e: KeyboardEvent) => {
    const list = items();
    const at = list.findIndex((x) => x === document.activeElement);
    if (at < 0) return;
    const item = list[at];
    const p = item.dataset.path!;
    const dir = item.dataset.dir === "1";
    const handled = () => {
      e.preventDefault();
      e.stopPropagation();
    };
    if (e.key === "ArrowDown") (handled(), go(list, at + 1));
    else if (e.key === "ArrowUp") (handled(), go(list, at - 1));
    else if (e.key === "Home") (handled(), go(list, 0));
    else if (e.key === "End") (handled(), go(list, list.length - 1));
    else if (e.key === "ArrowRight" && dir) {
      handled();
      if (!open.has(p)) toggle(p);
      else go(list, at + 1);
    } else if (e.key === "ArrowLeft") {
      handled();
      if (dir && open.has(p)) toggle(p);
      else {
        const up = list.findIndex((x) => x.dataset.path === p.split("/").slice(0, -1).join("/"));
        if (up >= 0) go(list, up);
      }
    } else if (e.key === "Enter" || e.key === " ") {
      handled();
      navigate(item.dataset.to!);
    }
  };

  return (
    <nav className="file-tree" aria-label="Files" ref={ref}>
      {/* the tree's head: the branch and the search, then what changes the code or takes it; the
          view beside it has no toolbar, a folder's and a file's alike */}
      <div className="ft-head">
        <div className="ft-head-row">
          <RefPicker ctx={ctx} current={res.ref} path={path} kind={kind} />
          <FilesSearch ctx={ctx} icon />
          <button type="button" className="icon-btn" onClick={() => setShown(false)} title="Hide the files" aria-label="Hide the files">
            <PanelLeftClose size={16} />
          </button>
        </div>
        <div className="ft-actions">
          {ctx.p.can_write_repository && <EditLink ctx={ctx} gitRef={res.ref} />}
          <CloneMenu ctx={ctx} gitRef={res.ref} />
        </div>
      </div>
      <div className="ft-items" role="tree" aria-label="The project's files" onKeyDown={keys_}>
        {rows.map((r) =>
          "note" in r ? (
            <div key={`note:${r.dir}`} className="ft-row ft-note" style={{ "--depth": r.depth } as CSSProperties}>
              {r.note === "more" ? `${r.count} more: find them with t` : r.note === "error" ? "Could not be read" : "Loading…"}
            </div>
          ) : (
            <Entry key={r.e.path} ctx={ctx} gitRef={res.ref} e={r.e} depth={r.depth} open={open} toggle={toggle} current={path} focus={focus} />
          ),
        )}
      </div>
    </nav>
  );
}

function Entry({ ctx, gitRef, e, depth, open, toggle, current, focus }: { ctx: Ctx; gitRef: string; e: S["TreeEntry"]; depth: number; open: ReadonlySet<string>; toggle: (p: string) => void; current: string; focus: string }) {
  const dir = e.kind === "tree";
  const expanded = dir && open.has(e.path);
  const to = dir ? filesLink(ctx.web, gitRef, e.path) : refLink(ctx.web, "blob", gitRef, e.path);
  // what a pointer rests on comes ahead: the file (or the folder) opens on its data
  const pf = usePrefetch(e.kind === "submodule" ? null : { kind: dir ? "tree" : "blob", pid: ctx.p.id, refAndPath: `${gitRef}/${e.path}` });
  // a submodule is another repository: named, not followed
  if (e.kind === "submodule") return null;
  return (
    <div
      role="treeitem"
      aria-level={depth + 1}
      aria-expanded={dir ? expanded : undefined}
      aria-current={e.path === current ? "page" : undefined}
      aria-label={e.name}
      tabIndex={e.path === focus ? 0 : -1}
      className="ft-row"
      style={{ "--depth": depth } as CSSProperties}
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
        {dir ? <Folder size={15} className="ic-folder" aria-hidden /> : <FileText size={15} aria-hidden />}
        <span className="ellipsis">{e.name}</span>
      </Link>
    </div>
  );
}
