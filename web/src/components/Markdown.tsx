import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import i18next from "i18next";
import { useTranslation } from "react-i18next";
import { TableOfContents } from "lucide-react";
import { useToast } from "../shell/toast";
import { Menu } from "./controls";
import { drawDiagram, NARROW, readableWidth, readDiagram, startsInMiddle } from "./diagrams";
import { DiagramFull } from "./DiagramFull";
import { COPY_FAILED_MS, copyText, selectText } from "./ui";

/** Markdown the server rendered and sanitized. Math (`$x$`, ```math) and Mermaid
 * diagrams are drawn here, loading KaTeX or Mermaid only on pages that have some. A code block
 * gets a button to copy it, a snippet of a file its "See all", a picture made for each theme shows the one of the theme picked here,
 * and a link to a section (`#install`) finds it, as on GitHub (its ids read `user-content-…`). */
export function Markdown({ html, className }: { html: string; className?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const { ok } = useToast();
  const goToSection = useGoToSection();
  const { key } = useLocation();
  const keyRef = useRef(key);
  keyRef.current = key;
  // the diagram open over the page, on a touch screen
  const [full, setFull] = useState<HTMLElement>();
  // a section gone to on this page is no arrival: nothing brings the reader back to it
  useEffect(() => {
    if (!jumped) return;
    jumped = false;
    arrived = key;
  }, [key]);
  useEffect(() => {
    const root = ref.current;
    if (!root) return;
    copyButtons(root);
    snippets(root);
    themePictures(root);
    watchTheme();
    void enhance(root);
    // once for each arrival on a page, by the first text that holds the section: not again
    // when a text changes (edited, fetched anew) under a reader who has moved on
    if (arrived === keyRef.current) return;
    const stop = revealHash(root);
    if (stop) arrived = keyRef.current;
    return stop;
  }, [html]);
  useEffect(() => {
    const root = ref.current;
    if (!root) return;
    const onClick = (e: MouseEvent) => {
      const t = e.target as Element;
      const tool = t.closest<HTMLButtonElement>(".mermaid-tool");
      const d = tool?.closest<HTMLElement>(".mermaid-diagram");
      if (tool && d) {
        const act = tool.dataset.act;
        if (act === "in") zoom(d, ZOOM.step);
        else if (act === "out") zoom(d, 1 / ZOOM.step);
        else if (act === "reset") place(d, 1, 0, 0);
        else if (act && PANS[act]) {
          const [z, x, y] = at(d);
          place(d, z, x + PANS[act][0], y + PANS[act][1]);
        } else if (act === "full") void (document.fullscreenElement === d ? document.exitFullscreen() : d.requestFullscreen());
        return;
      }
      const copy = t.closest<HTMLButtonElement>("button.code-copy");
      if (copy) return void copyCode(copy);
      // a tap on a drawing (not on a link in it), or on its button
      const touched = t.closest("a") ? null : t.closest<HTMLElement>(".mermaid-view, .mermaid-full")?.closest<HTMLElement>(".mermaid-diagram[data-touch]");
      if (touched) return setFull(touched);
      if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
      const a = t.closest<HTMLAnchorElement>("a[href^='#']");
      const frag = a?.getAttribute("href")?.slice(1);
      const el = frag && sectionOf(root, frag);
      if (!a || !frag || !el) return;
      e.preventDefault();
      goToSection(el, frag);
      // a heading's own link: its address, to share
      // (refused, the address bar holds it)
      if (a.classList.contains("anchor")) {
        const name = a.parentElement?.textContent?.trim();
        void copyText(location.href).then((copied) => copied && ok(name ? i18next.t("copy.link_to", { name }) : i18next.t("copy.link")));
      }
    };
    // an address typed or followed to a section of this text (of the first, when several
    // texts of a page have one of that name)
    const onHash = () => {
      const frag = location.hash.slice(1);
      const el = sectionOf(root, frag);
      if (el && el === sectionOf(document, frag)) el.scrollIntoView();
    };
    // the pointer on a diagram: `on` once it moved enough to be a drag
    type Drag = { d: HTMLElement; view: HTMLElement; id: number; sx: number; sy: number; x: number; y: number; on: boolean };
    let drag: Drag | null = null;
    const onDown = (e: PointerEvent) => {
      const view = (e.target as Element).closest<HTMLElement>(".mermaid-view");
      const d = view?.parentElement;
      if (!view || !d || e.button !== 0) return;
      if (e.pointerType === "touch" && !d.hasAttribute("data-moved") && document.fullscreenElement !== d) return;
      const [, x, y] = at(d);
      drag = { d, view, id: e.pointerId, sx: e.clientX, sy: e.clientY, x, y, on: false };
    };
    const onMove = (e: PointerEvent) => {
      if (!drag || e.pointerId !== drag.id) return;
      const dx = e.clientX - drag.sx;
      const dy = e.clientY - drag.sy;
      // a drag only once the pointer moved: a click stays one, on a diagram's link too
      if (!drag.on) {
        if (!e.buttons) return void (drag = null);
        // a finger moves more than a mouse during a tap
        if (Math.hypot(dx, dy) < (e.pointerType === "touch" ? 10 : 4)) return;
        drag.on = true;
        drag.view.setPointerCapture(e.pointerId);
        drag.d.toggleAttribute("data-dragging", true);
      }
      place(drag.d, at(drag.d)[0], drag.x + dx, drag.y + dy);
    };
    const onUp = (e: PointerEvent) => {
      if (!drag || e.pointerId !== drag.id) return;
      drag.d.removeAttribute("data-dragging");
      drag = null;
    };
    const onKey = (e: KeyboardEvent) => {
      const view = e.target as Element;
      // (on a touch screen they scroll it by themselves)
      const d = view.matches(".mermaid-diagram:not([data-touch]) > .mermaid-view") ? view.parentElement : null;
      if (!d || e.metaKey || e.ctrlKey || e.altKey) return;
      const [z, x, y] = at(d);
      const m = e.key.startsWith("Arrow") ? PANS[e.key.slice(5).toLowerCase()] : undefined;
      if (m) place(d, z, x + m[0], y + m[1]);
      else if (e.key === "+" || e.key === "=") zoom(d, ZOOM.step);
      else if (e.key === "-") zoom(d, 1 / ZOOM.step);
      else if (e.key === "0") place(d, 1, 0, 0);
      else return;
      e.preventDefault();
    };
    root.addEventListener("click", onClick);
    root.addEventListener("pointerdown", onDown);
    root.addEventListener("pointermove", onMove);
    root.addEventListener("pointerup", onUp);
    root.addEventListener("pointercancel", onUp);
    root.addEventListener("keydown", onKey);
    window.addEventListener("hashchange", onHash);
    return () => {
      root.removeEventListener("click", onClick);
      root.removeEventListener("pointerdown", onDown);
      root.removeEventListener("pointermove", onMove);
      root.removeEventListener("pointerup", onUp);
      root.removeEventListener("pointercancel", onUp);
      root.removeEventListener("keydown", onKey);
      window.removeEventListener("hashchange", onHash);
    };
  }, [goToSection, ok]);
  return (
    <>
      <div ref={ref} className={className} dangerouslySetInnerHTML={{ __html: html }} />
      {html.includes("language-mermaid") && <DiagramFull diagram={full} onClose={() => setFull(undefined)} />}
    </>
  );
}

/** What the server starts a text's ids with (render.rs `USER_CONTENT`). */
const USER = "user-content-";

/** The section a link to `#frag` means in `root`: a heading or an anchor of the text
 * (`#install` → `user-content-install`), or an element with that very id. */
function sectionOf(root: ParentNode, frag: string): HTMLElement | null {
  const name = decoded(frag);
  if (!name) return null;
  for (const n of new Set([name, name.toLowerCase()])) {
    const id = CSS.escape(n.startsWith(USER) ? n : USER + n);
    const el = root.querySelector<HTMLElement>(`[id="${id}"], a[name="${id}"]`);
    if (el) return el;
  }
  return root.querySelector<HTMLElement>(`[id="${CSS.escape(name)}"]`);
}

function decoded(frag: string) {
  try {
    return decodeURIComponent(frag);
  } catch {
    // a `%` of its own: the address as written
    return frag;
  }
}

/** The page (the router's `key`) whose section was last brought into view, and whether the
 * reader just went to one there by a link of the text or its outline. */
let arrived = "";
let jumped = false;

/** Show a section of a text: its address in the bar (replacing the page's, through the router:
 * what reads the address, a file's `#L5`, follows), the section at the top of the window. */
function useGoToSection() {
  const navigate = useNavigate();
  const loc = useLocation();
  const at = useRef(loc);
  at.current = loc;
  return useCallback(
    (el: Element, frag: string) => {
      jumped = true;
      navigate({ search: at.current.search, hash: `#${frag}` }, { replace: true, preventScrollReset: true, state: at.current.state });
      el.scrollIntoView();
    },
    [navigate],
  );
}

/** A page opened at a section (`…/shop#install`): that section, once the text is there, kept at
 * the top while what is above it settles (its images load), until the reader moves. */
function revealHash(root: HTMLElement): (() => void) | undefined {
  const frag = location.hash.slice(1);
  if (!frag) return;
  const el = sectionOf(root, frag);
  // the page's own (`#readme`) is not the text's
  const own = document.getElementById(decoded(frag));
  if (!el || (own && !root.contains(own))) return;
  el.scrollIntoView();
  const settle = new ResizeObserver(() => el.scrollIntoView());
  settle.observe(root);
  const moves = ["wheel", "touchstart", "keydown", "pointerdown"] as const;
  const stop = () => {
    settle.disconnect();
    clearTimeout(timer);
    for (const m of moves) window.removeEventListener(m, stop);
  };
  const timer = setTimeout(stop, 3000);
  for (const m of moves) window.addEventListener(m, stop, { passive: true });
  return stop;
}

const ZOOM = { step: 1.25, min: 0.25, max: 4 };
const PAN = 40; // px per arrow key or button
/** How much the content moves for each way to look (the view goes the other way). */
const PANS: Record<string, [number, number]> = { left: [PAN, 0], right: [-PAN, 0], up: [0, PAN], down: [0, -PAN] };

/** Show a diagram at zoom `z`, moved by x,y px (a CSS transform on its svg). */
function place(d: HTMLElement, z: number, x: number, y: number) {
  const svg = d.querySelector<SVGElement>(".mermaid-view > svg")!;
  // a diagram in a strip (its controls above, so they stay put) grows as it is zoomed
  const grows = z > 1 && d.hasAttribute("data-compact");
  const tall = grows ? Math.min(svg.clientHeight * z, window.innerHeight * 0.7) : 0;
  svg.parentElement!.style.height = tall ? `${tall}px` : ""; // not words: a CSS length
  d.dataset.zoom = String(z);
  d.dataset.x = String(x);
  d.dataset.y = String(y);
  const moved = z !== 1 || x !== 0 || y !== 0;
  d.toggleAttribute("data-moved", moved);
  svg.style.transform = moved ? `translate(${x}px, ${y}px) scale(${z})` : ""; // not words: a CSS transform
}
function at(d: HTMLElement) {
  return [Number(d.dataset.zoom ?? 1), Number(d.dataset.x ?? 0), Number(d.dataset.y ?? 0)] as const;
}
function zoom(d: HTMLElement, by: number) {
  const [z, x, y] = at(d);
  // a wide diagram, shrunk to the column, can still be read: to twice its own size
  const svg = d.querySelector<SVGSVGElement>(".mermaid-view > svg")!;
  const max = Math.max(ZOOM.max, (2 * svg.viewBox.baseVal.width) / svg.clientWidth || 0);
  // never below the current zoom: the limit drops as the drawing is shown larger
  const n = Math.min(Math.max(max, z), Math.max(ZOOM.min, z * by));
  place(d, n, (x * n) / z, (y * n) / z);
}

/** A button to copy each code block (not a diagram, math, or a suggested change, which have their
 * own). */
function copyButtons(root: HTMLElement) {
  for (const code of root.querySelectorAll<HTMLElement>("pre > code")) {
    const pre = code.parentElement!;
    if (pre.parentElement?.classList.contains("code-block")) continue;
    if (code.matches(".language-mermaid, [data-math-style], [class^='language-suggestion']")) continue;
    const box = document.createElement("div");
    box.className = "code-block";
    pre.replaceWith(box);
    box.append(pre);
    const b = document.createElement("button");
    b.type = "button";
    b.className = "icon-btn small-icon code-copy";
    b.title = i18next.t("copy.copy");
    b.setAttribute("aria-label", i18next.t("copy.code"));
    box.append(b);
  }
}

/** Lines of a file shown in a text, cut short: how many there are, in words (the server writes none). */
function snippets(root: HTMLElement) {
  for (const a of root.querySelectorAll<HTMLElement>(".snippet-more")) a.textContent = i18next.t("see_lines", { count: Number(a.dataset.count) });
}

async function copyCode(b: HTMLButtonElement) {
  const d = b.closest<HTMLElement>(".mermaid-diagram");
  const pre = d ? null : b.parentElement?.querySelector("pre");
  // without the block's last line break: a pasted command waits for Enter
  const copied = await copyText((d ? (d.dataset.source ?? "") : (pre?.textContent ?? "")).replace(/\n$/, ""));
  // refused: the code is selected, to copy by hand
  if (!copied && pre) selectText(pre.querySelector("code"));
  const word = copied ? i18next.t("copy.copied") : i18next.t("copy.code_failed");
  // the states `.copy-swap` takes too (`Copied`)
  b.dataset.copied = copied ? "copied" : "failed";
  b.title = word;
  b.setAttribute("aria-label", word);
  clearTimeout(Number(b.dataset.timer));
  b.dataset.timer = String(
    setTimeout(
      () => {
        delete b.dataset.copied;
        b.title = i18next.t("copy.copy");
        b.setAttribute("aria-label", i18next.t("copy.code"));
      },
      copied ? 1500 : COPY_FAILED_MS,
    ),
  );
}

/** A picture's source for one theme (`media="(prefers-color-scheme: dark)"`) follows the theme
 * picked here, not only the system's. */
function themePictures(root: ParentNode) {
  const picked = document.documentElement.dataset.theme;
  for (const s of root.querySelectorAll<HTMLSourceElement>("picture > source[media]")) {
    const scheme = (s.dataset.scheme ??= /prefers-color-scheme:\s*(dark|light)/.exec(s.media)?.[1] ?? "");
    if (!scheme) continue;
    // not words: a media query
    const media = picked === "dark" || picked === "light" ? (picked === scheme ? "all" : "not all") : `(prefers-color-scheme: ${scheme})`;
    if (s.media !== media) s.media = media;
  }
}

let watching = false;
/** Pictures and diagrams change with the theme picked (theme.tsx sets `data-theme`, or removes it for the
 * system's), diagrams with the system's too. */
function watchTheme() {
  if (watching) return;
  watching = true;
  new MutationObserver(() => {
    themePictures(document);
    redrawAll();
  }).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", redrawAll);
}

/** A text's sections, to go to one: a menu of its headings (a long README's, as on GitHub),
 * from three of them on. */
export function Outline({ html }: { html: string }) {
  const { t } = useTranslation();
  const heads = useMemo(() => {
    const doc = new DOMParser().parseFromString(html, "text/html");
    return Array.from(doc.querySelectorAll<HTMLElement>("h1[id], h2[id], h3[id], h4[id], h5[id], h6[id]"), (h) => ({
      id: h.id,
      level: Number(h.tagName[1]),
      text: h.textContent?.trim() ?? "",
    })).filter((h) => h.text);
  }, [html]);
  const goToSection = useGoToSection();
  if (heads.length < 3) return null;
  const top = Math.min(...heads.map((h) => h.level));
  return (
    <Menu
      trigger={
        <button type="button" className="icon-btn small-icon" title={t("outline")} aria-label={t("outline")}>
          <TableOfContents size={16} />
        </button>
      }
      items={heads.map((h) => ({
        label: (
          <span className="outline-item ellipsis" style={{ paddingLeft: (h.level - top) * 14 }}>
            {h.text}
          </span>
        ),
        onSelect: () => {
          const el = document.getElementById(h.id);
          if (el) goToSection(el, h.id.startsWith(USER) ? h.id.slice(USER.length) : h.id);
        },
      }))}
    />
  );
}

/** Typeset the math and draw the diagrams under `root` (idempotent). */
export async function enhance(root: HTMLElement) {
  const math = Array.from(root.querySelectorAll<HTMLElement>("[data-math-style]"));
  if (math.length) {
    const [{ default: katex }] = await Promise.all([import("katex"), import("katex/dist/katex.min.css")]);
    for (const el of math) {
      if (!el.isConnected) continue;
      const display = el.dataset.mathStyle === "display";
      // ```math is <pre><code>: the whole block goes
      const target = el.tagName === "CODE" && el.parentElement?.tagName === "PRE" ? el.parentElement : el;
      const out = document.createElement(display ? "div" : "span");
      out.className = display ? "math-display" : "math-inline";
      katex.render(el.textContent ?? "", out, { displayMode: display, throwOnError: false, trust: false, maxSize: 50, maxExpand: 1000 });
      target.replaceWith(out);
    }
  }
  for (const code of root.querySelectorAll<HTMLElement>("pre > code.language-mermaid")) {
    const pre = code.parentElement!;
    const source = code.textContent;
    try {
      await readDiagram(source);
      if (pre.isConnected) putDiagram(pre, source);
    } catch (e) {
      pre.classList.add("mermaid-error");
      pre.title = i18next.t("bad_diagram", { error: e instanceof Error ? e.message : String(e) });
    }
  }
}

/** What draws each diagram again: its column has another width, the theme changed. */
const redraws = new WeakMap<Element, () => void>();
const redrawAll = () => document.querySelectorAll(".mermaid-diagram").forEach((d) => redraws.get(d)?.());

/** A diagram in the place of its code. With a mouse, its controls come over it as it is pointed at; a touch screen
 *  has the drawing alone, which scrolls sideways when it could not be read in the column, and opens over the whole page. */
function putDiagram(pre: HTMLElement, source: string) {
  // (not `hover: none`: some phones with a pen say that they hover)
  const touch = window.matchMedia("(pointer: coarse)").matches;
  const box = document.createElement("div");
  box.className = "mermaid-diagram";
  box.dataset.source = source;
  box.toggleAttribute("data-touch", touch);
  const view = document.createElement("div");
  view.className = "mermaid-view";
  view.tabIndex = 0;
  view.setAttribute("role", "group");
  view.setAttribute("aria-label", i18next.t(touch ? "diagram.name" : "diagram.view"));
  // the browser's own drag of a link would take the pointer from a pan
  view.addEventListener("dragstart", (e) => e.preventDefault());
  box.append(view, touch ? fullButton() : controls());
  let room = pre.offsetWidth;
  let drawing: SVGSVGElement;
  // the drawing at its place: after it is drawn, and when its column changes
  const settle = () => {
    if (touch) {
      const wide = readableWidth(drawing, room);
      const scrolled = !!drawing.style.minWidth;
      drawing.style.minWidth = wide ? `${wide}px` : ""; // not words: a CSS length
      if (!scrolled && room < NARROW && startsInMiddle(drawing)) view.scrollLeft = (view.scrollWidth - view.clientWidth) / 2;
    } else {
      // too short for both groups of controls one above the other: they are in one row, over it
      box.toggleAttribute("data-compact", drawing.clientHeight < 150);
      // the view's height follows the drawing's new size (a resize, full screen)
      place(box, ...at(box));
    }
  };
  const draw = () => {
    drawing = drawDiagram(view, source, room);
    settle();
  };
  drawing = drawDiagram(view, source, room);
  pre.replaceWith(box);
  settle();
  redraws.set(box, draw);
  new ResizeObserver(() => {
    const now = box.clientWidth;
    // in what is folded, or a tab that does not show
    if (!now) return;
    // a narrow column has a drawing of its own, made for its very width
    const again = now !== room && (now < NARROW || (room > 0 && room < NARROW));
    room = now;
    if (again) requestAnimationFrame(draw);
    else settle();
  }).observe(box);
}

function controls() {
  const label = {
    in: i18next.t("diagram.zoom_in"),
    out: i18next.t("diagram.zoom_out"),
    reset: i18next.t("diagram.reset"),
    full: i18next.t("diagram.fullscreen"),
    up: i18next.t("diagram.up"),
    down: i18next.t("diagram.down"),
    left: i18next.t("diagram.left"),
    right: i18next.t("diagram.right"),
  };
  const tool = (act: keyof typeof label) => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "icon-btn small-icon mermaid-tool";
    b.dataset.act = act;
    b.title = label[act];
    b.setAttribute("aria-label", label[act]);
    return b;
  };
  // as on GitHub: full screen and copy at the top right, the zoom and move pad at the bottom right
  const tools = document.createElement("div");
  tools.className = "mermaid-tools";
  if (document.fullscreenEnabled) tools.append(tool("full"));
  const copy = document.createElement("button");
  copy.type = "button";
  copy.className = "icon-btn small-icon code-copy";
  copy.title = i18next.t("copy.copy");
  copy.setAttribute("aria-label", i18next.t("copy.code"));
  tools.append(copy);
  const pad = document.createElement("div");
  pad.className = "mermaid-pad";
  pad.setAttribute("role", "toolbar");
  pad.setAttribute("aria-label", i18next.t("diagram.tools"));
  pad.append(tool("in"), tool("up"), tool("out"), tool("left"), tool("reset"), tool("right"), tool("down"));
  const both = document.createElement("div");
  both.className = "mermaid-controls";
  both.append(tools, pad);
  return both;
}

/** A touch screen's one control: a tap on the drawing does the same, but nothing would say so. */
function fullButton() {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "link-btn mermaid-full";
  b.textContent = i18next.t("diagram.fullscreen");
  return b;
}
