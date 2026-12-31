import { useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { Link, useLocation, useNavigate, useNavigationType } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, queryOptions, useAhead, useQuery, useQueryClient } from "../../api/query";
import { useWindowVirtualizer } from "@tanstack/react-virtual";
import { windowStart } from "../../shell/scroll";
import { ancestors, api, parentOf, qs, refLink, refName, type S, filesLink } from "../../api/client";
import { ago, moment, size } from "../../words";
import { Avatar, Badge, COPY_FAILED_MS, CopyField, CopyIcon, GitPerson, Q, readError, useCopy, type Copied } from "../../components/ui";
import { FilePreview } from "../../components/FilePreview";
import { Menu as BMenu } from "@base-ui/react/menu";
import { Combobox, Popover, Segmented } from "../../components/controls";
import { type Ctx } from "./Project";
import { navAttrs } from "./CodeNav";
import { BookOpen, ChevronDown, ChevronRight, Code2, Download, FileText, Folder, FolderOpen, History, KeyRound, Link2, MoreHorizontal, Search, WrapText, Pencil, Trash2 } from "lucide-react";
import { FileIcon } from "../../components/FileIcon";
import { giveAccessLink } from "../../machineAccessLink";
import { fetchers, keys, prefetch, rawQuery, usePrefetch } from "../../prefetch";
import { openPalette, useShortcuts } from "../../shell/palette";
import { usePref } from "../../shell/theme";
import { useMedia } from "../../shell/media";
import { columns, HBar, hsVar, htmlText, remeasure, useCharWidth, useHScroll, useWidth } from "../../components/hscroll";
import { Markdown, Outline } from "../../components/Markdown";
import { SignatureBadge, useSignatures } from "./Signatures";
import { EDITORS } from "./editors";
import { BlockFaces, ChipName } from "./blockMark";
import { blockTitle, blockTo, whoKnows } from "./blocks";
import { FolderCard, type About } from "./folderBlock";
import { commitPending, useFilesTree, useLastCommits, useTreeRows, type TreeRow } from "./filesTree";

/** A commit's moment (in seconds), as `ago` and `moment` read one. */
export const iso = (secs: number) => new Date(secs * 1000).toISOString();

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "code");

/** How long ago (a moment in seconds), in a few letters: "3 min", "2 d". */
function shortly(secs: number) {
  const s = Math.max(0, Date.now() / 1000 - secs);
  if (s < 60) return say("age.now");
  if (s < 3600) return say("age.minutes", { n: Math.floor(s / 60) });
  if (s < 86400) return say("age.hours", { n: Math.floor(s / 3600) });
  if (s < 86400 * 30) return say("age.days", { n: Math.floor(s / 86400) });
  if (s < 86400 * 365) return say("age.months", { n: Math.floor(s / (86400 * 30)) });
  return say("age.years", { count: Math.floor(s / (86400 * 365)) });
}

/** Resolve `<ref>/<path>` (refs may contain slashes) once per URL. `keep`: the last answer stays
 *  while the next one comes (a folder's page, which keeps its tree from one folder to the next). */
export function useResolved(ctx: Ctx, refAndPath: string, keep = false) {
  return useQuery({
    queryKey: keys.resolve(ctx.p.id, refAndPath),
    queryFn: () => fetchers.resolve(ctx.p.id, refAndPath),
    staleTime: 5_000,
    placeholderData: keep ? keepPreviousData : undefined,
  });
}

/** What looks like the start of a commit's id. */
const SHA = /^[0-9a-f]{4,64}$/i;

/** Chooses a branch or a tag, from a list that narrows as one types; or a commit typed there, or a name the
 *  list is too short to hold. `only` branches: what takes a merge request. */
export function RefField({ ctx, value, label, placeholder, only, onChange }: { ctx: Ctx; value: string; label: string; placeholder?: string; only?: "branches"; onChange: (ref: string) => void }) {
  const { t } = useTranslation("code");
  const branches = useBranches(ctx, { later: true }).data ?? [];
  const tags = useTags(ctx, { enabled: !only, later: true }).data ?? [];
  const options = [
    ...branches.map((b) => ({ value: b.name, label: b.name, group: t("branches.title") })),
    ...tags.filter((x) => !branches.some((b) => b.name === x.name)).map((x) => ({ value: x.name, label: x.name, group: t("tags.title") })),
  ];
  // what is read now, when it is neither: a commit
  if (value && !options.some((o) => o.value === value)) options.unshift({ value, label: refName(value), group: only ? t("branches.title") : t("ref.commit") });
  const full = Math.max(branches.length, tags.length) >= REFS;
  return (
    <Combobox
      className="ref-picker"
      value={value}
      onChange={onChange}
      options={options}
      label={label}
      title={value || undefined}
      placeholder={placeholder}
      filter={t(only ? "branches.name" : "ref.example")}
      typed={(q) => (!only && SHA.test(q) ? { value: q, label: q, group: t("ref.commit") } : full ? { value: q, label: q, group: t("ref.typed") } : undefined)}
    />
  );
}

/** The branch, the tag or the commit a page of the code is read at. */
export function RefPicker({ ctx, current, path, kind }: { ctx: Ctx; current: string; path: string; kind: "tree" | "blob" | "blame" | "commits" }) {
  const { t } = useTranslation("code");
  const nav = useNavigate();
  return <RefField ctx={ctx} value={current} label={t("ref.label")} onChange={(ref) => nav(refLink(ctx.web, kind, ref, path))} />;
}

/** The branches, and the tags, a picker holds: a menu of more is no use, their pages search. */
const REFS = 1000;

/** A project's branches and tags, shared by every page that offers them. `later`: what a
 *  list still closed offers, which its page does not wait for. */
export const useBranches = (ctx: Ctx, { enabled = true, later = false } = {}) =>
  useQuery({ queryKey: ["branches", ctx.p.id, ""], queryFn: () => api.get<S["BranchDto"][]>(`${ctx.base}/branches?per_page=${REFS}`), enabled, meta: { later } });
export const useTags = (ctx: Ctx, { enabled = true, later = false } = {}) =>
  useQuery({ queryKey: ["tags", ctx.p.id], queryFn: () => api.get<S["TagDto"][]>(`${ctx.base}/tags?per_page=${REFS}`), enabled, meta: { later } });

/** How many of them a page of their lists has. */
export const REFS_PER_PAGE = 100;

/** A page of the branches of that name, with their details, and of the tags. */
export const useBranchPage = (ctx: Ctx, search = "", page = 1, enabled = true) =>
  useQuery({
    queryKey: ["branches", ctx.p.id, search, "details", page],
    queryFn: () => api.get<S["BranchDto"][]>(`${ctx.base}/branches${qs({ search, per_page: REFS_PER_PAGE, page, details: true })}`),
    enabled,
    placeholderData: keepPreviousData,
  });
export const useTagPage = (ctx: Ctx, search: string, page = 1, enabled = true) =>
  useQuery({
    queryKey: ["tags", ctx.p.id, search, page],
    queryFn: () => api.get<S["TagDto"][]>(`${ctx.base}/tags${qs({ search, per_page: REFS_PER_PAGE, page })}`),
    enabled,
    placeholderData: keepPreviousData,
  });

/**
 * Where to change the code, for those who can commit to it (not a pull mirror): the web IDE, in
 * the browser, on this ref. The editors on your computer are Clone's: they clone the project.
 */
export function EditLink({ ctx, gitRef }: { ctx: Ctx; gitRef: string }) {
  const { t } = useTranslation(["code", "common"]);
  return (
    <Link className="btn" to={refLink(ctx.web, "ide", gitRef)} title={t("edit_on", { ref: refName(gitRef) })} aria-label={t("common:actions.edit")}>
      <Pencil size={14} /> <span className="repo-wide-only">{t("common:actions.edit")}</span>
    </Link>
  );
}

/** How you clone, HTTPS or SSH: chosen in Clone, kept in this browser; the editors beside the
 *  address clone over it too. */
const useCloneProtocol = () => usePref<"https" | "ssh">("clone.protocol", "https");

/** Clone: the address (HTTPS or SSH), the editors on your computer that clone it, and the
 *  archives, in one menu. */
export function CloneMenu({ ctx, gitRef, small }: { ctx: Ctx; gitRef: string; small?: boolean }) {
  const { t } = useTranslation("code");
  const [proto, setProto] = useCloneProtocol();
  const url = proto === "https" ? ctx.p.http_url : ctx.p.ssh_url;
  return (
    <Popover
      label={t("clone.title")}
      trigger={
        <button className={`btn primary${small ? " small" : ""}`}>
          <Code2 size={14} /> {t("clone.title")} <ChevronDown size={14} />
        </button>
      }
    >
      <div className="clone-menu">
        <div className="row" style={{ justifyContent: "space-between" }}>
          <strong>{t("clone.title")}</strong>
          <Segmented
            label={t("clone.protocol")}
            value={proto}
            onChange={setProto}
            options={[
              { value: "https", label: "HTTPS" }, // not words: its name
              { value: "ssh", label: "SSH" }, // not words: its name
            ]}
          />
        </div>
        <CopyField value={url} />
        {/* the editors on your computer: each clones the address above */}
        <div className="clone-editors">
          <span className="muted small">{t("clone.editors")}</span>
          <div className="clone-editor-grid">
            {EDITORS.map((e) => (
              <a key={e.name} className="btn small" href={e.link(url)}>
                <svg viewBox="0 0 24 24" width={13} height={13} fill="currentColor" aria-hidden="true">
                  <path d={e.logo} />
                </svg>
                {e.name}
              </a>
            ))}
          </div>
        </div>
        {ctx.p.can_admin && !ctx.p.archived && (
          <div className="clone-row">
            <span className="muted small">{t("clone.server")}</span>
            <Link className="btn small" to={giveAccessLink(ctx.web, "pull_code")}>
              <KeyRound size={13} /> {t("clone.give")}
            </Link>
          </div>
        )}
        <div className="clone-row">
          <span className="muted small">{t("clone.download", { ref: refName(gitRef) })}</span>
          <a className="btn small" href={`/api/v1${ctx.base}/archive${qs({ ref: gitRef, format: "zip" })}`}>
            {/* // not words: a format's name */}
            <Download size={13} /> zip
          </a>
          <a className="btn small" href={`/api/v1${ctx.base}/archive${qs({ ref: gitRef, format: "tar.gz" })}`}>
            {/* // not words: a format's name */}
            <Download size={13} /> tar.gz
          </a>
        </div>
      </div>
    </Popover>
  );
}

/** The block a path is in, by the default branch's map, whatever the ref browsed. */
const blockOf = (ctx: Ctx, path: string) =>
  queryOptions({ queryKey: ["path-block", ctx.p.id, path], queryFn: () => api.get<S["PathBlock"]>(`${ctx.base}/map/block${qs({ path })}`), staleTime: 60_000 });

/** The Smart View's block a file or folder is in, and who to ask about it: to its details. */
function BlockChip({ ctx, path }: { ctx: Ctx; path: string }) {
  const { t } = useTranslation("code");
  const q = useQuery(blockOf(ctx, path));
  const b = q.data?.block;
  if (!b) return null;
  const [who, other] = whoKnows(b, 2);
  const block = b.description ? t("block.in_described", { name: blockTitle(b), description: b.description }) : t("block.in", { name: blockTitle(b) });
  const ask = who && (other ? t("block.ask_two", { who, other }) : t("block.ask", { who }));
  return (
    <Link
      className="block-chip"
      to={blockTo(ctx.web, b.id)}
      title={ask ? `${block}. ${ask}` : block}
    >
      <ChipName b={b} />
      <BlockFaces b={b} max={2} links={false} />
    </Link>
  );
}

export function PathCrumbs({ ctx, gitRef, path }: { ctx: Ctx; gitRef: string; path: string }) {
  const { t } = useTranslation("code");
  const parts = path ? path.split("/") : [];
  // on a phone, the last two names on one line, after "…": the folder above them
  const far = Math.max(0, parts.length - 2);
  const above = parts.slice(0, far).join("/");
  return (
    <div className="crumbs" style={{ margin: 0 }}>
      {far > 0 && (
        <Link className="crumb-more" to={filesLink(ctx.web, gitRef, above)} title={above} aria-label={t("up_to", { path: above })}>
          …
        </Link>
      )}
      <Link to={filesLink(ctx.web, gitRef)} className={far > 0 ? "crumb-far" : undefined}>
        <strong>{ctx.p.path}</strong>
      </Link>
      {parts.map((part, i) => (
        <span key={i} className={`row${i < far ? " crumb-far" : ""}`} style={{ gap: 4 }}>
          <span className="sep">/</span>
          {i === parts.length - 1 ? <strong>{part}</strong> : <Link to={filesLink(ctx.web, gitRef, parts.slice(0, i + 1).join("/"))}>{part}</Link>}
        </span>
      ))}
    </div>
  );
}


function TreeLink({ ctx, e, gitRef, selected }: { ctx: Ctx; e: S["TreeEntry"]; gitRef: string; selected: boolean }) {
  const kind = e.kind === "tree" ? "tree" : "blob";
  const pf = usePrefetch({ kind, pid: ctx.p.id, refAndPath: `${gitRef}/${e.path}` });
  return (
    <Link to={refLink(ctx.web, kind, gitRef, e.path)} className="tree-name ellipsis" data-selected={selected || undefined} {...pf}>
      {e.name}
    </Link>
  );
}

/** When something last changed: in words, and in a few letters on a phone (styles.css). */
function Age({ at, className = "tree-time" }: { at: number; className?: string }) {
  useTranslation("code"); // again as the language changes
  return (
    <span className={className} title={moment(iso(at))}>
      <span className="age-long">{ago(iso(at))}</span>
      <span className="age-short">{shortly(at)}</span>
    </span>
  );
}

/** What last changed a tree entry: its subject, who made it, and when. */
function EntryCommit({ ctx, c, loading }: { ctx: Ctx; c?: S["CommitInfo"] | null; loading: boolean }) {
  if (!c)
    return (
      <>
        <span className="tree-msg">{loading && <span className="skeleton" style={{ width: "40%" }} />}</span>
        <span className="tree-who" />
        <span className="tree-time">{loading && <span className="skeleton" style={{ width: 56 }} />}</span>
      </>
    );
  return (
    <>
      <Link to={`${ctx.web}/-/commit/${c.id}`} className="tree-msg ellipsis" title={c.subject} tabIndex={-1}>
        {c.subject}
      </Link>
      <span className="tree-who">
        <Avatar name={c.author.name} username={c.author.username} title={c.author.name} />
      </span>
      <Age at={c.committer.time} />
    </>
  );
}

/** The branch's last commit, at the head of its tree: who, what, its signature, its sha, when. */
function LastCommitBar({ ctx, c }: { ctx: Ctx; c: S["CommitInfo"] }) {
  useTranslation(); // `ago`, again as the language changes
  const signature = useSignatures(ctx, [c.id])[c.id];
  return (
    <div className="item last-commit">
      <Avatar name={c.author.name} username={c.author.username} />
      {/* on a phone the face says who (the commit, the rest): the message has the room */}
      <strong className="nowrap hide-narrow">
        <GitPerson p={c.author} />
      </strong>
      <Link to={`${ctx.web}/-/commit/${c.id}`} className="muted grow ellipsis" title={c.subject}>
        {c.subject}
      </Link>
      {/* on a phone the row has no room for it: the commit page shows it */}
      <SignatureBadge v={signature} className="hide-narrow" />
      <Link to={`${ctx.web}/-/commit/${c.id}`} className="sha">
        {c.id.slice(0, 8)}
      </Link>
      <span className="faint small nowrap hide-narrow">{ago(iso(c.committer.time))}</span>
    </div>
  );
}

/**
 * This project's one search, beside its files: a file by its name (at the branch shown), or the
 * code (the default branch's), in the folder shown or the whole project. It opens the file finder,
 * as `t` does, which offers both; the top bar's search goes everywhere.
 */
export function FilesSearch({ ctx, icon }: { ctx: Ctx; icon?: boolean }) {
  const { t } = useTranslation("code");
  return (
    <button
      type="button"
      className={`files-search${icon ? " icon" : ""}`}
      onClick={() => openPalette("files")}
      title={t("search.hint")}
      aria-label={t("search.label", { name: ctx.p.name })}
      aria-keyshortcuts="t"
    >
      <Search size={14} aria-hidden />
      <span className="files-search-label ellipsis">{t("search.text", { name: ctx.p.name })}</span>
      <kbd aria-hidden>t</kbd>
    </button>
  );
}

/** The height a sticky bar covers at the top (the top bar, and the files' toolbar while it sticks)
 *  and the phone's bottom bar at the bottom: a row under either is out of view. */
function covered(bar: HTMLElement | null) {
  const topbar = document.querySelector(".topbar")?.getBoundingClientRect().bottom ?? 0;
  const sticks = bar && getComputedStyle(bar).position === "sticky" ? bar.offsetHeight : 0;
  // the phone's bar is in the page on a wide screen too, hidden: it covers nothing there
  const bottomBar = document.querySelector(".bottom-bar")?.getBoundingClientRect();
  return { top: Math.max(0, topbar) + sticks, bottom: bottomBar && bottomBar.height > 0 ? Math.max(0, innerHeight - bottomBar.top) : 0 };
}

/**
 * The bar above the view beside the tree. On a folder: its name and History, then Edit and
 * Clone; where the tree is folded away (or on a phone, for a file), its head comes here too: the
 * branch and the search. Never a path above a file: the tree says where it is.
 */
function FilesBar({ ctx, res, kind }: { ctx: Ctx; res: S["RefResolved"]; kind: "tree" | "blob" | "blame" }) {
  const { t } = useTranslation("code");
  const { panel } = useFilesTree();
  const folder = kind === "tree";
  return (
    <div className="repo-toolbar files-band">
      {!panel && <RefPicker ctx={ctx} current={res.ref} path={res.path} kind={kind} />}
      {folder && res.path && (
        <span className="files-band-folder">
          <FolderOpen size={15} aria-hidden />
          <strong className="ellipsis">{res.path.split("/").pop()}</strong>
          <Link className="history-link" to={refLink(ctx.web, "commits", res.ref, res.path)} title={t("history_of", { path: res.path })}>
            <History size={14} /> {t("history")}
          </Link>
        </span>
      )}
      <div className="spacer" />
      {!panel && <FilesSearch ctx={ctx} icon />}
      {folder && ctx.p.can_write_repository && <EditLink ctx={ctx} gitRef={res.ref} />}
      {folder && <CloneMenu ctx={ctx} gitRef={res.ref} />}
    </div>
  );
}

/**
 * A folder, or a ref's root (the Files page), beside the tree: the tree says what it holds, and
 * the view what part of the project it is (`about`, its block of the Smart View), else nothing
 * until a file is picked; the bar above has the folder's History, Edit and Clone.
 */
export function FolderAside({ ctx, res, about }: { ctx: Ctx; res: S["RefResolved"]; about?: About }) {
  const { t } = useTranslation("code");
  const { panel, unfold } = useFilesTree();
  const block = res.path ? about?.block : undefined;
  return (
    <>
      <FilesBar ctx={ctx} res={res} kind="tree" />
      {/* what fails is the default branch's: not said of another */}
      {about && block && <FolderCard web={ctx.web} about={{ ...about, block, broken: res.ref === ctx.p.default_branch ? about.broken : null }} />}
      {(!block || !panel) && (
        <div className="card files-pick">
          <FolderOpen size={22} aria-hidden />
          {panel ? (
            <p>
              <Trans t={t} i18nKey="pick" components={{ kbd: <kbd /> }} />
            </p>
          ) : (
            <p>
              <Trans t={t} i18nKey="folded" components={{ show: <button type="button" className="link-btn" onClick={unfold} />, kbd: <kbd /> }} />
            </p>
          )}
        </div>
      )}
    </>
  );
}

/**
 * On a phone, a folder or a ref's root (the Files page): the project's files are one tree, and
 * here it is the page, each entry with what last changed it and when; a folder opens in place by
 * its arrow, and its name opens its page (its address, its History, its README). On a folder's
 * page its folders above are open and the page goes down to it. `settled`: `res` is the
 * address's own, not the last one kept while it comes.
 */
export function FolderView({ ctx, res, settled }: { ctx: Ctx; res: S["RefResolved"]; settled: boolean }) {
  const { t } = useTranslation("code");
  const { open, toggle } = useFilesTree();
  const { rows, root, dirs } = useTreeRows(ctx.p.id, res.commit, open);
  const last = useLastCommits(ctx.base, ctx.p.id, res.commit, dirs);
  // a folder's README, under its tree; the root's is the project's Overview's
  const readme = useReadme(ctx, res.path ? res : undefined);
  const barRef = useRef<HTMLDivElement>(null);
  const rowsRef = useRef<HTMLDivElement>(null);
  const navigate = useNavigate();
  const qc = useQueryClient();
  // one height for every row (styles.css), so where a row is can be counted
  const rowH = matchMedia("(pointer: coarse)").matches ? 36 : 30;
  const virtual = rows.length > 300;
  const rowsTop = () => (rowsRef.current ? rowsRef.current.getBoundingClientRect().top + window.scrollY : 0);
  const v = useWindowVirtualizer({ initialOffset: windowStart, count: rows.length, estimateSize: () => rowH, overscan: 20, scrollMargin: rowsRef.current ? rowsTop() : 0 });

  // the entry selected (j, k), kept by its path: opening a folder above it does not move it
  const [selPath, setSelPath] = useState<string | null>(null);
  useEffect(() => setSelPath(null), [res.commit, res.path]);
  const at = (i: number) => {
    const r = rows[i];
    return r && "e" in r ? r : undefined;
  };
  const indexOf = (path: string) => rows.findIndex((r) => "e" in r && r.e.path === path);
  const sel = selPath === null ? -1 : indexOf(selPath);
  // the entry the keyboard rests on comes ahead, as a pointer resting on a name does
  const selKind = at(sel)?.e.kind;
  useEffect(() => {
    if (!selPath || !selKind || selKind === "submodule") return;
    const wait = setTimeout(() => prefetch(qc, { kind: selKind === "tree" ? "tree" : "blob", pid: ctx.p.id, refAndPath: `${res.ref}/${selPath}` }), 120);
    return () => clearTimeout(wait);
  }, [selPath, selKind, qc, ctx.p.id, res.ref]);

  /** Brings row `i` into view when it is not: the least scroll, or with `top`, at the top under
   *  the toolbar, its folders above with it when they fit in the upper half. */
  const reveal = (i: number, top = false) => {
    const c = covered(barRef.current);
    const y = rowsTop() + i * rowH;
    const from = window.scrollY + c.top;
    const to = window.scrollY + innerHeight - c.bottom;
    if (y >= from && y + rowH <= to) return;
    let first = i;
    if (top) {
      const room = (innerHeight - c.top - c.bottom) / 2;
      const r = at(i);
      for (const p of r ? ancestors(r.e.path) : []) {
        const k = indexOf(p);
        if (k >= 0 && (i - k) * rowH <= room) {
          first = k;
          break;
        }
      }
    }
    window.scrollTo(0, top || y < from ? rowsTop() + first * rowH - c.top : y + rowH - innerHeight + c.bottom);
  };
  const select = (i: number) => {
    const r = at(i);
    if (!r) return;
    setSelPath(r.e.path);
    reveal(i);
  };
  const move = (d: number) => {
    let i = sel < 0 ? (d > 0 ? -1 : rows.length) : sel;
    do i += d;
    while (i >= 0 && i < rows.length && !at(i));
    if (at(i)) select(i);
  };
  useShortcuts({
    j: () => move(1),
    k: () => move(-1),
    ArrowDown: () => (sel >= 0 ? move(1) : false),
    ArrowUp: () => (sel >= 0 ? move(-1) : false),
    // a folder opens and closes in place; on a file, or a closed one, ← goes to its folder
    ArrowRight: () => {
      const r = at(sel);
      if (!r || r.e.kind !== "tree") return false;
      if (!open.has(r.e.path)) toggle(r.e.path);
      else move(1);
    },
    ArrowLeft: () => {
      const r = at(sel);
      if (!r) return false;
      if (r.e.kind === "tree" && open.has(r.e.path)) toggle(r.e.path);
      else select(indexOf(parentOf(r.e.path)));
    },
    Enter: () => {
      const r = at(sel);
      if (!r || r.e.kind === "submodule") return false;
      navigate(r.e.kind === "tree" ? filesLink(ctx.web, res.ref, r.e.path) : refLink(ctx.web, "blob", res.ref, r.e.path));
    },
  });

  // arriving on a folder: the page goes down to it once its folders above have come, unless it
  // is in view already (its name clicked); back and forward keep the browser's place
  const loc = useLocation();
  const how = useNavigationType();
  const landed = useRef<string | null>(null);
  useEffect(() => {
    if (!settled || landed.current === loc.key) return;
    const first = landed.current === null;
    const land = () => void (landed.current = loc.key);
    if (!first && how === "POP") return land();
    if (!res.path) {
      land();
      if (!first) window.scrollTo(0, 0);
      return;
    }
    const i = indexOf(res.path);
    if (i < 0) return;
    // and its own entries, or the page is not long enough yet to go down to it
    const next = rows[i + 1];
    if (next && "note" in next && next.note === "loading" && next.dir === res.path) return;
    reveal(i, true);
    land();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settled, loc.key, rows, res.path]);

  const row = (r: TreeRow, i: number, style?: CSSProperties) => {
    if ("note" in r)
      return (
        <div key={`note:${r.dir}`} className="tree-row tree-note" style={{ ...style, "--depth": r.depth } as CSSProperties}>
          {r.depth > 0 && <span className="tree-indent" aria-hidden />}
          <span className="tree-chev" aria-hidden />
          {r.note === "error" ? <span className="faint">{t("folder_failed")}</span> : <span className="skeleton" style={{ width: 160 }} />}
        </div>
      );
    const { e, depth } = r;
    const dir = e.kind === "tree";
    const expanded = dir && open.has(e.path);
    return (
      <div
        key={e.path}
        className={`tree-row${i === sel ? " selected" : ""}`}
        style={{ ...style, "--depth": depth } as CSSProperties}
        data-row={i}
        aria-current={e.path === res.path ? "page" : undefined}
        onMouseDown={() => setSelPath(e.path)}
      >
        {depth > 0 && <span className="tree-indent" aria-hidden />}
        {dir ? (
          // in place, without a page: the keyboard has → and ← on a selected folder
          <button
            type="button"
            className="tree-chev"
            tabIndex={-1}
            aria-expanded={expanded}
            aria-label={t(expanded ? "collapse" : "expand", { name: e.name })}
            // a toggle, not a pick: the row is not selected by it
            onMouseDown={(ev) => ev.stopPropagation()}
            onClick={() => toggle(e.path)}
          >
            {expanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
          </button>
        ) : (
          <span className="tree-chev" aria-hidden />
        )}
        <span className="icon">{e.kind === "tree" ? <Folder size={16} className="ic-folder" /> : <FileIcon name={e.name} kind={e.kind} size={16} />}</span>
        {e.kind === "submodule" ? <span className="tree-name">{e.name}</span> : <TreeLink ctx={ctx} e={e} gitRef={res.ref} selected={i === sel} />}
        <EntryCommit ctx={ctx} c={last.commits.get(e.path)} loading={commitPending(last, e.path)} />
      </div>
    );
  };

  return (
    <>
      <div className="repo-toolbar files-bar" ref={barRef}>
        <RefPicker ctx={ctx} current={res.ref} path={res.path} kind="tree" />
        {res.path && (
          <div className="repo-where">
            <PathCrumbs ctx={ctx} gitRef={res.ref} path={res.path} />
            {/* a folder's History, once; the root's is Commits, in the menu */}
            <Link className="history-link" to={refLink(ctx.web, "commits", res.ref, res.path)}>
              <History size={14} /> {t("history")}
            </Link>
            <BlockChip ctx={ctx} path={res.path} />
          </div>
        )}
        <div className="spacer" />
        <FilesSearch ctx={ctx} />
        {ctx.p.can_write_repository && <EditLink ctx={ctx} gitRef={res.ref} />}
        <CloneMenu ctx={ctx} gitRef={res.ref} />
      </div>
      <div className="list file-table files-tree">
        {root.data?.last_commit && <LastCommitBar ctx={ctx} c={root.data.last_commit} />}
        <div ref={rowsRef} className="tree-rows" style={virtual ? { height: v.getTotalSize(), position: "relative" } : undefined}>
          {virtual
            ? v.getVirtualItems().map((vi) => row(rows[vi.index], vi.index, { position: "absolute", top: 0, left: 0, right: 0, transform: `translateY(${vi.start - v.options.scrollMargin}px)` }))
            : rows.map((r, i) => row(r, i))}
        </div>
      </div>
      {readme.data && <ReadmeCard ctx={ctx} gitRef={res.ref} readme={readme.data} />}
    </>
  );
}

/** The entries at a ref's root, which the file list reads too (same keys): one request. */
export function useRootEntries(projectId: number, ref: string) {
  const resolved = useQuery({ queryKey: keys.resolve(projectId, ref), queryFn: () => fetchers.resolve(projectId, ref), staleTime: 5_000 });
  // by the ref's name, with the resolve rather than after it: asked after, it waited for the
  // answer and for a render behind all else the page asks (the Overview: 10 ms and more)
  const root = useQuery({ queryKey: keys.rootAt(projectId, ref), queryFn: () => fetchers.tree(projectId, ref, ""), staleTime: 5_000 });
  return { resolved, root };
}

/** A ref's README at its root, asked by the ref's name with its listing (`useRootEntries`). */
export const useRootReadme = (projectId: number, ref: string) =>
  useQuery({ queryKey: keys.readmeAt(projectId, ref), queryFn: () => fetchers.readme(projectId, ref, ""), staleTime: 5_000 });

/** A folder's README (`res`: the folder, resolved), asked with its listing. */
export const useReadme = (ctx: Ctx, res: S["RefResolved"] | undefined) =>
  useQuery({
    queryKey: ["readme", ctx.p.id, res?.commit, res?.path, res?.ref],
    queryFn: () => fetchers.readme(ctx.p.id, res!.ref, res!.path),
    enabled: !!res,
  });

/** A README as a card: under a folder's files, and on the project's Overview. */
export function ReadmeCard({ ctx, gitRef, readme }: { ctx: Ctx; gitRef: string; readme: S["ReadmeResponse"] }) {
  const { t } = useTranslation("code");
  return (
    <div className="card readme" id="readme">
      <div className="card-head">
        <BookOpen size={15} className="muted" />
        <strong>{readme.path.split("/").pop()}</strong>
        <div className="spacer" />
        <Outline html={readme.html} />
        {ctx.p.can_write_repository && (
          <Link className="icon-btn small-icon" to={refLink(ctx.web, "ide", gitRef, readme.path)} title={t("edit_in_ide")} aria-label={t("edit_in_ide")}>
            <Pencil size={16} />
          </Link>
        )}
      </div>
      <Markdown className="card-body markdown" html={readme.html} />
    </div>
  );
}

/** `#L12` or `#L12-20` → [12, 20]. */
export function parseLineHash(hash: string): [number, number] | null {
  const m = hash.match(/^#L(\d+)(?:-L?(\d+))?$/);
  if (!m) return null;
  const a = Number(m[1]);
  const b = m[2] ? Number(m[2]) : a;
  return [Math.min(a, b), Math.max(a, b)];
}

/**
 * Lines of highlighted HTML, virtualized when long. `#L12` highlights a line,
 * `#L12-20` a range (drag over line numbers, or shift-click a second one).
 */
export function CodeLines({
  lines,
  gutter,
  gutterWidth = 0,
  wrap = false,
  nav,
}: {
  lines: string[];
  gutter?: (i: number) => React.ReactNode;
  gutterWidth?: number;
  wrap?: boolean;
  /** Names lead to their definitions (`CodeNav`): the file, the commit it is shown at, and the
   *  ref its links name (a branch stays one). */
  nav?: { commit: string; ref: string; path: string };
}) {
  const loc = useLocation();
  const navigate = useNavigate();
  const range = parseLineHash(loc.hash);
  const target = range?.[0] ?? 0;
  const ref = useRef<HTMLDivElement>(null);
  const width = useWidth(ref);
  const ch = useCharWidth();
  const virtual = lines.length > 400;
  // 56px of line numbers, then the code with 24px of padding on the right
  const codePx = Math.max(0, width - 56 - gutterWidth);
  const perRow = Math.max(8, Math.floor((codePx - 24) / ch));
  const lens = useMemo(() => lines.map((l) => columns(htmlText(l))), [lines]);
  const v = useWindowVirtualizer({
    initialOffset: windowStart,
    count: lines.length,
    estimateSize: (i) => (wrap ? 20 * Math.max(1, Math.ceil(lens[i] / perRow)) : 20),
    overscan: 40,
    scrollMargin: ref.current?.offsetTop ?? 0,
  });
  useEffect(() => remeasure(v, ref.current), [wrap, perRow]);
  const widest = useMemo(() => lens.reduce((a, b) => Math.max(a, b), 0), [lens]);
  const scope = useRef<HTMLDivElement>(null);
  const hs = useHScroll(scope, [wrap || width === 0 ? 0 : widest * ch + 24 - codePx]);
  const scrolled = useRef<string | null>(null);
  useEffect(() => {
    // scroll on arrival, not on every range tweak made by clicking
    if (!target || scrolled.current === loc.key) return;
    scrolled.current = loc.key;
    if (virtual) v.scrollToIndex(target - 1, { align: "center" });
    else document.getElementById(`L${target}`)?.scrollIntoView({ block: "center" });
  }, [target, lines.length, loc.key]);
  const select = (a: number, b: number) => {
    scrolled.current = "click";
    const hash = a === b ? `#L${a}` : `#L${Math.min(a, b)}-${Math.max(a, b)}`;
    if (hash !== loc.hash) navigate({ hash }, { replace: true, preventScrollReset: true });
  };
  const click = (e: React.MouseEvent, n: number) => {
    e.preventDefault();
    select(e.shiftKey && range ? range[0] : n, n);
  };
  // drag over line numbers to select a range
  const anchor = useRef<number | null>(null);
  useEffect(() => {
    const up = () => (anchor.current = null);
    window.addEventListener("mouseup", up);
    return () => window.removeEventListener("mouseup", up);
  }, []);
  const down = (e: React.MouseEvent, n: number) => {
    if (e.button !== 0 || e.shiftKey) return;
    e.preventDefault(); // no text selection while dragging
    anchor.current = n;
    select(n, n);
  };
  const enter = (n: number) => anchor.current != null && select(anchor.current, n);
  const line = (i: number, style?: React.CSSProperties, measure?: (el: Element | null) => void) => {
    const inRange = range && i + 1 >= range[0] && i + 1 <= range[1];
    // how far it is indented: wrapped, it goes on under its own code (styles.css)
    const indent = wrap ? columns(/^[\t ]*/.exec(htmlText(lines[i]))![0]) : 0;
    return (
      <div key={i} id={`L${i + 1}`} data-index={i} ref={measure} className={`code-line ${inRange ? "target" : ""}`} style={style} onMouseEnter={() => enter(i + 1)}>
        {gutter?.(i)}
        <span className="ln">
          <a href={`#L${i + 1}`} onClick={(e) => click(e, i + 1)} onMouseDown={(e) => down(e, i + 1)}>
            {i + 1}
          </a>
        </span>
        <span className="src">
          <span
            className="hs-x"
            style={indent ? ({ "--indent": indent } as CSSProperties) : undefined}
            {...(nav ? navAttrs(nav.commit, nav.path, i + 1, nav.ref) : {})}
            dangerouslySetInnerHTML={{ __html: lines[i] || " " }}
          />
        </span>
      </div>
    );
  };
  return (
    <div ref={scope}>
      <div className={`code ${wrap ? "code-wrap" : ""}`} ref={ref} data-hg={0} style={hsVar(0)}>
        {virtual ? (
          <div style={{ height: v.getTotalSize(), position: "relative" }}>
            {v.getVirtualItems().map((vi) =>
              line(vi.index, { position: "absolute", top: 0, left: 0, right: 0, transform: `translateY(${vi.start - v.options.scrollMargin}px)` }, wrap ? v.measureElement : undefined),
            )}
          </div>
        ) : (
          lines.map((_, i) => line(i))
        )}
      </div>
      <HBar ctl={hs} g={0} view={codePx} />
    </div>
  );
}

/** A file at `/-/blob/…`, and its blame at `/-/blame/…`: one page, Blame chosen in its head. The
 *  router keeps it mounted from one to the other, so the head stays as it is. */
export function Blob({ ctx, refAndPath, blame = false }: { ctx: Ctx; refAndPath: string; blame?: boolean }) {
  const r = useResolved(ctx, refAndPath);
  return <Q q={r}>{(res) => <BlobView ctx={ctx} res={res} blame={blame} />}</Q>;
}

/** A file's last commit, in its card under its head: who, what, its signature, its sha and when
 *  (on a phone who and when, then what). Its History is the head's. */
function FileCommit({ ctx, c }: { ctx: Ctx; c: S["CommitInfo"] }) {
  useTranslation(); // `ago`, again as the language changes
  const signature = useSignatures(ctx, [c.id])[c.id];
  return (
    <div className="blob-commit">
      <Avatar name={c.author.name} username={c.author.username} />
      <strong className="nowrap">
        <GitPerson p={c.author} />
      </strong>
      <Link to={`${ctx.web}/-/commit/${c.id}`} className="blob-commit-msg ellipsis" title={c.subject}>
        {c.subject}
      </Link>
      <SignatureBadge v={signature} className="blob-commit-far" />
      <Link to={`${ctx.web}/-/commit/${c.id}`} className="sha blob-commit-far">
        {c.id.slice(0, 8)}
      </Link>
      <span className="blob-commit-when faint small nowrap" title={moment(iso(c.committer.time))}>
        {ago(iso(c.committer.time))}
      </span>
    </div>
  );
}

const blameOf = (ctx: Ctx, res: S["RefResolved"]) =>
  queryOptions({
    queryKey: ["blame", ctx.p.id, res.commit, res.path],
    queryFn: () => api.get<S["BlameResponse"]>(`${ctx.base}/blame${qs({ ref: res.commit, path: res.path })}`),
  });

/** Who last changed each run of lines, when and why, in a margin beside them (a phone: who and
 *  when). The file's own lines hold the place while it comes, its margin empty. */
function BlameLines({ ctx, res, lines, wrap }: { ctx: Ctx; res: S["RefResolved"]; lines: string[]; wrap: boolean }) {
  useTranslation("code"); // `shortly`, again as the language changes
  const q = useQuery(blameOf(ctx, res));
  // a narrow card (a phone, or beside the tree on a small screen): who and when, not why
  const box = useRef<HTMLDivElement>(null);
  const cardWidth = useWidth(box);
  const narrow = cardWidth > 0 && cardWidth < 640;
  // which hunk starts at each line
  const starts = useMemo(() => new Map((q.data?.hunks ?? []).map((h) => [h.start_line - 1, h])), [q.data]);
  if (readError(q)) return <Q q={q}>{() => null}</Q>;
  const width = narrow ? 64 : 250;
  return (
    <div ref={box}>
    <CodeLines
      lines={q.data?.lines ?? lines}
      wrap={wrap}
      nav={{ commit: res.commit, ref: res.ref, path: res.path }}
      gutterWidth={width}
      gutter={(i) => {
        const h = starts.get(i);
        return (
          <span className={`blame-gut${h ? " start" : ""}`} style={{ width }}>
            {h && (
              <>
                <Avatar name={h.commit.author_name} title={h.commit.author_name} />
                <span className="blame-when" title={moment(iso(h.commit.committed_at))}>
                  {shortly(h.commit.committed_at)}
                </span>
                <Link to={`${ctx.web}/-/commit/${h.commit.id}`} className="blame-sub ellipsis" title={`${h.commit.subject} · ${h.commit.author_name}`}>
                  {h.commit.subject}
                </Link>
              </>
            )}
          </span>
        );
      }}
    />
    </div>
  );
}

/** A phone's ⋯ in a file's head: what its icons do on a wider screen. A copy says so in its
 *  entry, the green check, then the menu closes. `history`: Raw and History are in it too (a
 *  phone's head with three views has no room for their buttons). */
function BlobMore({ ctx, res, name, text, raw, history, onCopy, onOpen, copied, onCopyLink, linkCopied }: { ctx: Ctx; res: S["RefResolved"]; name: string; text: boolean; raw: string; history?: string; onCopy: () => Promise<boolean>; onOpen: () => void; copied: Copied; onCopyLink: () => Promise<boolean>; linkCopied: Copied }) {
  const { t } = useTranslation("code");
  const [open, setOpen] = useState(false);
  // a refused copy's cross stays longer
  const thenClose = (p: Promise<boolean>) => p.then((ok) => window.setTimeout(() => setOpen(false), ok ? 900 : COPY_FAILED_MS));
  return (
    <BMenu.Root
      open={open}
      onOpenChange={(o) => {
        setOpen(o);
        // the text its copy takes: none for a file it does not copy (a picture, a big one)
        if (o && text) onOpen();
      }}
      modal={false}
    >
      <BMenu.Trigger className="icon-btn blob-more" title={t("file.more")} aria-label={t("file.more_label")}>
        <MoreHorizontal size={16} />
      </BMenu.Trigger>
      <BMenu.Portal>
        <BMenu.Positioner className="positioner" align="end" sideOffset={6}>
          <BMenu.Popup className="dropdown">
            {history && (
              <>
                <BMenu.LinkItem className="dropdown-item" closeOnClick render={<a href={raw} />}>
                  <FileText size={14} aria-hidden /> {t("file.raw")}
                </BMenu.LinkItem>
                <BMenu.LinkItem className="dropdown-item" closeOnClick render={<Link to={history} />}>
                  <History size={14} aria-hidden /> {t("history")}
                </BMenu.LinkItem>
                <BMenu.Separator className="dropdown-sep" />
              </>
            )}
            {ctx.p.can_write_repository && text && (
              <BMenu.LinkItem className="dropdown-item" closeOnClick render={<Link to={refLink(ctx.web, "ide", res.ref, res.path)} />}>
                <Pencil size={14} aria-hidden /> {t("edit_in_ide")}
              </BMenu.LinkItem>
            )}
            {text && (
              <BMenu.Item className="dropdown-item" closeOnClick={false} onClick={() => thenClose(onCopy())}>
                <CopyIcon copied={copied} size={14} /> {t("file.copy")}
              </BMenu.Item>
            )}
            <BMenu.Item className="dropdown-item" closeOnClick={false} onClick={() => thenClose(onCopyLink())}>
              <CopyIcon copied={linkCopied} size={14} icon={Link2} /> {t("file.copy_link")}
            </BMenu.Item>
            <BMenu.LinkItem className="dropdown-item" closeOnClick render={<a href={raw} download={name} />}>
              <Download size={14} aria-hidden /> {t("file.download")}
            </BMenu.LinkItem>
            {ctx.p.can_write_repository && (
              <>
                <BMenu.Separator className="dropdown-sep" />
                <BMenu.LinkItem className="dropdown-item danger" closeOnClick render={<Link to={refLink(ctx.web, "delete", res.ref, res.path)} />}>
                  <Trash2 size={14} aria-hidden /> {t("file.delete")}
                </BMenu.LinkItem>
              </>
            )}
          </BMenu.Popup>
        </BMenu.Positioner>
      </BMenu.Portal>
    </BMenu.Root>
  );
}

type View = "preview" | "code" | "blame";

function BlobView({ ctx, res, blame }: { ctx: Ctx; res: S["RefResolved"]; blame: boolean }) {
  const { t } = useTranslation("code");
  const { panel } = useFilesTree();
  const navigate = useNavigate();
  const loc = useLocation();
  const qc = useQueryClient();
  const b = useQuery({
    queryKey: keys.blob(ctx.p.id, res.commit, res.path, res.ref),
    queryFn: () => fetchers.blob(ctx.p.id, res.ref, res.path),
  });
  const last = useQuery({
    queryKey: ["commits", ctx.p.id, res.commit, res.path, "last"],
    queryFn: () => api.get<S["CommitInfo"][]>(`${ctx.base}/commits${qs({ ref: res.commit, path: res.path, per_page: 1 })}`),
    staleTime: Infinity,
  });
  useAhead(blockOf(ctx, res.path), blame && blameOf(ctx, res));
  // a link to lines shows them: a Markdown file's are in its code
  const [view, setView] = useState<"preview" | "code">(() => (parseLineHash(loc.hash) ? "code" : "preview"));
  const [wrap, setWrap] = usePref("code.wrap", true);
  // a phone: a head with three views has Raw and History under ⋯ (styles.css, at 600 px)
  const phone = useMedia("(max-width: 600px)");
  const [copied, copyFile] = useCopy(1500);
  const [pathCopied, copyPath] = useCopy(1500);
  const [linkCopied, copyLink] = useCopy(1500);
  const raw = refLink(ctx.web, "raw", res.ref, res.path);
  // a link that keeps showing this, whatever the branch becomes: this commit, and the lines picked
  const permalink = () => `${location.origin}${refLink(ctx.web, "blob", res.commit, res.path)}${/^#L\d/.test(location.hash) ? location.hash : ""}`;
  // the file's text at this commit, fetched once (from a hover or the focus on its copy button,
  // the menu holding it opening, or its table shown): a browser lets a page copy only just after
  // the click, so the copy itself waits on nothing
  const fileText = rawQuery(ctx.p.id, res.commit, res.path);
  const prefetchRaw = () => void qc.prefetchQuery(fileText);
  const copy = () => copyFile(() => qc.fetchQuery(fileText));
  const lastCommit = last.data?.[0];
  // Code and Blame are one page at two addresses; the lines picked stay picked
  const show = (v: View) => {
    const lines = /^#L\d/.test(loc.hash) ? loc.hash : "";
    if (v === "blame") navigate(refLink(ctx.web, "blame", res.ref, res.path) + lines);
    else {
      setView(v);
      if (blame) navigate(refLink(ctx.web, "blob", res.ref, res.path) + lines);
    }
  };
  return (
    <div className="stack">
      {/* beside the tree, its head holds the branch and the search, and it says where the file
          is; folded (or on a phone), the branch and the search are here, and no path */}
      {!panel && <FilesBar ctx={ctx} res={res} kind={blame ? "blame" : "blob"} />}
      <Q q={b}>
        {(blob) => {
          const text = !blob.binary && !blob.too_large && !blob.lfs && !blob.image;
          // a Preview: Markdown's, a model's (within its size, its LFS object uploaded) or a
          // table's (a text file); a binary model has no Code to show
          const previewable = !!blob.markdown_html || !!blob.preview;
          const views: { value: View; label: string }[] = [
            ...(previewable ? [{ value: "preview" as const, label: t("file.preview") }] : []),
            ...(text || !previewable ? [{ value: "code" as const, label: t("file.code") }] : []),
            ...(text ? [{ value: "blame" as const, label: t("file.blame") }] : []),
          ];
          // the view asked for when the file has it, else its first
          const wanted: View = blame ? "blame" : view;
          const shown: View = views.some((v) => v.value === wanted) ? wanted : views[0].value;
          const preview = shown === "preview";
          return (
            <div className="card blob">
              {/* how many views it has sets the width its icons need (styles.css: under ⋯ below it) */}
              <div className="blob-head" data-views={views.length}>
                {views.length > 1 && <Segmented label={t("file.view")} value={shown} onChange={show} options={views} />}
                <span className="blob-meta">
                  {/* what is read, still said once the path above has scrolled away */}
                  <strong className="blob-name ellipsis" title={res.path}>
                    {blob.name}
                  </strong>
                  {/* beside the name: the path above may be hidden (the file tree says where it is) */}
                  <button className="icon-btn small-icon blob-copy-path" onClick={() => copyPath(res.path)} title={t("file.copy_path")} aria-label={t("file.copy_path")}>
                    <CopyIcon copied={pathCopied} size={13} />
                  </button>
                  <span className="blob-facts">
                    {blob.lines.length > 0 && (
                      <span>{t("file.lines", { count: blob.lines.length })}</span>
                    )}
                    <span>{size(blob.lfs ? blob.lfs.size : blob.size)}</span>
                    {blob.language && <span className="hide-narrow">{blob.language}</span>}
                  </span>
                </span>
                {/* // not words: a product's name */}
                {blob.lfs && <Badge>LFS</Badge>}
                <BlockChip ctx={ctx} path={res.path} />
                <div className="spacer" />
                <span className="blob-view-tools">
                  {preview && blob.markdown_html && <Outline html={blob.markdown_html} />}
                  {text && !preview && (
                    <button className="icon-btn" onClick={() => setWrap(!wrap)} title={wrap ? t("file.no_wrap") : t("file.wrap")} aria-label={wrap ? t("file.no_wrap") : t("file.wrap")}>
                      <WrapText size={16} />
                    </button>
                  )}
                </span>
                {/* a phone's second line starts here */}
                <span className="blob-break" aria-hidden />
                <div className="btn-group">
                  <a className="btn small" href={raw}>
                    {t("file.raw")}
                  </a>
                  <Link className="btn small" to={refLink(ctx.web, "commits", res.ref, res.path)}>
                    {t("history")}
                  </Link>
                </div>
                <span className="blob-tools">
                  {ctx.p.can_write_repository && text && (
                    <Link className="icon-btn" to={refLink(ctx.web, "ide", res.ref, res.path)} title={t("edit_in_ide")} aria-label={t("edit_in_ide")}>
                      <Pencil size={16} />
                    </Link>
                  )}
                  {ctx.p.can_write_repository && (
                    <Link className="icon-btn" to={refLink(ctx.web, "delete", res.ref, res.path)} title={t("file.delete")} aria-label={t("file.delete")}>
                      <Trash2 size={16} />
                    </Link>
                  )}
                  {text && (
                    <button className="icon-btn" onClick={copy} onPointerEnter={prefetchRaw} onFocus={prefetchRaw} title={t("file.copy")} aria-label={t("file.copy")}>
                      <CopyIcon copied={copied} size={16} />
                    </button>
                  )}
                  <button className="icon-btn" onClick={() => copyLink(permalink())} title={t("file.copy_link_hint")} aria-label={t("file.copy_link")}>
                    <CopyIcon copied={linkCopied} size={16} icon={Link2} />
                  </button>
                  <a className="icon-btn" href={raw} download={blob.name} title={t("file.download")} aria-label={t("file.download")}>
                    <Download size={16} />
                  </a>
                </span>
                <BlobMore
                  ctx={ctx}
                  res={res}
                  name={blob.name}
                  text={text}
                  raw={raw}
                  history={phone && views.length === 3 ? refLink(ctx.web, "commits", res.ref, res.path) : undefined}
                  onCopy={copy}
                  onOpen={prefetchRaw}
                  copied={copied}
                  onCopyLink={() => copyLink(permalink())}
                  linkCopied={linkCopied}
                />
              </div>
              {lastCommit && <FileCommit ctx={ctx} c={lastCommit} />}
              {preview && blob.markdown_html ? (
                <Markdown className="markdown blob-body" html={blob.markdown_html} />
              ) : preview && blob.preview ? (
                <FilePreview preview={blob.preview} pid={ctx.p.id} web={ctx.web} commit={res.commit} path={res.path} />
              ) : blob.image && (!blob.lfs || blob.lfs.stored) ? (
                <div className="blob-body" style={{ textAlign: "center" }}>
                  <img src={raw} alt={blob.name} style={{ maxWidth: "100%" }} />
                </div>
              ) : blob.lfs ? (
                <div className="empty">
                  {blob.lfs.stored ? <Trans t={t} i18nKey="file.lfs" values={{ size: size(blob.lfs.size) }} components={{ a: <a href={raw} /> }} /> : t("file.lfs_missing", { size: size(blob.lfs.size) })}
                </div>
              ) : blob.too_large ? (
                <div className="empty">
                  <Trans t={t} i18nKey="file.too_large" components={{ a: <a href={raw} /> }} />
                </div>
              ) : blob.binary ? (
                <div className="empty">
                  <Trans t={t} i18nKey="file.binary" components={{ a: <a href={raw} /> }} />
                </div>
              ) : shown === "blame" ? (
                <BlameLines ctx={ctx} res={res} lines={blob.lines} wrap={wrap} />
              ) : (
                <CodeLines lines={blob.lines} wrap={wrap} nav={{ commit: res.commit, ref: res.ref, path: res.path }} />
              )}
            </div>
          );
        }}
      </Q>
    </div>
  );
}
