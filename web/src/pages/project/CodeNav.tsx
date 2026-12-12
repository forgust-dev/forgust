import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Link, useNavigate } from "react-router-dom";
import { Search } from "lucide-react";
import { api, escapeRe, qs, refLink, type S } from "../../api/client";
import { Markdown } from "../../components/Markdown";
import { Spinner } from "../../components/ui";
import type { Ctx } from "./Project";
import { indexerFor, ScipSetup } from "./ScipSetup";

/**
 * Code navigation: click a name in the code (a file, either side of a diff) for
 * where it is defined, Ctrl/⌘-click to go straight there when there is one place. One `CodeNav`
 * holds a project's pages (`Project.tsx`); a code view takes part by marking its lines. The code
 * says where it is with `data-nav-ref` (the commit shown), `data-nav-path` and `data-nav-line` on
 * the element holding a line's text, and `data-nav-link-ref` when links should name a branch
 * rather than that commit (`navAttrs`). Answers are exact when a CI job uploaded a SCIP index that
 * covers the file (with the symbol's documentation, and its references listed here), else
 * search-based (references through code search).
 */

/** Where a name was clicked; `range`, its text in the code (marked while its card shows). */
type Place = { ref: string; linkRef: string; path: string; line: number; column: number; name: string; range: Range | null };
type Open = Place & { x: number; y: number; jump: boolean };

export const navAttrs = (ref: string | undefined, path: string, line: number | null | undefined, linkRef?: string) =>
  ref && line != null ? { "data-nav-ref": ref, "data-nav-link-ref": linkRef ?? ref, "data-nav-path": path, "data-nav-line": line } : {};

const WORD = /[\p{L}\p{N}_$]/u;

/** The UTF-16 offset in `el`'s text where (x, y) falls, from the caret the browser would put there. */
function offsetAt(el: Element, x: number, y: number): number | null {
  const d = document as Document & {
    caretPositionFromPoint?: (x: number, y: number) => { offsetNode: Node; offset: number } | null;
    caretRangeFromPoint?: (x: number, y: number) => Range | null;
  };
  let node: Node | null = null;
  let offset = 0;
  if (d.caretPositionFromPoint) {
    const p = d.caretPositionFromPoint(x, y);
    if (p) [node, offset] = [p.offsetNode, p.offset];
  } else if (d.caretRangeFromPoint) {
    const r = d.caretRangeFromPoint(x, y);
    if (r) [node, offset] = [r.startContainer, r.startOffset];
  }
  if (!node || !el.contains(node) || node.nodeType !== Node.TEXT_NODE) return null;
  const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  let at = 0;
  for (let n = walk.nextNode(); n; n = walk.nextNode()) {
    if (n === node) return at + offset;
    at += n.textContent?.length ?? 0;
  }
  return null;
}

/** The text of `el` from UTF-16 offset `start`, `length` long, as a range (it may cross the
 *  highlighter's spans). */
function rangeOf(el: Element, start: number, length: number): Range | null {
  const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  let at = 0;
  let begun = false;
  for (let n = walk.nextNode(); n; n = walk.nextNode()) {
    const len = n.textContent?.length ?? 0;
    if (!begun && start < at + len) {
      range.setStart(n, start - at);
      begun = true;
    }
    if (begun && start + length <= at + len) {
      range.setEnd(n, start + length - at);
      return range;
    }
    at += len;
  }
  return null;
}

/** The word around a caret offset: its start and text (not a number). */
function wordAt(text: string, offset: number): { start: number; word: string } | null {
  // a caret sits between characters: the one clicked is before or after it
  let at = WORD.test(text[offset] ?? "") ? offset : WORD.test(text[offset - 1] ?? "") ? offset - 1 : -1;
  if (at < 0) return null;
  let start = at;
  while (start > 0 && WORD.test(text[start - 1])) start--;
  while (at < text.length && WORD.test(text[at])) at++;
  const word = text.slice(start, at);
  return /^\p{N}/u.test(word) ? null : { start, word };
}

/** What a click in the code points at, if it is a name. */
function placeOf(e: React.MouseEvent): Place | null {
  const target = e.target as HTMLElement;
  if (target.closest("a,button,input,textarea")) return null;
  const sel = window.getSelection();
  if (sel && !sel.isCollapsed && sel.toString().trim()) return null; // selecting text, not clicking a name
  const el = target.closest("[data-nav-line]");
  if (!el) return null;
  const offset = offsetAt(el, e.clientX, e.clientY);
  if (offset == null) return null;
  const w = wordAt(el.textContent ?? "", offset);
  if (!w) return null;
  return {
    ref: el.getAttribute("data-nav-ref")!,
    linkRef: el.getAttribute("data-nav-link-ref")!,
    path: el.getAttribute("data-nav-path")!,
    line: Number(el.getAttribute("data-nav-line")),
    column: w.start,
    name: w.word,
    range: rangeOf(el, w.start, w.word.length),
  };
}

const lookup = <T,>(ctx: Ctx, what: "definitions" | "references", p: Place) =>
  api.get<T>(`/projects/${ctx.p.id}/code_nav/${what}${qs({ ref: p.ref, path: p.path, line: p.line, column: p.column })}`);

/** Where a definition or reference is shown: the file at the ref the name was clicked at (a branch
 *  stays one), or at the index's commit when the file changed since. */
const lineLink = (ctx: Ctx, ref: string, d: { path: string; line: number; commit?: string | null }) => `${refLink(ctx.web, "blob", d.commit ?? ref, d.path)}#L${d.line}`;

const WORD_CHAR = /[\p{L}\p{N}_]/u;

/** A regular expression for `name` as a whole word. `\b` only where the name starts or ends with a
 *  word character: `$emit` follows a `.`, `valid?` and `save!` end in punctuation. */
function wholeWord(name: string): string {
  const escaped = escapeRe(name);
  const before = WORD_CHAR.test(name[0] ?? "") ? "\\b" : "(?:^|[^\\w$])";
  const after = WORD_CHAR.test(name[name.length - 1] ?? "") ? "\\b" : "(?:[^\\w$]|$)";
  return `${before}${escaped}${after}`;
}

/** Code search for the name, as a word, in this project and language. */
const referencesLink = (ctx: Ctx, name: string, language?: string | null) =>
  `/search${qs({ scope: "code", q: wholeWord(name), regex: 1, case: 1, project_id: ctx.p.id, lang: language ?? undefined })}`;

/** Clicks on names inside `children` open where they are defined. */
export function CodeNav({ ctx, children }: { ctx: Ctx; children: ReactNode }) {
  const [open, setOpen] = useState<Open | null>(null);
  // "Make it exact": its window outlives the card (a click in it closes the card); the language clicked
  const [setup, setSetup] = useState<{ language: string | null } | null>(null);
  const onClick = (e: React.MouseEvent) => {
    if (e.button !== 0 || e.shiftKey || e.altKey) return;
    const p = placeOf(e);
    if (!p) return;
    const jump = e.ctrlKey || e.metaKey;
    if (jump) e.preventDefault();
    setOpen({ ...p, x: e.clientX, y: e.clientY, jump });
  };
  return (
    <div onClick={onClick} style={{ display: "contents" }}>
      {children}
      {open && (
        <Definitions
          key={`${open.ref}:${open.path}:${open.line}:${open.column}:${open.jump}`}
          ctx={ctx}
          at={open}
          close={() => setOpen(null)}
          onSetup={(language) => {
            setOpen(null);
            setSetup({ language });
          }}
        />
      )}
      {setup && <ScipSetup ctx={ctx} language={setup.language} onClose={() => setSetup(null)} />}
    </div>
  );
}

const EDGE = 8;
/** Room under a click that keeps the card there: its head and a few lines of a list. */
const ROOM_FOR_A_LIST = 260;
/** Time before a lookup still running shows the card with a spinner. */
const SPINNER_AFTER_MS = 250;

function Definitions({ ctx, at, close, onSetup }: { ctx: Ctx; at: Open; close: () => void; onSetup: (language: string | null) => void }) {
  const navigate = useNavigate();
  const [res, setRes] = useState<S["Definitions"] | null>(null);
  const [error, setError] = useState(false);
  // exact references, listed in place of the definitions once asked for
  const [refs, setRefs] = useState<S["References"] | "loading" | "failed" | null>(null);
  // nothing shows until the answer says it is a name (a keyword is not): the card only comes
  // early, with its spinner, when the answer is slow
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    const t = setTimeout(() => setSlow(true), SPINNER_AFTER_MS);
    return () => clearTimeout(t);
  }, []);
  const box = useRef<HTMLDivElement>(null);
  const [style, setStyle] = useState<CSSProperties>({ left: at.x, top: at.y + 14, visibility: "hidden" });
  const back = useRef<Element | null>(document.activeElement);

  useEffect(() => {
    let live = true;
    lookup<S["Definitions"]>(ctx, "definitions", at).then(
      (r) => {
        if (!live) return;
        // Ctrl/⌘-click: straight to the one definition (unless it is where we are)
        const only = r.definitions.length === 1 ? r.definitions[0] : null;
        if (at.jump && only && !(only.path === at.path && only.line === at.line)) {
          navigate(lineLink(ctx, at.linkRef, only));
          close();
          return;
        }
        // a click on what is not a name: nothing to say
        if (!r.name) return close();
        setRes(r);
      },
      () => live && setError(true),
    );
    return () => {
      live = false;
    };
  }, []);

  // under the click, or above it when there is not room for a short list there: chosen once the
  // answer shows, then kept, the card growing away from the name and its list scrolling in the room
  // that side has (it never moves over the name)
  const side = useRef<"below" | "above" | null>(null);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const vw = document.documentElement.clientWidth;
    const vh = document.documentElement.clientHeight;
    const left = Math.max(EDGE, Math.min(at.x - 16, vw - el.offsetWidth - EDGE));
    const below = at.y + 14;
    const above = at.y - 10;
    const roomBelow = vh - EDGE - below;
    const roomAbove = above - EDGE;
    const pick = Math.max(el.offsetHeight, ROOM_FOR_A_LIST) <= roomBelow || roomBelow >= roomAbove ? "below" : "above";
    if (res || error) side.current ??= pick;
    if ((side.current ?? pick) === "below") setStyle({ left, top: below, maxHeight: roomBelow });
    else setStyle({ left, bottom: vh - above, maxHeight: roomAbove });
  }, [res, error, slow, refs]);

  // keys: ↑ ↓ through the list, r for references, Esc to close; an outside click or a scroll closes it
  useEffect(() => {
    const done = () => {
      close();
      (back.current as HTMLElement | null)?.focus?.();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        done();
        return;
      }
      const el = box.current;
      if (!el || e.ctrlKey || e.metaKey || e.altKey) return;
      const items = [...el.querySelectorAll<HTMLElement>("a.code-nav-item")];
      const i = items.indexOf(document.activeElement as HTMLElement);
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const next = e.key === "ArrowDown" ? (i + 1) % items.length : (i - 1 + items.length) % items.length;
        items[next]?.focus();
      } else if (e.key === "r" && el.contains(document.activeElement)) {
        e.preventDefault();
        el.querySelector<HTMLElement>(".code-nav-refs")?.click();
      }
    };
    const down = (e: PointerEvent) => !box.current?.contains(e.target as Node) && close();
    // the page scrolled away from the name (not a page still settling, nor a scroll inside the code)
    const from = window.scrollY;
    const scroll = () => Math.abs(window.scrollY - from) > 60 && close();
    window.addEventListener("keydown", key, true);
    window.addEventListener("pointerdown", down, true);
    window.addEventListener("scroll", scroll);
    return () => {
      window.removeEventListener("keydown", key, true);
      window.removeEventListener("pointerdown", down, true);
      window.removeEventListener("scroll", scroll);
    };
  }, []);

  // the first definition takes the focus, for the keyboard, once the card is placed (hidden, it can't)
  const placed = style.visibility !== "hidden";
  useEffect(() => {
    if (placed) box.current?.querySelector<HTMLElement>("a.code-nav-item, .code-nav-refs")?.focus({ preventScroll: true });
  }, [res, placed, refs]);

  // the name clicked, marked in the code while its card shows (not for a keyword: no card); where the
  // browser has no custom highlights, unmarked
  const shown = !!res || error || slow;
  useEffect(() => {
    if (!shown || !at.range || typeof Highlight === "undefined" || !CSS.highlights) return;
    CSS.highlights.set("code-nav", new Highlight(at.range));
    return () => void CSS.highlights.delete("code-nav");
  }, [shown]);

  const showReferences = () => {
    setRefs("loading");
    lookup<S["References"]>(ctx, "references", at).then(setRefs, () => setRefs("failed"));
  };

  if (!res && !error && !slow) return null;
  const where = (d: { path: string; line: number }) => (d.path === at.path ? (d.line === at.line ? "Here" : "This file") : d.path);
  const exact = res?.precision === "exact";
  const name = res?.name ?? at.name;
  return createPortal(
    <div ref={box} className="hover-card code-nav" style={style} role="dialog" aria-label={`Definitions of ${name}`}>
      <div className="code-nav-head">
        <code className="code-nav-name">{name}</code>
        {exact && res.index ? (
          <Link
            className="pill"
            to={`${ctx.web}/-/pipelines/${res.index.pipeline_iid}`}
            onClick={close}
            title={`From the code's index (${res.index.tool || "SCIP"}) made by pipeline #${res.index.pipeline_iid}, at ${res.index.commit.slice(0, 8)}: what the compiler resolved`}
          >
            Exact
          </Link>
        ) : (
          <span className="pill" title="Found by name with a parser, not by compiling the code: a name defined in several places gives them all, and imports are not followed">
            Search-based
          </span>
        )}
      </div>
      {error ? (
        <div className="code-nav-note">Could not look it up.</div>
      ) : !res ? (
        <div className="code-nav-note">
          <Spinner />
        </div>
      ) : refs ? (
        <References ctx={ctx} linkRef={at.linkRef} refs={refs} where={where} search={referencesLink(ctx, res.name!, res.language)} close={close} />
      ) : (
        <>
          {res.hover && (
            <div className="code-nav-hover">
              {res.hover.signature_html && (
                <pre className="code-nav-signature">
                  <code dangerouslySetInnerHTML={{ __html: res.hover.signature_html }} />
                </pre>
              )}
              {res.hover.documentation_html && <Markdown className="code-nav-doc" html={res.hover.documentation_html} />}
            </div>
          )}
          {res.definitions.length === 0 ? (
            <div className="code-nav-note">{exact ? "Defined outside the project." : `No definition found${res.this_file_only ? " in this file" : ""}.`}</div>
          ) : (
            <ul className="code-nav-list">
              {res.definitions.map((d) => (
                <li key={`${d.path}:${d.line}`}>
                  <Link className="code-nav-item" to={lineLink(ctx, at.linkRef, d)} onClick={close}>
                    <span className="code-nav-where">
                      <span className="ellipsis">{where(d)}</span>
                      <span className="faint small nowrap">
                        {d.kind} · line {d.line}
                      </span>
                    </span>
                    <code className="code-nav-text ellipsis" dangerouslySetInnerHTML={{ __html: d.html }} />
                  </Link>
                </li>
              ))}
            </ul>
          )}
          {res.this_file_only && <div className="code-nav-note faint small">Only this file was searched: the project's code is not indexed yet.</div>}
          {res.partial && <div className="code-nav-note faint small">{exact ? "The index was cut short: some of the code is not in it." : "Some files that may define it were not looked at."}</div>}
          <div className="code-nav-foot">
            {exact ? (
              <button type="button" className="code-nav-refs btn small ghost" onClick={showReferences}>
                <Search size={14} /> Find references
              </button>
            ) : (
              <Link className="code-nav-refs btn small ghost" to={referencesLink(ctx, res.name!, res.language)} onClick={close}>
                <Search size={14} /> Find references
              </Link>
            )}
            {!exact && ctx.p.can_push && indexerFor(res.language) && (
              <button type="button" className="link-btn small" onClick={() => onSetup(res.language ?? null)}>
                Make it exact
              </button>
            )}
          </div>
        </>
      )}
    </div>,
    document.body,
  );
}

/** The exact references of a symbol, in the card: the clicked file first. */
function References({
  ctx,
  linkRef,
  refs,
  where,
  search,
  close,
}: {
  ctx: Ctx;
  linkRef: string;
  refs: S["References"] | "loading" | "failed";
  where: (r: { path: string; line: number }) => string;
  /** Code search for the name: what is left when the index no longer covers the file. */
  search: string;
  close: () => void;
}) {
  if (refs === "loading")
    return (
      <div className="code-nav-note">
        <Spinner />
      </div>
    );
  if (refs === "failed") return <div className="code-nav-note">Could not list its references.</div>;
  if (refs.precision !== "exact")
    return (
      <div className="code-nav-foot">
        <Link className="code-nav-refs btn small ghost" to={search} onClick={close}>
          <Search size={14} /> Search for it
        </Link>
      </div>
    );
  const n = refs.references.length;
  return (
    <>
      <div className="code-nav-note faint small">{n === 0 ? "No reference in the project." : `${n}${refs.partial ? "+" : ""} reference${n === 1 ? "" : "s"}`}</div>
      {n > 0 && (
        <ul className="code-nav-list">
          {refs.references.map((r, i) => (
            // a line can name it twice
            <li key={i}>
              <Link className="code-nav-item" to={lineLink(ctx, linkRef, r)} onClick={close}>
                <span className="code-nav-where">
                  <span className="ellipsis">{where(r)}</span>
                  <span className="faint small nowrap">
                    {r.definition ? "definition · " : ""}line {r.line}
                  </span>
                </span>
                <code className="code-nav-text ellipsis" dangerouslySetInnerHTML={{ __html: r.html }} />
              </Link>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}
