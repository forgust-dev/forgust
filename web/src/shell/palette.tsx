import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactElement } from "react";
import { createPortal } from "react-dom";
import { useNavigate } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery } from "../api/query";
import { Archive, CircleDot, FileSearch, FileText, GitMerge, Search, CornerDownLeft } from "lucide-react";
import { AS_TYPED, PlacePath, StateBadge, Tile, useDebounced, useStyleWords } from "../components/ui";
import { issueLook, mrLook, StateMark } from "../components/states";
import { Visibility, visibilityOf } from "../components/visibility";
import type en from "../locales/en/search.json";
import { api, escapeRe, qs, refLink, type S } from "../api/client";
import { useSession } from "../session";
import { useNav } from "./nav";
import { fetchers, keys, useGroups, useMyProjects } from "../prefetch";
import { useRecentProjects } from "./recent";
import { globalPages, groupPages, newItems, projectPages, type Item } from "./navItems";
import { originOf, pathFrom, placesFrom } from "./places";
import { IS_MAC, MOD, composing } from "./platform";
import { useMedia } from "./media";

// ---------------------------------------------------------------- shortcuts

/** True when a key press belongs to a text field, not to the page. */
export function isTyping(e: KeyboardEvent): boolean {
  const t = e.target as HTMLElement | null;
  if (!t) return false;
  const tag = t.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || t.isContentEditable;
}

/** Return `false` to leave the key to the browser. */
type Handler = (e: KeyboardEvent) => boolean | void;

/**
 * Page-level single-key shortcuts (`j`, `]`, `n`…). Ignored while typing, with
 * modifiers held, or while a dialog is open.
 */
export function useShortcuts(map: Record<string, Handler>, enabled = true) {
  const ref = useRef(map);
  ref.current = map;
  useEffect(() => {
    if (!enabled) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || isTyping(e) || e.ctrlKey || e.metaKey || e.altKey) return;
      if (document.querySelector(".dialog-backdrop")) return;
      if ((e.key === "Enter" || e.key === " ") && (e.target as HTMLElement | null)?.closest?.("a,button,summary,[role=button],[role=tab]")) return;
      const h = ref.current[e.key];
      if (h && h(e) !== false) e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [enabled]);
}

// the keys with a name of their own in each language (`shortcuts.key`)
const ENTER = "Enter"; // not words: a key
const SHIFT = "Shift"; // not words: a key
const TAB = "Tab"; // not words: a key

/** `keys`: held together (+), or either of them (`or`); what they do and where, by their keys in the catalog. */
export const SHORTCUTS: { keys: string[]; join?: "or"; does: keyof typeof en.shortcuts.what; where: keyof typeof en.shortcuts.where }[] = [
  { keys: [MOD, "K"], does: "search", where: "everywhere" },
  { keys: ["/"], does: "search", where: "signed_in" },
  { keys: ["t"], does: "find", where: "project" },
  { keys: [MOD, "P"], does: "find_ide", where: "ide" },
  { keys: ["?"], does: "help", where: "everywhere" },
  { keys: ["j", "k"], join: "or", does: "files", where: "repository" },
  { keys: [ENTER], does: "open_entry", where: "repository" },
  { keys: ["→", "←"], join: "or", does: "folder", where: "repository" },
  { keys: ["]", "["], join: "or", does: "file", where: "diffs" },
  { keys: ["n", "p"], join: "or", does: "thread", where: "merge_request" },
  { keys: ["j", "k"], join: "or", does: "line", where: "changes" },
  { keys: ["c"], does: "comment", where: "changes" },
  { keys: [SHIFT, "click"], does: "range", where: "file" },
  { keys: ["click"], does: "defined", where: "file" },
  { keys: [MOD, "click"], does: "definition", where: "file" },
  { keys: ["↓", "↑"], join: "or", does: "definitions", where: "definitions" },
  { keys: IS_MAC ? ["⌘", "["] : ["Alt", "←"], does: "back", where: "after_definition" }, // not words: a key
  { keys: [MOD, ENTER], does: "send", where: "writing" },
];

// ---------------------------------------------------------------- palette

type Mode = "all" | "files";
const OPEN = "forgust:palette";

export function openPalette(mode: Mode = "all") {
  window.dispatchEvent(new CustomEvent(OPEN, { detail: mode }));
}

/** `hint`: faint, on the right; `file`: a path, its folder faint; `place`: a project or a group, drawn as in its list. */
type Entry = { key: string; label: string; hint?: string; file?: boolean; place?: Seen; icon: ReactElement; to: string };
/** Who can see it (not known of one only visited), and whether it is archived. */
type Seen = { visibility?: number | string; archived?: boolean };
/** A titled run of entries; `more` counts the matches left out, `moreHint` how to reach them. `where`: the
 *  places what is typed can be searched in, on one line over the others. */
type Section = { key: string; title: string; entries: Entry[]; more?: number; moreHint?: MoreHint; start?: number; where?: boolean };
/** To go on typing, or to open the file finder (`palette.more_<it>`). */
type MoreHint = "narrow" | "finder";

/** At most this many of each, once something is typed (the file finder lists more). */
const CAP = { pages: 4, files: 5, finder: 50, finderWithCode: 10, projects: 6, groups: 4, found: 5 };

/** Subsequence match, scored so contiguous and basename hits rank first. */
function fuzzy(needle: string, hay: string): number {
  if (!needle) return 1;
  const n = needle.toLowerCase();
  const h = hay.toLowerCase();
  const base = h.lastIndexOf("/") + 1;
  // in its name, when the folder has it too
  const idx = h.includes(n, base) ? h.indexOf(n, base) : h.indexOf(n);
  if (idx >= 0) return 1000 - idx + (idx >= base ? 500 : 0) - h.length / 100;
  let score = 0;
  let j = 0;
  let last = -2;
  for (let i = 0; i < h.length && j < n.length; i++) {
    if (h[i] === n[j]) {
      score += i === last + 1 ? 5 : 1;
      last = i;
      j++;
    }
  }
  return j === n.length ? score - h.length / 100 : -1;
}

/** The best `cap` of `items` by `score` (below 0: left out), and how many more scored.
 *  Keeps only the best few while scanning: a short term matches most of a large repository. */
function best<T>(items: readonly T[], score: (t: T) => number, cap: number): { top: T[]; more: number } {
  const top: { it: T; s: number }[] = [];
  let hits = 0;
  for (const it of items) {
    const s = score(it);
    if (s < 0) continue;
    hits++;
    if (top.length === cap && s <= top[cap - 1].s) continue;
    let k = top.length;
    while (k > 0 && top[k - 1].s < s) k--;
    top.splice(k, 0, { it, s });
    if (top.length > cap) top.pop();
  }
  return { top: top.map((h) => h.it), more: hits - top.length };
}

/** The best `cap` of `items` for `term` (in their order when nothing is typed): those whose path has it as
 *  it is typed ("cart" finds test_cart.py, not marketplace), or `loose`, its letters in their order, even
 *  scattered ("mrdiff" finds mr/Diff.tsx); one or two letters always follow each other: scattered, they
 *  name nearly anything. Those under `near` come first of those as well named. */
function ranked<T>(items: readonly T[], term: string, path: (t: T) => string, cap: number, { loose, near }: { loose?: boolean; near?: string } = {}): { top: T[]; more: number } {
  if (!term) return { top: items.slice(0, cap), more: Math.max(0, items.length - cap) };
  const lc = term.toLowerCase();
  const whole = !loose || term.length < 3;
  const score = (p: string) => {
    if (whole && !p.toLowerCase().includes(lc)) return -1;
    const s = fuzzy(term, p);
    // more than how far in its path the term is, less than being in its name
    return s >= 0 && near && p.startsWith(`${near}/`) ? s + 200 : s;
  };
  return best(items, (it) => score(path(it)), cap);
}


/** Lower case, without accents, its apostrophes those of a keyboard. */
const plain = (s: string) => s.toLowerCase().normalize("NFD").replace(/\p{M}/gu, "").replaceAll("’", "'");

/** How well `term` (lower case) names a page: at the start of a word of its name, the
 *  earlier the better ("re" finds Releases, not Explore), else one of its other names
 *  ("mr" finds Merge requests; from 3 letters, their start: "webh" finds Integrations);
 *  below 0 when it does not. */
function pageScore(term: string, it: Item): number {
  // "parametres" finds Paramètres
  const label = plain(it.label);
  const at = label.search(new RegExp(`(^|[^\\p{L}\\p{N}])${escapeRe(plain(term))}`, "u"));
  if (at >= 0) return 1000 - at - label.length / 100;
  // the start of a word there, or of several ("deploy keys")
  // its English name too, in another language
  const words = ` ${it.name?.toLowerCase() ?? ""} ${it.words ?? ""} `;
  return words.includes(` ${term} `) || (term.length >= 3 && words.includes(` ${term}`)) ? 500 - label.length / 100 : -1;
}

/** What is found here, then the rest. */
function nearFirst(here: S["ItemHit"][] = [], all: S["ItemHit"][]): S["ItemHit"][] {
  const has = new Set(here.map((i) => `${i.project_id}:${i.iid}`));
  return [...here, ...all.filter((i) => !has.has(`${i.project_id}:${i.iid}`))];
}

type Jump = { kind: "issue" | "mr"; path: string; iid: number };

/** `#12` or `!12` in the project shown, `group/project#12` anywhere: one issue or merge request. */
function jumpOf(term: string, project: S["ProjectDetail"] | null): Jump | null {
  const m = /^([\w.-]+(?:\/[\w.-]+)+)?([#!])(\d{1,9})$/.exec(term);
  const path = m ? (m[1] ?? project?.full_path) : undefined;
  return m && path ? { kind: m[2] === "#" ? "issue" : "mr", path, iid: Number(m[3]) } : null;
}

const pageEntry = (it: Item): Entry => ({ key: `n:${it.to}:${it.label}`, label: it.label, icon: <>{it.icon}</>, to: it.to });

/** A file's path, its folder faint: the folder is cut first when the row is short, so
 *  the name shows. */
function FilePath({ path }: { path: string }) {
  const cut = path.lastIndexOf("/") + 1;
  return (
    <span className="grow palette-path">
      {cut > 0 && <span className="palette-dir">{path.slice(0, cut)}</span>}
      <span className="palette-name">{path.slice(cut)}</span>
    </span>
  );
}

/** A project or a group as its row in a list says it: its address, then who can see it. */
function PlaceName({ path, place }: { path: string; place: Seen }) {
  const { t } = useTranslation("dashboard");
  return (
    <span className="grow palette-place">
      <span className="place">
        <PlacePath path={path} />
      </span>
      {place.visibility !== undefined && <Visibility v={place.visibility} />}
      {place.archived && (
        <StateBadge tone="neutral" icon={Archive}>
          {t("archived")}
        </StateBadge>
      )}
    </span>
  );
}

function Palette({ mode, close }: { mode: Mode; close: () => void }) {
  const nav = useNav();
  const navigate = useNavigate();
  const { user } = useSession();
  const { t, i18n } = useTranslation(["search", "common"]);
  // a phone's field holds about forty letters: its words are short
  const phone = useMedia("(max-width: 600px)");
  const [term, setTerm] = useState("");
  // the selected entry, by key: results that arrive later do not move it; null: the first
  const [selKey, setSelKey] = useState<string | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  // each section's title names it, by an id of its own (a title holds spaces)
  const uid = useId();
  const project = nav.kind === "project" ? nav.project : null;
  const ref = nav.kind === "project" ? (nav.ref ?? project?.default_branch ?? "main") : "";
  const inIde = nav.kind === "project" && !!nav.ide;
  // a folder's page: the code search keeps to it first
  const folder = nav.kind === "project" ? nav.folder : undefined;
  const recent = useRecentProjects(user?.id);

  const files = useQuery({
    queryKey: ["files", project?.id, ref],
    queryFn: () => api.get<S["FileList"]>(`/projects/${project!.id}/repository/files${qs({ ref })}`),
    enabled: !!project && project.can_read_code && !project.empty_repo,
    staleTime: 60_000,
  });
  // the dashboard's request
  const projects = useMyProjects("", !!user && mode === "all");
  const groups = useGroups(!!user && mode === "all");
  // issues and merge requests, once typing settles: those of the project or the group shown, then
  // the whole instance's, in one answer: none comes over one already read
  const q = term.trim();
  const settled = useDebounced(q, 200);
  const places = useMemo(() => placesFrom(originOf(nav)), [nav]);
  const near = places.length > 1 ? places[0] : undefined;
  const found = useQuery({
    queryKey: ["palette-search", settled, near?.asks],
    queryFn: async () => {
      const search = (asks?: object) => api.get<S["SearchResults"]>(`/search${qs({ q: settled, ...asks })}`);
      // moved or gone since this page opened: the rest is still found
      const [all, here] = await Promise.all([search(), near && search(near.asks).catch(() => undefined)]);
      return { ...all, issues: nearFirst(here?.issues, all.issues), merge_requests: nearFirst(here?.merge_requests, all.merge_requests) };
    },
    enabled: mode === "all" && settled.length >= 2,
    staleTime: 30_000,
    placeholderData: (prev) => prev,
  });
  // for what is typed now, not for the letters before
  const answered = q.length >= 2 && settled === q && !found.isPlaceholderData && (!!found.data || found.isError);

  // `#12`: the title of that issue, once typing settles (the hover cards' requests)
  const jump = mode === "all" ? jumpOf(settled, project) : null;
  const elsewhere = jump && jump.path !== project?.full_path ? jump.path : null;
  const resolved = useQuery({ queryKey: keys.pathResolve(elsewhere ?? ""), queryFn: () => fetchers.pathResolve(elsewhere!), enabled: !!elsewhere, staleTime: 60_000, retry: false });
  const jumpPid = !jump ? undefined : !elsewhere ? project?.id : resolved.data?.kind === "project" ? resolved.data.id : undefined;
  const item = useQuery<{ title: string }>({
    queryKey: jump?.kind === "mr" ? keys.mr(jumpPid ?? 0, jump.iid) : ["issue", jumpPid, jump?.iid],
    queryFn: () => (jump!.kind === "mr" ? fetchers.mr(jumpPid!, jump!.iid) : api.get<S["IssueDetail"]>(`/projects/${jumpPid}/issues/${jump!.iid}`)),
    enabled: !!jump && jumpPid != null,
    staleTime: 30_000,
    retry: false,
  });
  // what the answer says of what is typed now: its title, or that there is none
  const current = !!jump && settled === q;
  const jumpTitle = current ? item.data?.title : undefined;
  const jumpGone = current && (item.isError || resolved.isError || (!!resolved.data && resolved.data.kind !== "project"));

  // the pages of the project or group shown, and what can be made in it
  const here = useMemo(() => {
    if (nav.kind === "project") {
      const { top, all } = projectPages(nav.project, ref);
      return { title: nav.project.name, top, all: [...all, ...newItems(nav).filter((i) => i.here)] };
    }
    if (nav.kind === "group") {
      const { top, all } = groupPages(nav.group);
      return { title: nav.group.name, top, all: [...all, ...newItems(nav).filter((i) => i.here)] };
    }
    return null;
  }, [nav, ref, i18n.language]);
  // the rest of the site: the main menu's pages, your settings, the admin area, and
  // what can be made anywhere
  const pages = useMemo(() => (user ? [...globalPages(user), ...newItems(nav).filter((i) => !i.here)] : []), [user, nav, i18n.language]);

  // the files on their own: a search response must not rank the whole repository again
  // the finder's code rows come after its files, and in view: fewer files then
  const withCode = mode === "files" && !inIde && !!project?.can_read_code && q.length >= 3;
  const fileHits = useMemo(() => {
    if (!project || !files.data || (mode === "all" && !q)) return null;
    return ranked(files.data.paths, q, (f) => f, mode === "files" ? (withCode ? CAP.finderWithCode : CAP.finder) : CAP.files, { loose: mode === "files" });
  }, [project, files.data, q, mode, withCode]);

  const { sections, entries, searchHere, searchCode } = useMemo(() => {
    const out: Section[] = [];
    const push = (key: string, title: string, entries: Entry[], more?: number, moreHint?: MoreHint) => {
      if (entries.length) out.push({ key, title, entries, more, moreHint });
    };
    // from the web IDE, a file opens in it
    const kind = inIde ? "ide" : "blob";
    const fileEntry = (f: string): Entry => ({ key: `f:${f}`, label: f, file: true, icon: <FileText size={15} />, to: refLink(`/${project!.full_path}`, kind, ref, f) });
    const projectEntry = (p: { id: number; name: string; full_path: string; avatar_url?: string | null } & Seen): Entry => ({
      key: `p:${p.id}`,
      label: p.full_path,
      place: { visibility: p.visibility, archived: p.archived },
      icon: <Tile name={p.name} src={p.avatar_url} />,
      to: `/${p.full_path}`,
    });
    const groupEntry = (g: S["GroupDto"]): Entry => ({ key: `g:${g.id}`, label: g.full_path, place: { visibility: g.visibility }, icon: <Tile name={g.name} src={g.avatar_url} group />, to: `/${g.full_path}` });
    // your projects as they are now (renamed, moved, archived)
    const mine = new Map((projects.data ?? []).map((p) => [p.id, p]));
    const lc = q.toLowerCase();
    let searchHere: Entry | undefined;
    let searchCode: Entry | undefined;

    if (mode === "files") {
      if (fileHits) push("files", t("palette.section.files"), fileHits.top.map(fileEntry), fileHits.more, "narrow");
      // this project's one search (its Files page's): a file by its name, or else its code, which
      // is searched on the default branch (said when another one is shown). Not from the web IDE,
      // where a file found opens in it
      if (project && withCode) {
        const def = project.default_branch ?? "main";
        const at = { term: q, project: project.name, folder, branch: def };
        const notDefault = ref !== def;
        const code = (key: string, label: string, path?: string): Entry => ({
          key,
          label,
          icon: <FileSearch size={15} />,
          to: `/search${qs({ q, scope: "code", project_id: project.id, path })}`,
        });
        const rows = [...(folder ? [code("code-folder", t(notDefault ? "palette.code_in_folder_on" : "palette.code_in_folder", at), `${folder}/`)] : []), code("code-here", t(notDefault ? "palette.code_in_project_on" : "palette.code_in_project", at))];
        searchCode = rows[0];
        searchCode.hint = `${MOD}↵`;
        push("search", t("palette.section.search_code"), rows);
      }
    } else if (!q) {
      // nothing typed: where to go next, not every file of the repository
      if (here) push("here", here.title, here.top.map(pageEntry));
      // the sidebar's: archived ones left out
      const rec = recent
        .map((r) => mine.get(r.id) ?? r)
        .filter((r) => r.id !== project?.id && !("archived" in r && r.archived))
        .slice(0, 5);
      push("recent", t("palette.section.recent"), rec.map(projectEntry));
      if (!project) {
        const seen = new Set(rec.map((r) => r.id));
        push("projects", t("palette.section.projects"), (projects.data ?? []).filter((p) => !seen.has(p.id)).slice(0, 5).map(projectEntry));
        push("groups", t("palette.section.groups"), (groups.data ?? []).slice(0, 5).map(groupEntry));
      }
    } else {
      // where to search for it, always in view; Shift+Enter and Ctrl/⌘+Enter open the nearest (its
      // titles, its code) from anywhere in the list
      const where: Entry[] = places.map((p, i) => ({
        key: `search:${i}`,
        label: p.name ? t("place.in", { place: p.name }) : t("place.everywhere"),
        icon: <Search size={14} />,
        to: `/search${qs({ q, ...p.at })}`,
      }));
      searchHere = where[0];
      searchHere.hint = `${SHIFT}↵`;
      if (q.length >= 3) {
        // the nearest whose code is theirs to read
        const of = places.find((p) => p.code)!;
        searchCode = { key: "code", label: of.name ? t("place.code_in", { place: of.name }) : t("place.all_code"), hint: `${MOD}↵`, icon: <FileSearch size={14} />, to: `/search${qs({ q, ...of.at, scope: "code" })}` };
        where.push(searchCode);
      }
      out.push({ key: "where", title: t("palette.search_for", { term: q }), entries: where, where: true });
      const typed = mode === "all" ? jumpOf(q, project) : null;
      if (typed && !jumpGone) {
        const sigil = typed.kind === "issue" ? "#" : "!";
        push("jump", t("palette.section.jump"), [
          {
            key: "jump",
            label: jumpTitle ?? t(typed.kind === "issue" ? "palette.issue" : "palette.merge_request", { iid: typed.iid }),
            hint: `${typed.path}${sigil}${typed.iid}`,
            icon: typed.kind === "issue" ? <CircleDot size={15} /> : <GitMerge size={15} />,
            to: `/${typed.path}/-/${typed.kind === "issue" ? "issues" : "merge_requests"}/${typed.iid}`,
          },
        ]);
      }
      if (here) {
        // a page by its name, not by letters scattered through "Code › Tags"
        const hits = best(here.all, (it) => pageScore(lc, it), CAP.pages);
        push("here", here.title, hits.top.map(pageEntry), hits.more);
      }
      const hits = best(pages, (it) => pageScore(lc, it), CAP.pages);
      push("pages", t("palette.section.pages"), hits.top.map(pageEntry), hits.more);
      const from = near?.path;
      const paths = (files: typeof fileHits, loose = false) => {
        if (files) push("files", t("palette.section.files"), files.top.map(fileEntry), files.more, "finder");
        const as = { loose, near: from?.split("/")[0] };
        // yours first, by their path, then those the search finds: the others, and yours by their name
        const pr = ranked(projects.data ?? [], q, (p) => p.full_path, CAP.projects, as);
        // not the last term's answer while this one's comes: those would not match
        const others = answered ? (found.data?.projects ?? []).filter((p) => !(mine.has(p.id) && p.full_path.toLowerCase().includes(lc))) : [];
        const room = Math.max(0, CAP.projects - pr.top.length);
        push("projects", t("palette.section.projects"), [...pr.top, ...others.slice(0, room)].map(projectEntry), pr.more + Math.max(0, others.length - room));
        const gr = ranked(groups.data ?? [], q, (g) => g.full_path, CAP.groups, as);
        push("groups", t("palette.section.groups"), gr.top.map(groupEntry), gr.more);
      };
      paths(fileHits);
      if (q.length >= 2 && found.data) {
        push(
          "issues",
          t("palette.section.issues"),
          found.data.issues.slice(0, CAP.found).map((i) => ({ key: `i:${i.project_id}:${i.iid}`, label: i.title, hint: `${pathFrom(from, i.project_path)}#${i.iid}`, icon: <StateMark look={issueLook(i.state)} size={15} />, to: `/${i.project_path}/-/issues/${i.iid}` })),
        );
        push(
          "mrs",
          t("palette.section.merge_requests"),
          found.data.merge_requests.slice(0, CAP.found).map((m) => ({ key: `m:${m.project_id}:${m.iid}`, label: m.title, hint: `${pathFrom(from, m.project_path)}!${m.iid}`, icon: <StateMark look={mrLook(m.state)} size={15} />, to: `/${m.project_path}/-/merge_requests/${m.iid}` })),
        );
      }
      // nothing has it as it is typed: a path that has its letters, rather than nothing
      if (answered && out.length === 1) paths(project && files.data ? ranked(files.data.paths, q, (f) => f, CAP.files, { loose: true }) : null, true);
    }

    let n = 0;
    for (const s of out) {
      s.start = n;
      n += s.entries.length;
    }
    return { sections: out, entries: out.flatMap((s) => s.entries), searchHere, searchCode };
  }, [q, mode, fileHits, withCode, projects.data, groups.data, found.data, answered, places, near, project, ref, inIde, folder, here, pages, recent, jumpTitle, jumpGone, t]);

  useEffect(() => setSelKey(null), [term]);
  // the first of what is found; with nothing found, the search in the nearest place
  const first = sections.find((s) => !s.where)?.start ?? 0;
  const chosen = entries.findIndex((e) => e.key === selKey);
  const sel = chosen < 0 ? first : chosen;
  const setSel = (i: number) => setSelKey(entries[i]?.key ?? null);
  useEffect(() => {
    listRef.current?.querySelector(`[data-i="${sel}"]`)?.scrollIntoView({ block: "nearest" });
  }, [sel]);

  // the window grows with what it finds and does not shrink back while it is open: its foot
  // does not go up and down under what is typed
  const box = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = box.current;
    if (el) el.style.minHeight = `min(${el.offsetHeight}px, 70vh)`;
  });

  const go = (e?: Entry) => {
    if (!e) return;
    close();
    navigate(e.to);
  };
  const loading = files.isLoading || (mode === "all" && projects.isLoading);
  const searching = mode === "all" && q.length >= 2 && (settled !== q || found.isFetching || item.isFetching);
  // Enter pressed before anything is found opens what then comes first, or, with nothing found, the search
  const [entered, setEntered] = useState(false);
  const waiting = (loading || searching) && !sections.some((s) => !s.where && s.key !== "search");
  useEffect(() => {
    if (entered && !waiting) go(entries[sel]);
  }, [entered, waiting]);
  const placeholder =
    mode === "files" && project
      ? inIde
        ? t("palette.placeholder.ide", { project: project.name })
        : phone
          ? t("palette.placeholder.files_short")
          : t("palette.placeholder.files", { project: project.name })
      : phone
        ? t("palette.placeholder.short")
        : project
          ? t("palette.placeholder.project")
          : t("palette.placeholder.all");

  const where = sections.find((s) => s.where);
  const lists = sections.filter((s) => !s.where);
  const option = (e: Entry, n: number) => {
    const seen = visibilityOf(e.place?.visibility);
    return (
      <button
        key={e.key}
        // an address drawn in two boxes is read out whole
        aria-label={e.place && (seen ? `${e.label}, ${t(`common:visibility.${seen}`)}` : e.label)}
        id={`pal-${n}`}
        data-i={n}
        role="option"
        tabIndex={-1}
        aria-selected={n === sel}
        className={`palette-item ${n === sel ? "active" : ""}`}
        onMouseMove={() => setSel(n)}
        onClick={() => go(e)}
      >
        {e.icon}
        {e.file ? <FilePath path={e.label} /> : e.place ? <PlaceName path={e.label} place={e.place} /> : <span className="grow ellipsis">{e.label}</span>}
        {e.hint && <span className="faint small ellipsis palette-hint">{e.hint}</span>}
        {/* not on the line of places, which it would push */}
        {n === sel && n >= (where?.entries.length ?? 0) && <CornerDownLeft size={14} className="faint" />}
      </button>
    );
  };

  return (
    <div className="dialog-backdrop" onMouseDown={close}>
      <div className="palette" role="dialog" aria-modal="true" aria-label={t("page.title")} onMouseDown={(e) => e.stopPropagation()} ref={box}>
        <input
          autoFocus
          className="palette-input"
          {...AS_TYPED}
          placeholder={placeholder}
          value={term}
          onChange={(e) => {
            setTerm(e.target.value);
            setEntered(false);
          }}
          aria-controls="palette-list"
          aria-activedescendant={entries[sel] ? `pal-${sel}` : undefined}
          onKeyDown={(e) => {
            if (composing(e)) return;
            if (e.key === "Escape") close();
            else if (e.key === "ArrowDown" || (e.ctrlKey && e.key === "n")) {
              e.preventDefault();
              setSel(Math.min(sel + 1, entries.length - 1));
            } else if (e.key === "ArrowUp" || (e.ctrlKey && e.key === "p")) {
              e.preventDefault();
              setSel(Math.max(sel - 1, 0));
            } else if (e.key === "Tab") {
              // section to section; back: this section's head first, then the previous one
              e.preventDefault();
              const n = sections.length;
              if (!n) return;
              let cur = 0;
              while (cur + 1 < n && sections[cur + 1].start! <= sel) cur++;
              const next = e.shiftKey ? (sel > sections[cur].start! ? cur : (cur - 1 + n) % n) : (cur + 1) % n;
              setSel(sections[next].start!);
            } else if (e.key === "Enter") {
              e.preventDefault();
              const asked = e.shiftKey ? searchHere : e.ctrlKey || e.metaKey ? searchCode : undefined;
              // a second Enter waits no longer
              if (!asked && waiting && !entered && chosen < 0) setEntered(true);
              else go(asked ?? entries[sel]);
            }
          }}
        />
        <div className="palette-results" id="palette-list" role="listbox">
          {where && (
            <div role="group" aria-label={where.title} className="palette-where">
              {where.entries.map((e, j) => option(e, where.start! + j))}
            </div>
          )}
          <div className="palette-list" ref={listRef}>
            {lists.map((s, si) => (
              <div key={s.key} role="group" aria-labelledby={`${uid}-${si}`} className="palette-group">
                <div className="palette-group-title" id={`${uid}-${si}`}>
                  {s.title}
                </div>
                {s.entries.map((e, j) => option(e, s.start! + j))}
                {!!s.more && (
                  <div className="palette-more faint small">{t(s.moreHint ? `palette.more_${s.moreHint}` : "palette.more", { count: s.more })}</div>
                )}
              </div>
            ))}
            {lists.length === 0 && !searching && <div className="palette-empty muted">{loading ? t("common:loading") : t("palette.none")}</div>}
            {mode === "files" && files.data?.truncated && <div className="palette-empty faint small">{t("palette.truncated", { count: files.data.paths.length })}</div>}
          </div>
        </div>
        <div className="palette-foot faint small">
          <span>
            <Trans
              t={t}
              i18nKey="palette.foot.move"
              components={{
                keys: (
                  <>
                    <kbd>↑</kbd> <kbd>↓</kbd>
                  </>
                ),
              }}
            />
          </span>
          <span>
            <Trans t={t} i18nKey="palette.foot.section" components={{ keys: <kbd>{TAB}</kbd> }} />
          </span>
          <span>
            <Trans t={t} i18nKey="palette.foot.open" components={{ keys: <kbd>↵</kbd> }} />
          </span>
          {/* the places to search in say their own */}
          {mode === "files" && searchCode && (
            <span>
              <Trans t={t} i18nKey={searchCode.key === "code-folder" ? "palette.foot.folder" : "palette.foot.here"} components={{ keys: <kbd>{MOD} ↵</kbd> }} />
            </span>
          )}
          {searching && <span className="grow palette-busy">{t("common:select.searching")}</span>}
        </div>
      </div>
    </div>
  );
}

function Help({ close }: { close: () => void }) {
  const { t } = useTranslation("search");
  const keyName = (k: string) => t(`shortcuts.key.${k as "Enter"}`, { defaultValue: k });
  return (
    <div className="dialog-backdrop" onMouseDown={close}>
      <div className="palette help" role="dialog" aria-modal="true" aria-label={t("shortcuts.title")} onMouseDown={(e) => e.stopPropagation()}>
        <div className="card-head">
          <strong className="grow">{t("shortcuts.title")}</strong>
          <button className="btn small ghost" onClick={close} autoFocus>
            {t("shortcuts.close")}
          </button>
        </div>
        <div className="help-body">
          <table className="shortcuts">
            <tbody>
              {SHORTCUTS.map((s, i) => (
                <tr key={i}>
                  <td>
                    {s.keys.map((k, j) => (
                      <span key={j}>
                        {j > 0 && <span className="faint"> {s.join === "or" ? "/" : "+"} </span>}
                        <kbd>{keyName(k)}</kbd>
                      </span>
                    ))}
                  </td>
                  <td>{t(`shortcuts.what.${s.does}`)}</td>
                  <td className="faint small">{t(`shortcuts.where.${s.where}`)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}

/** Mount once: owns the palette, the help dialog, and the global keys. */
export function PaletteHost() {
  const [mode, setMode] = useState<Mode | null>(null);
  const [help, setHelp] = useState(false);
  useStyleWords();
  const nav = useNav();
  const { user } = useSession();
  // what the key handler, registered once, reads when a key comes
  const now = useRef({ nav, user, help });
  now.current = { nav, user, help };
  useEffect(() => {
    const onOpen = (e: Event) => setMode((e as CustomEvent<Mode>).detail);
    const onKey = (e: KeyboardEvent) => {
      const { nav, user, help } = now.current;
      // Mod and the key alone, and not one an editor took for itself (Mod+Shift+K deletes a line there)
      const chord = (e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && !e.defaultPrevented ? e.key.toLowerCase() : null;
      if (chord === "k") {
        e.preventDefault();
        setHelp(false);
        setMode((m) => (m ? null : "all"));
        return;
      }
      // in the web IDE, Mod+P finds a file, from the editor too (`t` is a letter there)
      if (chord === "p" && nav.kind === "project" && nav.ide) {
        e.preventDefault();
        setHelp(false);
        setMode("files");
        return;
      }
      if (isTyping(e) || e.ctrlKey || e.metaKey || e.altKey) return;
      // the help open: "?" again, or Escape, closes it
      if (help) {
        if (e.key === "?" || e.key === "Escape") {
          e.preventDefault();
          setHelp(false);
        }
        return;
      }
      if (document.querySelector(".dialog-backdrop")) return;
      if (e.key === "?") {
        e.preventDefault();
        setHelp(true);
      } else if (e.key === "t" && nav.kind === "project") {
        e.preventDefault();
        setMode("files");
      } else if (e.key === "/" && user) {
        e.preventDefault();
        setMode("all");
      }
    };
    window.addEventListener(OPEN, onOpen);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener(OPEN, onOpen);
      window.removeEventListener("keydown", onKey);
    };
  }, []);
  return createPortal(
    <>
      {mode && <Palette mode={mode} close={() => setMode(null)} />}
      {help && <Help close={() => setHelp(false)} />}
    </>,
    document.body,
  );
}
