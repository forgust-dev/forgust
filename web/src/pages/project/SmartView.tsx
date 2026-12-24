import { Fragment, createContext, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, ReactNode, Ref } from "react";
import { keepPreviousData, useQuery, useQueryClient } from "../../api/query";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Boxes,
  ChevronLeft,
  ChevronRight,
  CircleAlert,
  FileCode,
  FileText,
  HandHeart,
  History as HistoryIcon,
  Hourglass,
  Loader2,
  Maximize2,
  Minimize2,
  Pause,
  Pencil,
  Play,
  Search,
  ShieldAlert,
  Users,
  Workflow,
  X,
  Zap,
  type LucideIcon,
} from "lucide-react";
import {
  Background,
  BackgroundVariant,
  BaseEdge,
  Controls,
  EdgeLabelRenderer,
  Handle,
  MiniMap,
  Position,
  ReactFlow,
  ReactFlowProvider,
  getBezierPath,
  getViewportForBounds,
  useReactFlow,
  type Edge as FlowEdge,
  type EdgeProps,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import "@xyflow/react/dist/base.css";
import ELK from "elkjs/lib/elk.bundled.js";
import type { ElkExtendedEdge, ElkNode } from "elkjs/lib/elk-api";
import { api, qs, refLink, type S } from "../../api/client";
import { ago, day as dayOf, inLocale, listed as listedAnd } from "../../words";
import { AS_TYPED, Avatar, Empty, ListHead, Q, Spinner, UserLink, authorOf, awaiting, type Tone } from "../../components/ui";
import { Segmented, Select } from "../../components/controls";
import { percent } from "../../components/numbers";
import { fetchers, keys } from "../../prefetch";
import { isLeaving } from "../../shell/arrive";
import { readPref, writePref } from "../../shell/theme";
import { useAct } from "../../shell/toast";
import { useNarrow } from "../../shell/media";
import { glideTo } from "../../shell/scroll";
import { useSession } from "../../session";
import { composing } from "../../shell/platform";
import type { AssayEdit } from "./assayToml";
import { BlockMark, kindAndRole, kindColor, kindName, kindWord, preloadLogos, roleWord } from "./blockMark";
import { blockTitle, blockTo, linkVerb, ownerPath } from "./blocks";
import { BrokenBand, whatFails, type Broken } from "./broken";
import { useTags } from "./Code";
import { StatusIcon, duration, statusWord } from "./ci/Status";
import { Failure } from "./ci/Tests";
import { SeverityBadge } from "./severity";
import { NoMap } from "./mapWords";
import { MrDoes, MrSays } from "./MrSmartMap";
import { mrMap, useLiveUpdates, useMrBlocks, useMrSmart } from "./mrQueries";
import { PartsKey, PartsView, fits, useBlocksNow, type BlocksNow } from "./parts";
import { onMap, type MapMark, type MapWire, type MrSmart, type OnMap } from "./mrSmart";
import { chapterTitle, linkKey, replay, size, stories, storyOf, type Chapter, type Event, type Step, type Told } from "./mapHistory";
import type { Ctx } from "./Project";

// read as it is said, in the language chosen then: what shows it calls `useTranslation`
const say = i18next.getFixedT(null, "smartView");
/** A count as the language chosen writes it: `1,204`. */
const num = (n: number) => n.toLocaleString(i18next.language);

type Block = S["MapBlock"];
/** The open merge requests that may break a block, by its id: amber on the map until somebody who
 *  knows it approves. */
type Risks = Map<string, S["MrListItem"][]>;
/** The blocks' jobs as they last ran, by the name the blocks give them: a `matrix` makes several
 *  of one. Those that have not run on the branch are not there. */
type Jobs = Map<string, S["MapJob"][]>;
/** A link, or a block's parent holding it (`part`). */
type Edge = { from: string; to: string; kind: S["MapLinkKind"] | "part"; inferred: boolean; via: string };

// a card, and the margin around what a block holds
const W = 204;
const H = 92;
const INSET = 12;
/** Under this zoom the cards' text is too small to read: the graph overflows the frame instead,
 *  from its start (what needs the rest, on the left), and pans. */
const READABLE = 0.8;
/** How far the canvas zooms out and in, its buttons and its fit too. */
const ZOOM = { min: 0.2, max: 1.5 };
/** How close it comes to the blocks of a merge request, when they all fit: read at a glance. */
const CLOSEST = 1.15;
/** How long the view glides to a change of a history's step out of sight. */
const GLIDE = 300;

/** The curve `cubic-bezier(x1, y1, x2, y2)` as a function of time (0 to 1): for the motion CSS does
 *  not run, the view's own. */
function bezier(x1: number, y1: number, x2: number, y2: number): (t: number) => number {
  const cx = 3 * x1;
  const bx = 3 * (x2 - x1) - cx;
  const ax = 1 - cx - bx;
  const cy = 3 * y1;
  const by = 3 * (y2 - y1) - cy;
  const ay = 1 - cy - by;
  const x = (s: number) => ((ax * s + bx) * s + cx) * s;
  const y = (s: number) => ((ay * s + by) * s + cy) * s;
  const slope = (s: number) => (3 * ax * s + 2 * bx) * s + cx;
  return (t) => {
    // the curve's parameter at that time: Newton's steps, else halving
    let s = t;
    for (let i = 0; i < 8; i++) {
      const off = x(s) - t;
      if (Math.abs(off) < 1e-6) return y(s);
      const d = slope(s);
      if (Math.abs(d) < 1e-6) break;
      s -= off / d;
    }
    let [lo, hi] = [0, 1];
    s = t;
    while (hi - lo > 1e-6) {
      if (x(s) < t) lo = s;
      else hi = s;
      s = (lo + hi) / 2;
    }
    return y(s);
  };
}
/** `--ease-in-out` (styles.css): what moves on screen. */
const EASE_IN_OUT = bezier(0.77, 0, 0.175, 1);
/** The frame is as tall as the graph at the zoom it opens at, within these (the most: a share of
 *  the window's height). */
const FRAME_MIN = 440;
const FRAME_MAX = 0.72;
/** Around the graph in the frame. */
const MARGIN = 20;
/** The details over the frame's right side (styles.css). */
const PANEL = 340;
/** The frame's bottom-left corner, which the zoom buttons take (React Flow's 15px margin, then
 *  30 by 86px: styles.css), React Flow's credit under them (64px wide), and the minimap beside
 *  them (122px wide, 58px from the corner), with a few pixels around: where the canvas opens, no
 *  block is under them. */
const CORNER = { w: 64 + 8, h: 15 + 86 + 8 };
const CORNER_MAP = { w: 15 + 58 + 122 + 8, h: 15 + 86 + 8 };
/** Narrower than this (a phone), the blocks are a list: a graph would be mostly out of sight. */
const LIST_BELOW = 560;

/** A phone's list, by what the blocks are: what runs first, the data last. */
const GROUPS: [name: "services" | "images" | "infrastructure" | "code" | "schemas" | "ci_docs" | "other", kinds: S["MapKind"][]][] = [
  ["services", ["service"]],
  ["images", ["docker"]],
  ["infrastructure", ["helm", "kubernetes", "ansible", "terraform", "pulumi"]],
  ["code", ["rust", "node", "python", "go", "code"]],
  ["schemas", ["migrations"]],
  ["ci_docs", ["ci", "docs"]],
  ["other", ["other"]],
];
/** That one person knows a block only says something once it changed this many times. */
const SOLO_FROM = 5;
const solo = (b: Block) => b.bus_factor === 1 && b.people.reduce((n, p) => n + p.commits, 0) >= SOLO_FROM;

/** Full screen (the last button of the Smart View's bar): the page over the whole screen, and its
 *  canvas as tall as the room left under what is above it. */
const FullScreen = createContext(false);
/** The room kept under a canvas in full screen. */
const FULL_FOOT = 16;

/** A block's title: its name, but its id when the name is only its path (an image, a schema). */
const title = blockTitle;
const where = (path: string) => (path === "." ? say("whole") : path);
const place = (b: Block) =>
  b.roots.length
    ? where(b.roots[0].path) + (b.roots.length > 1 ? ` +${b.roots.length - 1}` : "")
    : (b.image?.replace(/@sha256:[0-9a-f]+$/, "") ?? b.manifests.map((m) => m.path).join(", "));

/** The project's code as blocks (what is built, run or deployed apart), what each needs, and
 *  the people to ask: the latest map the server made of the default branch, or, from a merge
 *  request (`?mr=`), of its head once it has one. */
export function SmartView({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["smartView", "blocks"]);
  const [params, setParams] = useSearchParams();
  const mr = params.get("mr");
  const of = mr && /^\d+$/.test(mr) ? mr : undefined;
  const iid = of ? Number(of) : undefined;
  // the map, and where its blocks go: laid out with it, so that the page comes in at once
  const q = useQuery({
    queryKey: ["map", ctx.p.id, of ?? ""],
    queryFn: async ({ client }) => {
      // a merge request's blocks may ask for its map too: one download
      const map = iid === undefined ? api.get<S["SmartView"]>(`${ctx.base}/map`) : client.fetchQuery({ ...mrMap(ctx, iid), staleTime: 0 });
      // with the blocks' logos, a chunk of their own
      const [view] = await Promise.all([map, preloadLogos()]);
      return { view, map: view.map ?? null, lay: view.map ? await plan(view.map) : null };
    },
    staleTime: 30_000,
    // a commit is being mapped: its map comes in when it is done
    refetchInterval: (query) => (query.state.data?.view.run?.state === "pending" ? 4000 : false),
  });
  // a merge request over it, asked for with the map: all come in at once, and live (an approval takes
  // an alert away); one that cannot be read leaves the map as it is
  useLiveUpdates(ctx.p.id);
  const m = useQuery({ queryKey: keys.mr(ctx.p.id, iid!), queryFn: () => fetchers.mr(ctx.p.id, iid!), enabled: iid !== undefined });
  const blocks = useMrBlocks(ctx, iid);
  const smart = useMrSmart(ctx, m.data);
  // what is broken on the default branch, with its map too: where it opens; and what the open
  // merge requests change and may break
  const going = useBlocksNow(ctx, iid === undefined);
  const { now } = going;
  const risks: Risks = now.risks;
  const waiting = going.waiting;
  const [words, setWords] = useState("");
  // the blocks the words find, in the order the graph shows them
  const found = useMemo(() => (q.data?.map && q.data.lay && words.trim() ? findBlocks(q.data.map, q.data.lay, words) : null), [q.data, words, t]);
  const map = q.data?.map;
  // the main parts (the default branch's alone), else every block; what the address asks, else the
  // parts unless the block it names is none of theirs, or the map of then is asked
  const parts = !of && map?.parts ? map.parts : null;
  const asked = params.get("view");
  const chosen = params.get("block");
  const partOf = (id: string | null) => (id ? parts?.parts.find((p) => p.blocks.includes(id))?.id : undefined);
  const tab: Tab = !parts || ["history", "share", "impact"].some((k) => params.has(k)) ? "all" : asked === "all" || asked === "parts" ? asked : !chosen || partOf(chosen) ? "parts" : "all";
  const setTab = (to: Tab) =>
    setParams(
      (n) => {
        const next = new URLSearchParams(n);
        next.set("view", to);
        for (const k of ["history", "share", "impact"]) next.delete(k);
        // a block none of the parts stands for is not on their picture
        if (to === "parts" && !partOf(next.get("block"))) next.delete("block");
        return next;
      },
      { replace: true },
    );
  // what the words find on the tab shown: the parts that stand for the blocks found, or the blocks
  const hits = tab === "parts" && parts && found ? parts.parts.filter((p) => p.blocks.some((id) => found.includes(id))).map((p) => p.id) : found;
  // Enter: the next one found is chosen, and brought into view
  const next = () => {
    if (!hits?.length) return;
    const at = hits.indexOf((tab === "parts" ? partOf(chosen) : chosen) ?? "");
    const id = hits[(at + 1) % hits.length];
    setParams(
      (now) => {
        const n = new URLSearchParams(now);
        n.set("block", id);
        return n;
      },
      { replace: true },
    );
  };
  // how wide the page is: the parts' columns, or their cards one under the other
  const [page, width] = useWidth();
  // a single part, or none: nothing to find among them
  const find = !!map?.blocks.length && !(tab === "parts" && parts && (parts.says === "single" || parts.says === "nothing")) && (
    <FindBlock value={words} onChange={setWords} found={hits?.length ?? 0} onNext={next} part={tab === "parts"} />
  );
  // the parts' columns, or one card under the other where they have no room
  const listed = !parts || !fits(parts, width);
  // what each commit of the default branch changed to the map (the map below reads it too: one
  // request), and the blocks only one person knows: each opens a view of all the blocks, one at a time
  const history = useQuery({
    queryKey: ["map-history", ctx.p.id, map?.commit],
    queryFn: () => api.get<S["MapHistory"]>(`${ctx.base}/map/history`),
    staleTime: 60_000,
    placeholderData: keepPreviousData,
    enabled: !!map && !of,
  });
  const changes = !of && history.data?.chapters.length ? history.data : null;
  const alone = !of && map ? map.blocks.filter(solo).length : 0;
  const past = params.has("history");
  const sharing = params.get("share") === "1";
  const show = (key: "history" | "share", value: string | null) =>
    setParams(
      (n) => {
        const next = new URLSearchParams(n);
        next.delete("history");
        next.delete("share");
        if (value) {
          next.set(key, value);
          next.set("view", "all");
        }
        return next;
      },
      { replace: true },
    );
  // full screen: the page in a window over the site, the site dimmed around it (you are still on
  // the site, in a view of it) and out of reach of the keys and screen readers,
  // still under it; left by the same button, Esc (a block chosen closes first, MapView) or a click
  // around it, the keys back on the button when they were left nowhere
  const [full, setFull] = useState(false);
  const panel = useRef<HTMLDivElement | null>(null);
  const shade = useRef<HTMLDivElement | null>(null);
  const toggle = useRef<HTMLButtonElement | null>(null);
  const setPage = useCallback(
    (el: HTMLDivElement | null) => {
      page(el);
      panel.current = el;
    },
    [page],
  );
  useEffect(() => {
    const el = panel.current;
    if (!full || !el) return;
    const undo = inertAround(el, [shade.current]);
    // the site under it stays still, as wide as it was (a scrollbar's place kept)
    const html = document.documentElement;
    const was = { overflow: html.style.overflow, gutter: html.style.scrollbarGutter };
    if (window.innerWidth > html.clientWidth) html.style.scrollbarGutter = "stable";
    html.style.overflow = "hidden";
    return () => {
      undo();
      html.style.overflow = was.overflow;
      html.style.scrollbarGutter = was.gutter;
    };
  }, [full]);
  useEffect(() => {
    const el = panel.current;
    if (!full || !el) return;
    // what opens over it (a menu, a confirm, Ctrl+K) keeps its own Esc
    const esc = (e: KeyboardEvent) => {
      const at = e.target instanceof Node ? e.target : null;
      if (e.key === "Escape" && !e.defaultPrevented && !composing(e) && !chosen && (!at || at === document.body || el.contains(at))) setFull(false);
    };
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [full, chosen]);
  const wasFull = useRef(false);
  useEffect(() => {
    if (wasFull.current && !full && (!document.activeElement || document.activeElement === document.body)) toggle.current?.focus();
    wasFull.current = full;
  }, [full]);
  return (
    <>
      {full && <div className="smart-shade" ref={shade} aria-hidden onClick={() => setFull(false)} />}
      <div
        className={`stack smart-view${full ? " full" : ""}`}
        ref={setPage}
        role={full ? "dialog" : undefined}
        aria-modal={full || undefined}
        aria-label={full ? t("title") : undefined}
      >
        <ListHead title={t("title")} sub={ctx.p.description || t("sub")} />
        <Q q={q}>
          {({ view, map, lay }) =>
            waiting || (of && (awaiting(m) || awaiting(blocks))) ? (
              <Spinner />
            ) : (
              <FullScreen.Provider value={full}>
                <RunNote ctx={ctx} view={view} />
                {/* one bar: what to show, the views of all the blocks, finding one, full screen */}
                {map && map.blocks.length > 0 && (
                  <div className="parts-bar smart-tools">
                    {parts && (
                      <Segmented<Tab>
                        label={t("bar.show")}
                        value={tab}
                        onChange={setTab}
                        options={[
                          { value: "parts", label: t("bar.main") },
                          {
                            value: "all",
                            label: (
                              <>
                                {t("bar.all")} <span className="tab-count">{num(map.blocks.length)}</span>
                              </>
                            ),
                          },
                        ]}
                      />
                    )}
                    {changes && (
                      <button
                        type="button"
                        className="btn"
                        aria-pressed={past}
                        aria-label={t("bar.history_label", { count: changes.chapters.length })}
                        title={t("bar.history_hint", { count: changes.chapters.length, month: month(changes.start?.at ?? changes.chapters[0].at) })}
                        onClick={() => show("history", past ? null : changes.chapters[changes.chapters.length - 1].commit)}
                      >
                        <HistoryIcon size={14} aria-hidden />
                        {t("bar.history")}
                        <span className="tab-count">{num(changes.chapters.length)}</span>
                      </button>
                    )}
                    {alone > 0 && (
                      <button
                        type="button"
                        className="btn"
                        aria-pressed={sharing}
                        aria-label={t("bar.alone_label", { count: alone })}
                        title={t("bar.alone_hint")}
                        onClick={() => show("share", sharing ? null : "1")}
                      >
                        <HandHeart size={14} aria-hidden />
                        {t("bar.alone")}
                        <span className="tab-count">{num(alone)}</span>
                      </button>
                    )}
                    <span className="grow" />
                    {find}
                    <button
                      type="button"
                      ref={toggle}
                      className="btn"
                      aria-label={t(full ? "bar.exit" : "bar.full")}
                      title={t(full ? "bar.exit_hint" : "bar.full")}
                      onClick={() => setFull(!full)}
                    >
                      {full ? <Minimize2 size={14} aria-hidden /> : <Maximize2 size={14} aria-hidden />}
                      <span className="hide-narrow">{t(full ? "bar.exit" : "bar.full")}</span>
                    </button>
                  </div>
                )}
                {/* the key of the parts' picture, a line of its own: nothing in it is a button */}
                {parts && map && tab === "parts" && parts.says !== "single" && parts.says !== "nothing" && (
                  <PartsKey arrows={!listed && parts.needs.length > 0} faces={map.blocks.some((b) => parts.parts.some((p) => p.id === b.id) && (b.people.length > 0 || b.owners.length > 0))} />
                )}
                {map && lay && (
                  <MapView
                    ctx={ctx}
                    gitRef={map.ref}
                    map={map}
                    lay={lay}
                    found={found}
                    words={words}
                    broken={going.broken.data}
                    risks={risks}
                    now={now}
                    tab={tab}
                    listed={listed}
                    toAll={() => setTab("all")}
                    mr={of}
                    over={m.data && smart && { m: m.data, s: smart }}
                  />
                )}
              </FullScreen.Provider>
            )
          }
        </Q>
      </div>
    </>
  );
}

/** What the Smart View shows: the main parts, or every block. */
type Tab = "parts" | "all";

/** A reason that ends a sentence, with its full stop: the server's have none, but one may quote
 *  an error that has, or be cut short ("…"). */
const sentenceEnd = (s: string) => {
  const t = s.trimEnd();
  return /[.!?…]$/.test(t) ? t : `${t}.`;
};

/** What stands between the page and an up-to-date map: the Smart View is off, a commit is being
 *  mapped, or the last one could not be. Nothing when the map shown is the latest. */
function RunNote({ ctx, view }: { ctx: Ctx; view: S["SmartView"] }) {
  const { t } = useTranslation("smartView");
  if (!view.enabled) return <TurnOn ctx={ctx} available={view.available} />;
  const run = view.run;
  if (!run) {
    return view.map ? null : <Empty>{t("run.no_map")}</Empty>;
  }
  const commit = run.commit.slice(0, 8);
  if (run.state === "pending") {
    return (
      <div className="banner info" role="status">
        <Loader2 size={16} className="spin" aria-hidden />
        <span className="grow">
          {view.map ? <Trans t={t} i18nKey="run.newer" values={{ commit }} components={{ code: <code /> }} /> : t("run.pending")}
        </span>
      </div>
    );
  }
  return (
    <div className="banner danger" role="alert">
      <AlertTriangle size={16} />
      <span className="grow">
        <Trans t={t} i18nKey={run.error ? "run.failed_why" : "run.failed"} values={{ commit, why: run.error ? sentenceEnd(run.error) : "" }} components={{ code: <code /> }} />
        {view.map && ` ${t("run.earlier")}`}
      </span>
    </div>
  );
}

/** The Smart View off: what it shows once on, and turning it on from here. */
function TurnOn({ ctx, available }: { ctx: Ctx; available: boolean }) {
  const { t } = useTranslation("smartView");
  const qc = useQueryClient();
  const [busy, setBusy] = useState(false);
  const run = useAct(() => {
    qc.invalidateQueries({ queryKey: ["smart-view-settings", ctx.p.id] });
    return qc.invalidateQueries({ queryKey: ["map", ctx.p.id] });
  });
  const on = async () => {
    setBusy(true);
    await run(() => api.put(`/projects/${ctx.p.id}/smart_view`, { enabled: true }), t("off.done"));
    setBusy(false);
  };
  return (
    <section className="smart-off" aria-labelledby="smart-off">
      {[0, 1].map((side) => (
        <div key={side} className="smart-off-side" aria-hidden>
          {[0, 1, 2].map((i) => (
            <span key={i} className="smart-off-card">
              <i />
              <b />
              <s />
            </span>
          ))}
        </div>
      ))}
      <div className="smart-off-words">
        <h2 id="smart-off">{t("off.title", { name: ctx.p.name })}</h2>
        <p>{t("off.text")}</p>
        {!available ? (
          <p className="muted small">{t("off.unavailable")}</p>
        ) : ctx.p.can_admin ? (
          <>
            <button type="button" className="btn primary large" disabled={busy} aria-busy={busy} onClick={on}>
              {t("off.turn_on")}
            </button>
            <p className="muted small">{t("off.note")}</p>
          </>
        ) : (
          <p className="muted small">{t("off.maintainer")}</p>
        )}
      </div>
    </section>
  );
}

/** Words that find blocks by their name, what they are for, where they are or what they are. */
function FindBlock({ value, onChange, found, onNext, part }: { value: string; onChange: (v: string) => void; found: number; onNext: () => void; part?: boolean }) {
  const { t } = useTranslation("smartView");
  return (
    <label className="search-field smart-find">
      <Search size={14} aria-hidden />
      <input
        type="search"
        value={value}
        placeholder={t(part ? "find.part" : "find.block")}
        aria-label={t(part ? "find.part" : "find.block")}
        {...AS_TYPED}
        aria-description={t("find.keys")}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={(e) => {
          if (composing(e)) return;
          if (e.key === "Enter") {
            e.preventDefault();
            onNext();
          } else if (e.key === "Escape" && value) {
            // the words go, not the block chosen
            e.preventDefault();
            onChange("");
          }
        }}
      />
      {value.trim() && (
        <span className="smart-find-count" aria-live="polite">
          {found ? t(part ? "count.parts" : "count.blocks", { count: found }) : t("find.none")}
        </span>
      )}
    </label>
  );
}

/** The blocks with all of `words` in their id, name, description, roots, image or kind: those
 *  named so first, then those for or at it, then those that are it; each in the graph's order
 *  (left to right, top to bottom, then those linked to none). */
function findBlocks(map: S["RepoMap"], lay: Plan, words: string): string[] {
  const want = words.toLowerCase().split(/\s+/).filter(Boolean);
  const rank = new Map([...lay.order, ...lay.loose].map((id, i) => [id, i]));
  const has = (parts: string[]) => {
    const text = parts.join(" ").toLowerCase();
    return want.every((w) => text.includes(w));
  };
  const score = (b: Block) => {
    const name = [b.id, b.name];
    const about = [...name, b.description ?? "", ...b.roots.map((r) => r.path), b.image ?? ""];
    return has(name) ? 0 : has(about) ? 1 : has([...about, kindName(b), b.role ? roleWord(b.role) : ""]) ? 2 : -1;
  };
  return map.blocks
    .map((b) => ({ id: b.id, score: score(b) }))
    .filter((x) => x.score >= 0)
    .sort((a, b) => a.score - b.score || (rank.get(a.id) ?? 0) - (rank.get(b.id) ?? 0))
    .map((x) => x.id);
}

/** What depends on `ids`, directly or through others, nearest first, each with the block of the
 *  chain it needs (none when it needs one of `ids` itself). A block holding another changes with
 *  it: a crate with its schema. */
function dependents(edges: Edge[], ids: string[]): Map<string, string | null> {
  const users = new Map<string, string[]>();
  for (const e of edges) users.set(e.to, [...(users.get(e.to) ?? []), e.from]);
  const out = new Map<string, string | null>();
  const start = new Set(ids);
  let wave = ids;
  while (wave.length) {
    const next: string[] = [];
    for (const id of wave) {
      for (const u of users.get(id) ?? []) {
        if (start.has(u) || out.has(u)) continue;
        out.set(u, start.has(id) ? null : id);
        next.push(u);
      }
    }
    wave = next;
  }
  return out;
}

type MapViewProps = {
  ctx: Ctx;
  gitRef: string;
  map: S["RepoMap"];
  lay: Plan;
  found: string[] | null;
  words: string;
  /** The blocks broken now, the last to break first; none told over a merge request's map. */
  broken?: S["BrokenBlocks"];
  /** What the open merge requests may break; none told over a merge request's map. */
  risks?: Risks;
  /** What is going on with the blocks now: what the main parts say of themselves. */
  now: BlocksNow;
  /** The main parts, or every block. */
  tab: Tab;
  /** The parts' columns have no room: their cards one under the other. */
  listed: boolean;
  toAll: () => void;
  /** The merge request the map is asked for (`?mr=`), by its number, and what it does to the map once
   *  it could be read. */
  mr?: string;
  over?: { m: S["MrDetail"]; s: MrSmart };
};

function MapView({ ctx, gitRef, map, lay, found, words, broken: brokenNow, risks, now: going, tab, listed, toAll, mr, over }: MapViewProps) {
  const { t } = useTranslation(["smartView", "blocks"]);
  const [params, setParams] = useSearchParams();
  const byId = useMemo(() => new Map(map.blocks.map((b) => [b.id, b])), [map]);
  const [main, room] = useWidth();
  const list = room > 0 && room < LIST_BELOW;
  const asked = params.get("block");
  const chosen = asked && byId.has(asked) ? asked : null;
  // the chain: everything that depends on the chosen block lights up, not only what is near it
  const chain = !!chosen && params.get("impact") === "1";
  // what a merge request does to it, and the blocks it is about
  const on = useMemo(() => over && onMap(over.s), [over?.s]);
  const about = useMemo(() => {
    const ids = [...(on?.about ?? [])].filter((id) => byId.has(id));
    return ids.length ? new Set(ids) : null;
  }, [on, byId]);
  // the graph on its canvas, once there is room for it; not for a merge request that touches none
  // of its blocks (some docs, a script): those are all there is to see
  const elsewhere = !!about && !found && ![...about, chosen].some((id) => id && lay.at.has(id));
  const framed = room >= LIST_BELOW && lay.graph.length > 0 && !elsewhere;
  // the blocks only one person knows, to share (`?share=1`)
  const share = params.get("share") === "1";
  // the address's parameters changed in place, in order (null: gone)
  const patch = useCallback(
    (changes: Record<string, string | null>) =>
      setParams(
        (now) => {
          const next = new URLSearchParams(now);
          for (const [key, value] of Object.entries(changes)) {
            if (value) next.set(key, value);
            else next.delete(key);
          }
          return next;
        },
        { replace: true },
      ),
    [setParams],
  );
  const setParam = useCallback((key: string, value: string | null) => patch({ [key]: value }), [patch]);
  // a block none of the main parts stands for is shown among all the blocks
  const select = useCallback(
    (id: string | null) => patch(id && tab === "parts" && !map.parts?.parts.some((p) => p.blocks.includes(id)) ? { block: id, view: "all" } : { block: id }),
    [patch, tab, map.parts],
  );
  // what a change reaches, the history, what to share: drawn among all the blocks
  const setChain = useCallback((on: boolean) => patch({ impact: on ? "1" : null, view: "all" }), [patch]);
  useEffect(() => {
    if (!asked) return;
    const close = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented && !composing(e)) select(null);
    };
    window.addEventListener("keydown", close);
    return () => window.removeEventListener("keydown", close);
  }, [asked, select]);
  // what the CI says of each block: how its jobs last went, and by the files its reports name, the
  // coverage, the tests, and the open findings (for Developers and above)
  const checks = useQuery({
    queryKey: ["map-ci", ctx.p.id, mr ?? "", map.commit],
    queryFn: () => api.get<S["MapCi"]>(`${ctx.base}/map/ci${qs({ merge_request: mr })}`),
    staleTime: 30_000,
  });
  const jobs = useMemo(() => {
    const out: Jobs = new Map();
    for (const j of checks.data?.pipelines.flatMap((p) => p.jobs) ?? []) out.set(j.job, [...(out.get(j.job) ?? []), j]);
    return out;
  }, [checks.data]);
  // what each commit of the default branch changed to the map: since when each link is there,
  // what each block went through, and the map as it was (`?history=<commit>`)
  const history = useQuery({
    queryKey: ["map-history", ctx.p.id, map.commit],
    queryFn: () => api.get<S["MapHistory"]>(`${ctx.base}/map/history`),
    staleTime: 60_000,
    // a new map come in: the history shown (and played) stays until the new one is read
    placeholderData: keepPreviousData,
  });
  const read = history.data;
  const told = useMemo(() => (read?.chapters.length ? stories(read) : null), [read]);
  const at = params.get("history");
  const past = !mr && at && read?.chapters.length ? read : null;
  // another chapter of the history (none: back to now); it is the default branch's, not a merge request's
  const setAt = useCallback((commit: string | null) => patch({ history: commit, view: "all", mr: null }), [patch]);
  // what changed since this browser last saw the map, said once
  // what came since the last visit is told over all the blocks: seen once they show
  const unseen = useLastVisit(ctx.p.id, mr || tab !== "all" ? undefined : read);
  const [quiet, setQuiet] = useState(false);
  const fresh = unseen?.length && !mr && !past && !quiet ? unseen : null;
  // the blocks and links new since the last visit, marked on the map
  const news = useMemo(() => {
    if (!fresh) return null;
    const blocks = new Map<string, NodeState>();
    const edges = new Map<string, NodeState>();
    for (const c of fresh) {
      for (const b of c.changes.blocks_added) if (byId.has(b.id)) blocks.set(b.id, "added");
      for (const l of c.changes.links_added) edges.set(edgeId(l), "added");
    }
    return { blocks, edges };
  }, [fresh, byId]);
  // what stays bright, the rest stepping back: the chosen block and what is near it (or, asked,
  // all that depends on it), beside the merge request's; else the blocks found; else the merge
  // request's
  const lit = useMemo(() => {
    if (!chosen) return found ? new Set(found) : about;
    const s = new Set([chosen]);
    if (chain) for (const id of dependents(lay.edges, [chosen]).keys()) s.add(id);
    else {
      for (const e of lay.edges) {
        if (e.from === chosen) s.add(e.to);
        if (e.to === chosen) s.add(e.from);
      }
      for (const id of about ?? []) s.add(id);
    }
    return s;
  }, [chosen, chain, found, about, lay]);
  // what the canvas brings into view: the chain, whose lines light up too; or the merge request's
  // blocks, and the one chosen as it opens (a block chosen then, an approval move nothing)
  const fit = useMemo<Fit | undefined>(() => {
    const ids = chain ? [...lit!] : about && [...about, ...(chosen ? [chosen] : [])];
    const here = (ids ?? []).filter((id) => lay.at.has(id));
    return here.length ? { ids: here, key: chain ? here.join(" ") : `mr ${mr}`, closest: chain ? undefined : CLOSEST } : undefined;
  }, [chain, chosen, lit, about, lay, mr]);
  // corrections, written into assay.toml in the editor: its own, or a new one
  const nav = useNavigate();
  const { user } = useSession();
  const fix = useCallback(
    (edit: AssayEdit) => nav(map.config_file ? refLink(ctx.web, "edit", gitRef, "assay.toml") : refLink(ctx.web, "new", gitRef), { state: { assay: edit } }),
    [nav, map.config_file, ctx.web, gitRef],
  );
  // the blocks broken now, the last to break first, and what depends on them: each such block, and
  // the broken one it waits on
  const broken = useMemo(() => new Map(mr ? [] : (brokenNow?.blocks ?? []).filter((x) => byId.has(x.block.id)).map((x) => [x.block.id, x])), [brokenNow, byId, mr]);
  // what an open merge request may break, unless it is broken already
  const risky = useMemo<Risks>(() => new Map(mr ? [] : [...(risks ?? [])].filter(([id]) => byId.has(id) && !broken.has(id))), [risks, byId, broken, mr]);
  const waiting = useMemo(() => {
    const out = new Map<string, string>();
    for (const f of broken.keys()) {
      for (const id of dependents(lay.edges, [f]).keys()) if (!out.has(id) && !broken.has(id)) out.set(id, f);
    }
    return out;
  }, [broken, lay]);
  const waitsOn = useCallback(
    (id: string) => {
      const f = waiting.get(id);
      return f ? title(byId.get(f)!) : undefined;
    },
    [waiting, byId],
  );

  // over a merge request, one sentence: what it does, not what the map counts
  const says = over && on && (
    <MrSays m={over.m} to={`${ctx.web}/-/merge_requests/${mr}`} said={on.said} has={(id) => byId.has(id)} chosen={chosen} select={select} close={() => patch({ mr: null, impact: null, view: "all" })} />
  );
  if (map.config_error) {
    return (
      <>
        {/* whose error it is: the project's own map may be fine */}
        {!!on?.said.length && says}
        <div className="banner danger" role="alert">
          <AlertTriangle size={16} />
          <span className="grow">
            <NoMap why={map.config_error} file={refLink(ctx.web, "blob", gitRef, "assay.toml")} />
          </span>
        </div>
      </>
    );
  }
  if (!map.blocks.length) {
    return (
      <Empty>
        <Trans t={t} i18nKey="empty" components={{ code: <code /> }} />
      </Empty>
    );
  }
  const card = (b: Block, links?: string) => (
    <BlockCard
      key={b.id}
      b={b}
      status={blockStatus(b, jobs)}
      waits={waitsOn(b.id)}
      chosen={chosen === b.id}
      dim={!!lit && !lit.has(b.id)}
      onSelect={() => select(b.id)}
      links={links}
      mark={on?.marks.get(b.id) ?? markOf(news?.blocks.get(b.id))}
      broken={broken.get(b.id)}
      risk={risky.get(b.id)}
    />
  );
  // a block chosen from another's details opens at its top
  const details = chosen ? (
    <Details
      key={chosen}
      ctx={ctx}
      map={map}
      lay={lay}
      b={byId.get(chosen)!}
      jobs={jobs}
      checks={checks.data}
      broken={broken.get(chosen)}
      risk={risky.get(chosen)}
      waits={waiting.get(chosen)}
      chain={chain}
      setChain={setChain}
      select={select}
      gitRef={gitRef}
      me={user?.username}
      fix={ctx.p.can_write_repository ? fix : undefined}
      over={over}
      history={read?.head ? { told: told?.of.get(chosen) ?? [], since: told?.since, start: read.start, open: setAt, drawn: !list } : undefined}
    />
  ) : null;
  // the main parts: the parts' picture, the chosen block's details over it
  if (tab === "parts") return <PartsView web={ctx.web} map={map} now={going} chosen={chosen} select={select} panel={details} found={found} toAll={toAll} listed={listed} me={user?.username} />;
  // a phone's list keeps only the blocks found, else those a merge request does something to
  const marked = !found && on?.marks.size ? on.marks : null;
  const shown = (b: Block) => (found ? found.includes(b.id) : !marked || marked.has(b.id));
  // what is broken comes first where the canvas, which opens on it, does not show it: on a phone's
  // list, and among the blocks linked to none; then what may break
  const first = found ? [] : [...broken.keys(), ...risky.keys()].filter((id) => list || lay.loose.includes(id));
  // the others linked to none, under the canvas: over a merge request, those it is about (the one
  // whose last link it takes away too)
  const loose = lay.loose.filter((id) => !first.includes(id) && (!!found || !about || about.has(id)));
  // a phone's list: what each needs, what uses it and what holds it, since no line shows it
  const counts = (id: string) => {
    const mine = (e: Edge) => e.kind !== "part";
    const needs = lay.edges.filter((e) => e.from === id && mine(e)).length;
    const usedBy = lay.edges.filter((e) => e.to === id && mine(e)).length;
    const holder = lay.edges.find((e) => e.to === id && e.kind === "part")?.from;
    const holds = lay.edges.filter((e) => e.from === id && e.kind === "part").length;
    const said = [needs && t("tied.needs", { n: needs }), usedBy && t("tied.used_by", { n: usedBy }), holder && t("tied.part_of", { name: title(byId.get(holder)!) }), holds && t("tied.contains", { n: holds })].filter(Boolean);
    return said.length ? said.join(" · ") : t("tied.none");
  };
  const rank = new Map([...lay.order, ...lay.loose].map((id, i) => [id, i]));
  return (
    <>
      {says || (
        <div className="smart-bar">
          {/* what the map holds; History and the blocks one person knows are buttons of the bar above */}
          <span className="row-meta smart-facts">
            <span>{t("count.blocks", { count: map.blocks.length })}</span>
            <span>{t("count.links", { count: map.links.length })}</span>
            <span>{t("in_no_block", { count: map.unassigned })}</span>
          </span>
          {!list && lay.drawn.length > 0 && <Legend />}
        </div>
      )}
      {past && told && <HistoryView ctx={ctx} map={map} history={past} told={told.of} at={at ?? ""} setAt={setAt} room={room} measure={main} chosen={asked} select={select} />}
      {!past && (
        <>
          {fresh && (
            <div className="smart-visit" role="status">
              <HistoryIcon size={15} aria-hidden />
              <span className="grow">
                {t("visit.since", { count: fresh.length, what: visitWords(fresh, (id) => (byId.get(id) ? title(byId.get(id)!) : id)) })}
              </span>
              <button type="button" className="btn small" onClick={() => setAt(fresh[0].commit)}>
                {t("visit.show")}
              </button>
              <button type="button" className="icon-btn" aria-label={t("visit.hide")} title={t("visit.hide")} onClick={() => setQuiet(true)}>
                <X size={14} />
              </button>
            </div>
          )}
          {share && !over && <ToShare ctx={ctx} map={map} lay={lay} select={select} me={user?.username} fix={ctx.p.can_write_repository ? fix : undefined} onClose={() => setParam("share", null)} />}
          {!over && <p className="smart-guide">{framed && `${t("guide.order")} `}{t("guide.choose")}</p>}
          {/* the details: over the canvas when there is one, else beside the blocks */}
          <div className={`smart-layout${details && room > 0 && !framed ? " open" : ""}`}>
            <div className="smart-main" ref={main}>
              {(["broken", "risk"] as const).map((name) => {
                const ids = first.filter((id) => (name === "broken" ? broken : risky).has(id));
                return (
                  ids.length > 0 && (
                    <section key={name} className="smart-group" aria-label={t(`mark.${name}`)}>
                      <h2>{t(`mark.${name}`)}</h2>
                      <div className={`smart-grid${list ? " lines" : ""}`}>{ids.map((id) => card(byId.get(id)!, list ? counts(id) : undefined))}</div>
                    </section>
                  )
                );
              })}
              {framed && (
                <Canvas
                  key={lay.id}
                  lay={lay}
                  byId={byId}
                  jobs={jobs}
                  waitsOn={waitsOn}
                  chosen={chosen}
                  joined={chain}
                  lit={lit}
                  fit={fit}
                  select={select}
                  room={room}
                  panel={details}
                  states={news?.blocks}
                  edgeStates={news?.edges}
                  broken={broken}
                  risky={risky}
                  on={on}
                />
              )}
              {list && found?.length === 0 && <Empty>{t("find.no_match", { words: words.trim() })}</Empty>}
              {list
                ? GROUPS.map(([group, kinds]) => {
                    const here = map.blocks.filter((b) => kinds.includes(b.kind) && shown(b) && !first.includes(b.id)).sort((a, b) => rank.get(a.id)! - rank.get(b.id)!);
                    return (
                      here.length > 0 && (
                        <section key={group} className="smart-group" aria-label={t(`group.${group}`)}>
                          <h2>{t(`group.${group}`)}</h2>
                          <div className="smart-grid lines">{here.map((b) => card(b, marked ? undefined : counts(b.id)))}</div>
                        </section>
                      )
                    );
                  })
                : loose.length > 0 && (
                    <section className="smart-group" aria-label={t("not_linked")}>
                      <h2>{t("not_linked")}</h2>
                      <div className="smart-grid">{loose.map((id) => card(byId.get(id)!))}</div>
                    </section>
                  )}
              <Notes ctx={ctx} gitRef={gitRef} map={map} checks={checks.data} over={!!over} />
            </div>
            {!framed && details}
          </div>
        </>
      )}
    </>
  );
}

/** Puts everything of the app but `el` and `keep` out of reach of the keys and screen readers (the
 *  site under a window): the others beside it and beside each of its parents, up to the app's root
 *  (what opens over it, outside, stays), those not so already. Returns how to undo it. */
function inertAround(el: HTMLElement, keep: (Element | null)[]): () => void {
  const root = el.closest("#root");
  const set: HTMLElement[] = [];
  for (let at: HTMLElement = el; at !== root && at.parentElement; at = at.parentElement) {
    for (const other of Array.from(at.parentElement.children)) {
      if (other === at || keep.includes(other) || !(other instanceof HTMLElement) || other.inert) continue;
      other.inert = true;
      set.push(other);
    }
  }
  return () => {
    for (const other of set) other.inert = false;
  };
}

/** The width of the element `ref` is put on, followed as it resizes; 0 until it is measured. */
function useWidth(): [(el: HTMLDivElement | null) => void, number] {
  const [el, setEl] = useState<HTMLDivElement | null>(null);
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    if (!el) return;
    const measure = () => setWidth(el.clientWidth);
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [el]);
  return [setEl, width];
}

/** What a commit did to a block or a link: brought it (or it is new since the last visit), took it
 *  away, or changed it (renamed it, or made it another kind). */
type Mark = "added" | "removed" | "changed";
/** The one mark a card wears: that, what a merge request shown over the map does to it, or that it
 *  is broken now. */
type CardMark = Mark | MapMark | "broken";
/** A block or a link on a canvas that shows a history: not there yet (or no more), there, or marked. */
type NodeState = "absent" | "present" | Mark;
const markOf = (s?: NodeState): Mark | undefined => (s === "added" || s === "removed" || s === "changed" ? s : undefined);
/** What a mark says (`mark.…`): what is broken, a commit's, then a merge request's shown over the map (`MapMark`). */
const MARK: Record<CardMark, [word: "broken" | "new" | "gone" | "changed" | "data" | "risk", tone: Tone]> = {
  broken: ["broken", "danger"],
  added: ["new", "ok"],
  removed: ["gone", "danger"],
  changed: ["changed", "warn"],
  touched: ["changed", "neutral"],
  new: ["new", "ok"],
  data: ["data", "warn"],
  risk: ["risk", "warn"],
};
const ofMergeRequest = (m?: CardMark): m is MapMark => m === "touched" || m === "new" || m === "data" || m === "risk";
/** A line's id on the canvas. */
const edgeId = (e: { from: string; to: string; kind: string }) => `${e.from}>${e.to}:${e.kind}`;

/** `links`: what it needs and what uses it, in words (a phone's list, which draws no line);
 *  `waits`: the broken block that holds it up; `broken`: it is, and by what; `risk`: the open merge
 *  requests that may break it. */
type CardData = {
  b: Block;
  status: string | null;
  waits?: string;
  chosen: boolean;
  dim: boolean;
  onSelect: () => void;
  links?: string;
  mark?: Mark | MapMark;
  broken?: Broken;
  risk?: S["MrListItem"][];
};
type BlockNode = Node<CardData, "block">;
type HolderNode = Node<CardData, "holder">;
/** `look`: a line lit (the chosen block's, a chain's), near the block chosen while a merge request is
 *  over the map, stepped back, or the merge request's own; `word`: what it says in its middle;
 *  `sides`: how wide its ends are, for a line the map has not (they may be anywhere). */
type LinkData = { kind: "declared" | "inferred" | "part"; look: "" | "hl" | "near" | "dim" | MapWire["tone"]; word?: string; tip: string; sides?: { from: number; to: number } };
type LinkEdge = FlowEdge<LinkData, "link">;

/** The blocks to bring into view, zooming out if need be, or in, up to `closest`: once, then again
 *  when `key` changes. */
type Fit = { ids: string[]; key: string; closest?: number };

type CanvasProps = {
  lay: Plan;
  byId: Map<string, Block>;
  jobs: Jobs;
  waitsOn: (id: string) => string | undefined;
  chosen: string | null;
  /** The lines between bright blocks light up too: a chain's. */
  joined: boolean;
  /** What stays bright; none: all of it. */
  lit: Set<string> | null;
  /** The blocks brought into view. */
  fit?: Fit;
  select: (id: string | null) => void;
  /** The width the frame takes. */
  room: number;
  /** The chosen block's details, over the frame's right side. */
  panel: ReactNode;
  /** Each block's state, by its id, and each line's (by `edgeId`): a history's, or what is new
   *  since the last visit. None: all there, none marked. */
  states?: Map<string, NodeState>;
  edgeStates?: Map<string, NodeState>;
  /** The blocks broken now, the last to break first. */
  broken?: Map<string, Broken>;
  /** What the open merge requests may break. */
  risky?: Risks;
  /** What a merge request shown over the map says there. */
  on?: OnMap;
  /** A history's: the blocks of `fit` are brought into view only when out of it, gliding there. */
  follow?: boolean;
};

/** The linked blocks on a canvas that pans and zooms, from what needs to what is needed; a block
 *  drawn inside the one holding it. It opens on the blocks of `fit`, else at a zoom the cards read
 *  at: the whole graph when it fits, else its start, or what is broken when that is elsewhere. */
function Canvas(props: CanvasProps) {
  const full = useContext(FullScreen);
  // in full screen, the room it has: measured where it stands before it opens (it opens on that
  // size), then again as the window changes and as what stands above it does (a view's card
  // opens, a note comes): the frame stays whole on the screen
  const [space, setSpace] = useState<{ w: number; h: number } | null>(null);
  const spot = useRef<HTMLDivElement | null>(null);
  const measure = useRef(() => {});
  useLayoutEffect(() => {
    if (!full) {
      measure.current = () => {};
      setSpace(null);
      return;
    }
    const page = spot.current?.closest(".smart-view");
    measure.current = () => {
      const el = spot.current;
      if (!el || !page) return;
      const box = el.getBoundingClientRect();
      const top = box.top - page.getBoundingClientRect().top + page.scrollTop;
      const w = Math.round(box.width);
      const h = Math.max(FRAME_MIN, Math.round(page.clientHeight - top - FULL_FOOT));
      setSpace((was) => (was && was.w === w && was.h === h ? was : { w, h }));
    };
    const again = () => measure.current();
    again();
    const watch = new ResizeObserver(again);
    if (page) for (const part of Array.from(page.children)) watch.observe(part);
    window.addEventListener("resize", again);
    return () => {
      watch.disconnect();
      window.removeEventListener("resize", again);
    };
  }, [full]);
  // after each change of the map's page too: a note above it may have come or gone
  useLayoutEffect(() => measure.current());
  if (full && !space) return <div className="smart-frame" ref={spot} style={{ height: FRAME_MIN }} />;
  return (
    <ReactFlowProvider key={full ? "full" : "page"}>
      <Flow {...props} room={full && space ? space.w : props.room} tall={full ? space?.h : undefined} frame={spot} />
    </ReactFlowProvider>
  );
}

function Flow({ lay, byId, jobs, waitsOn, chosen, joined, lit, fit: shown, select, room, panel, states, edgeStates, broken, risky, on, follow, tall, frame }: CanvasProps & { tall?: number; frame?: Ref<HTMLDivElement> }) {
  const { t } = useTranslation(["smartView", "blocks"]);
  const flow = useReactFlow();
  const arrow = useId();
  // the frame's border takes 2px; its height: the graph's, within FRAME_MIN and FRAME_MAX, or in
  // full screen all the room left
  const width = room - 2;
  const tallest = tall ?? Math.max(FRAME_MIN, FRAME_MAX * window.innerHeight);
  const zoom = Math.max(READABLE, Math.min(1, (width - 2 * MARGIN) / lay.width, (tallest - 2 * MARGIN) / lay.height));
  const fit = tall ?? Math.round(Math.max(FRAME_MIN, Math.min(tallest, lay.height * zoom + 2 * MARGIN)));
  const fitsAcross = lay.width * zoom <= width - 2 * MARGIN;
  const fitsDown = lay.height * zoom <= fit - 2 * MARGIN;
  // the minimap shows once the graph overflows the frame, beside the zoom buttons
  const corner = fitsAcross && fitsDown ? CORNER : CORNER_MAP;
  // what the panel covers of the frame's right side, unless it rises from the bottom (styles.css)
  const narrow = useNarrow();
  const side = panel && !narrow ? PANEL + INSET : 0;
  // where the canvas opens, read once: on the blocks of `fit`, else on the graph's start. A block the
  // corner's buttons would cover moves the graph right of them; a graph that fits across without
  // room for that gets the frame taller instead, the buttons below it
  const [open] = useState(() => {
    const x = fitsAcross ? (width - lay.width * zoom) / 2 : MARGIN;
    const at = { zoom, x, y: fitsDown ? (fit - lay.height * zoom) / 2 : fullest(lay, { zoom, x }, width, fit, corner) };
    const shift = cornerShift(lay, at, fit, corner);
    // (in full screen the frame has all the room there is: the graph moves instead)
    const below = !tall && shift && fitsAcross && fitsDown && at.x + shift + lay.width * zoom > width - MARGIN ? corner.h : 0;
    if (shown && !follow) return { start: viewOf(lay, shown, zoom, width, fit + below, side, corner), below };
    const start = { ...at, x: below ? at.x : at.x + shift };
    const wrong = [...(broken?.keys() ?? []), ...(risky?.keys() ?? [])].filter((id) => lay.at.has(id));
    const seen = wrong.every((id) => within(cardIn(lay, id, start), width, fit + below));
    return { start: seen ? start : lookAt(lay, wrong, zoom, width, fit + below, corner), below };
  });
  const height = fit + open.below;
  const fitAll = useMemo(() => ({ padding: fitPadding(lay, width, height, corner) }), [lay, width, height, corner]);

  const nodes = useMemo<Node<CardData>[]>(
    () =>
      lay.graph.map((id) => {
        const p = lay.at.get(id)!;
        const b = byId.get(id)!;
        return {
          id,
          type: lay.holders.has(id) ? "holder" : "block",
          position: { x: p.x, y: p.y },
          parentId: p.inside,
          // a line that ends inside a frame goes over it, not over the words of the cards outside; a
          // merge request's go over all, which stepped back
          zIndex: on || p.inside || lay.holders.has(id) ? undefined : 1000,
          width: p.w,
          height: p.h,
          draggable: false,
          selectable: false,
          focusable: false,
          className: states ? `is-${states.get(id) ?? "present"}` : broken?.has(id) ? "is-broken" : risky?.has(id) ? "is-risk" : undefined,
          data: {
            b,
            status: blockStatus(b, jobs),
            waits: waitsOn(id),
            chosen: chosen === id,
            dim: !!lit && !lit.has(id) && chosen !== id,
            onSelect: () => select(id),
            mark: on?.marks.get(id) ?? markOf(states?.get(id)),
            broken: broken?.get(id),
            risk: risky?.get(id),
          },
        };
      }),
    [lay, byId, jobs, waitsOn, chosen, lit, select, states, broken, risky, on],
  );
  const edges = useMemo<LinkEdge[]>(() => {
    const both = (l: { from: string; to: string }) => !lit || (lit.has(l.from) && lit.has(l.to));
    // a merge request's links are the map's own lines, told apart; one the map has not gets a line
    // of its own (a block that reads a file of another it does not need, a link that goes)
    const told = new Map<string, MapWire>();
    const others: MapWire[] = [];
    for (const w of on?.wires ?? []) {
      if (!lay.at.has(w.from) || !lay.at.has(w.to) || !both(w)) continue;
      const line = w.tone === "gone" ? undefined : lay.drawn.find((e) => e.from === w.from && e.to === w.to && e.kind !== "part");
      if (line && !told.has(edgeId(line))) told.set(edgeId(line), w);
      else others.push(w);
    }
    const line = (id: string, l: { from: string; to: string }, data: LinkData, className?: string): LinkEdge => ({
      id,
      source: l.from,
      target: l.to,
      type: "link",
      selectable: false,
      focusable: false,
      className,
      // a merge request's go over the blocks that stepped back
      zIndex: data.look === "warn" || data.look === "ok" || data.look === "gone" ? 1 : undefined,
      // a marker by its id: the canvas makes the reference
      markerEnd: data.kind === "part" ? undefined : `${arrow}${data.look && data.look !== "dim" ? `-${data.look}` : ""}`,
      data,
    });
    return [
      ...lay.drawn.map((e) => {
        const w = told.get(edgeId(e));
        const own = !!chosen && (e.from === chosen || e.to === chosen);
        // beside a merge request's, the chosen block's own lines stay quiet
        const quiet = !!on && !joined;
        // a history's step: the lines it brought and took away, in their tones, and a word on the
        // chosen block's
        const state = follow ? edgeStates?.get(edgeId(e)) : undefined;
        const step = state === "added" ? "ok" : state === "removed" ? "gone" : undefined;
        const look = w?.tone ?? step ?? ((own && !follow) || (joined && both(e)) ? (quiet ? "near" : "hl") : lit ? "dim" : "");
        const verb = e.kind !== "part" && own && (follow ? step : !quiet) ? linkVerb(e.kind) : undefined;
        return line(
          edgeId(e),
          e,
          { kind: e.kind === "part" ? "part" : e.inferred && !w ? "inferred" : "declared", look, word: w ? w.verb : verb, tip: tip(e, byId) },
          edgeStates ? `is-${edgeStates.get(edgeId(e)) ?? "present"}` : undefined,
        );
      }),
      ...others.map((w) =>
        // not words: a line's id
        line(`mr ${w.from}>${w.to}:${w.tone}`, w, {
          kind: "declared",
          look: w.tone,
          word: w.verb,
          tip: t("tip.link", { from: title(byId.get(w.from)!), verb: w.verb || linkVerb("uses"), to: title(byId.get(w.to)!) }),
          sides: { from: lay.at.get(w.from)!.w, to: lay.at.get(w.to)!.w },
        }),
      ),
    ];
  }, [lay, chosen, joined, lit, byId, arrow, edgeStates, on, follow, t]);

  // a block chosen out of sight, or under the panel: brought to the middle of what is in view (not one
  // a history's step has not). Over a merge request, with those its links tie to it, and only as far
  // as the panel covers them
  useEffect(() => {
    if (!chosen || !lay.at.has(chosen) || states?.get(chosen) === "absent") return;
    const frame = requestAnimationFrame(() => {
      const vp = flow.getViewport();
      const free = width - side;
      const c = cardIn(lay, chosen, vp);
      const tied = (on?.wires ?? []).filter((w) => w.from === chosen || w.to === chosen).flatMap((w) => [w.from, w.to]);
      const all = [c, ...tied.filter((id) => lay.at.has(id)).map((id) => cardIn(lay, id, vp))];
      const covered = Math.max(...all.map((x) => x.right)) + MARGIN - free;
      const by = on ? Math.max(0, Math.min(covered, Math.min(...all.map((x) => x.left)) - MARGIN)) : 0;
      if (c.left >= by && c.top >= 0 && c.right - by <= free && c.bottom <= height) {
        if (by) void flow.setViewport({ ...vp, x: vp.x - by });
      } else {
        void flow.setViewport({ x: vp.x + (free - c.left - c.right) / 2, y: vp.y + (height - c.top - c.bottom) / 2, zoom: vp.zoom });
      }
    });
    return () => cancelAnimationFrame(frame);
    // the links as they were then: an approval that takes one away moves nothing
  }, [chosen, lay, flow, width, height, side]);
  // a chain, or a merge request's blocks: all of it brought into view, once. A history's step: only
  // what is out of sight, gliding there
  const fitKey = shown?.key;
  const inView = useRef(follow ? undefined : fitKey);
  useEffect(() => {
    if (!follow && inView.current === fitKey) return;
    const frame = requestAnimationFrame(() => {
      inView.current = fitKey;
      if (!shown) return;
      const vp = flow.getViewport();
      const seen = (id: string) => {
        const n = flow.getInternalNode(id);
        if (!n) return true;
        const x = n.internals.positionAbsolute.x * vp.zoom + vp.x;
        const y = n.internals.positionAbsolute.y * vp.zoom + vp.y;
        return x >= 0 && y >= 0 && x + (n.measured.width ?? W) * vp.zoom <= width - side && y + (n.measured.height ?? H) * vp.zoom <= height;
      };
      if (follow && shown.ids.every(seen)) return;
      const glide = follow && !window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      void flow.setViewport(viewOf(lay, shown, vp.zoom, width, height, side, corner), glide ? { duration: GLIDE, ease: EASE_IN_OUT } : undefined);
    });
    return () => cancelAnimationFrame(frame);
    // the frame's size counts only for a history's step: a chain or a merge request's blocks are
    // fitted once, and a resize leaves the view where it was moved to
  }, [fitKey, lay, flow, follow, follow && width, follow && height]);

  // the names of the canvas' buttons
  const names = useMemo(
    () => ({
      "controls.ariaLabel": t("canvas.controls"),
      "controls.zoomIn.ariaLabel": t("canvas.zoom_in"),
      "controls.zoomOut.ariaLabel": t("canvas.zoom_out"),
      "controls.fitView.ariaLabel": t("canvas.fit"),
    }),
    [t],
  );

  return (
    <div ref={frame} className={`smart-frame${on ? " over" : ""}`} style={{ height }}>
      <svg className="smart-defs" aria-hidden>
        <defs>
          {["", "-hl", "-near", "-warn", "-ok", "-gone"].map((v) => (
            <marker key={v} id={`${arrow}${v}`} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
              <path d="M0,1 L9,5 L0,9 z" className={`smart-arrow${v}`} />
            </marker>
          ))}
        </defs>
      </svg>
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={NODE_TYPES}
        edgeTypes={EDGE_TYPES}
        ariaLabelConfig={names}
        defaultViewport={open.start}
        minZoom={ZOOM.min}
        maxZoom={ZOOM.max}
        zIndexMode="auto"
        nodesDraggable={false}
        nodesConnectable={false}
        nodesFocusable={false}
        edgesFocusable={false}
        elementsSelectable={false}
        // the page scrolls under the wheel; Ctrl (⌘) and the wheel, a pinch or the buttons zoom
        zoomOnScroll={false}
        preventScrolling={false}
        zoomOnDoubleClick={false}
        panActivationKeyCode={null}
        selectionKeyCode={null}
        multiSelectionKeyCode={null}
        deleteKeyCode={null}
        onPaneClick={() => select(null)}
        // a click on a holder's frame, around what it holds (its card takes its own)
        onNodeClick={(_, n) => select(n.id)}
        // its credit in the corner kept clear of blocks, under the buttons
        attributionPosition="bottom-left"
      >
        <Background variant={BackgroundVariant.Dots} gap={20} size={1} />
        {/* the whole graph, clear of the corner's buttons */}
        <Controls showInteractive={false} position="bottom-left" fitViewOptions={fitAll} />
        {/* beside the buttons: a graph from left to right is crowded on the right, not there */}
        {!(fitsAcross && fitsDown) && (
          <MiniMap
            pannable
            zoomable
            position="bottom-left"
            style={{ width: 120, height: 76, marginLeft: 58 }}
            ariaLabel={t("canvas.minimap")}
            nodeClassName={(n) => n.className ?? ""}
          />
        )}
      </ReactFlow>
      {panel}
    </div>
  );
}

function BlockNodeView({ data }: NodeProps<BlockNode>) {
  return (
    <>
      <Handle type="target" position={Position.Left} isConnectable={false} className="smart-handle" />
      <BlockCard {...data} />
      <Handle type="source" position={Position.Right} isConnectable={false} className="smart-handle" />
    </>
  );
}

/** A block holding others: its card at the top of a frame, what it holds inside. */
function HolderNodeView({ data, width, height }: NodeProps<HolderNode>) {
  const at = { top: INSET + H / 2 };
  return (
    <div className={`smart-holder${data.dim ? " dim" : ""}`} style={{ width, height }}>
      <Handle type="target" position={Position.Left} isConnectable={false} className="smart-handle" style={at} />
      <BlockCard {...data} />
      <Handle type="source" position={Position.Right} isConnectable={false} className="smart-handle" style={at} />
    </div>
  );
}

/** A link: what it says on hover; on the chosen block's, its verb. */
function LinkEdgeView({ id, sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition, markerEnd, data }: EdgeProps<LinkEdge>) {
  if (!data) return null;
  const { kind, look, word, tip, sides } = data;
  const ends = { sourceX, sourceY, targetX, targetY };
  const [d, labelX, labelY] = sides && targetX < sourceX ? backwards(ends, sides) : getBezierPath({ ...ends, sourcePosition, targetPosition });
  return (
    <>
      <title>{tip}</title>
      <BaseEdge id={id} path={d} markerEnd={markerEnd} className={`smart-link ${kind} ${look}`} interactionWidth={16} />
      {word && (
        <EdgeLabelRenderer>
          <div className={`smart-link-label ${look}`} style={{ transform: `translate(-50%, -50%) translate(${labelX}px, ${labelY}px)` }}>
            {word}
          </div>
        </EdgeLabelRenderer>
      )}
    </>
  );
}

/** A line to a block that is not on the right of the one it leaves: out of its left side when the
 *  other is there, else around, by the right of both. */
function backwards({ sourceX, sourceY, targetX, targetY }: { sourceX: number; sourceY: number; targetX: number; targetY: number }, sides: { from: number; to: number }): [path: string, labelX: number, labelY: number] {
  const left = sourceX - sides.from;
  const right = targetX + sides.to;
  if (right <= left) {
    const [d, x, y] = getBezierPath({ sourceX: left, sourceY, sourcePosition: Position.Left, targetX: right, targetY, targetPosition: Position.Right });
    return [d, x, y];
  }
  const out = Math.max(sourceX, right) + 72;
  return [`M${sourceX},${sourceY} C${out},${sourceY} ${out},${targetY} ${right},${targetY}`, (sourceX + right) / 8 + (out * 3) / 4, (sourceY + targetY) / 2];
}

const NODE_TYPES = { block: BlockNodeView, holder: HolderNodeView };
const EDGE_TYPES = { link: LinkEdgeView };

/** What a link says, in a sentence. */
function tip(e: Edge, byId: Map<string, Block>) {
  const name = (id: string) => (byId.has(id) ? title(byId.get(id)!) : id);
  if (e.kind === "part") return say("tip.part", { child: name(e.to), parent: name(e.from) });
  return `${say("tip.link", { from: name(e.from), verb: linkVerb(e.kind), to: name(e.to) })}${e.via ? ` · ${e.via}` : ""}${e.inferred ? ` ${say("tip.guess")}` : ""}`;
}

/** Whether a merge request is by who is looking. */
const isMine = (m: S["MrListItem"], me?: string) => !!m.author_username && m.author_username === me;
const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

function BlockCard({ b, status, waits, chosen, dim, onSelect, links, mark: told, broken, risk }: CardData) {
  const { t } = useTranslation(["smartView", "blocks"]);
  const mark: CardMark | undefined = broken ? "broken" : risk ? "risk" : told;
  const color = kindColor(b);
  // of code no manifest tells, its kind says its language already
  const lang = b.kind === "code" ? undefined : b.languages[0];
  // over a merge request, what it does to the block is all its head says: its logo tells its kind
  const over = !risk && ofMergeRequest(mark);
  const me = useSession().user?.username;
  return (
    <button
      type="button"
      className={`smart-card${chosen ? " selected" : ""}${dim ? " dim" : ""}${mark ? ` mark-${mark}` : ""}`}
      style={{ "--k": color } as CSSProperties}
      data-id={b.id}
      aria-pressed={chosen}
      onClick={(e) => {
        e.stopPropagation();
        onSelect();
      }}
    >
      <span className="smart-kind">
        <BlockMark b={b} />
        <span className={over ? "visually-hidden" : undefined}>{kindAndRole(b)}</span>
        {(solo(b) || status || waits || mark) && (
          <span className="smart-flags">
            {mark && <span className={`smart-mark-tag tone-${MARK[mark][1]}`}>{t(`mark.${MARK[mark][0]}`)}</span>}
            {!over && !broken && !risk && solo(b) && (
              <span className="smart-solo" title={t("solo.hint")}>
                {t("solo.tag")}
              </span>
            )}
            {!over && waits && (
              <span className="smart-wait" title={t("waits.hint", { name: waits })}>
                <Hourglass size={11} aria-hidden />
                <Trans t={t} i18nKey="waits.tag" values={{ name: waits }} components={{ more: <span className="visually-hidden" /> }} />
              </span>
            )}
            {!over && !broken && !risk && status && (
              <span title={t("ci.status", { status: statusWord(status) })}>
                <StatusIcon status={status} size={13} />
              </span>
            )}
          </span>
        )}
      </span>
      <span className="smart-name">{title(b)}</span>
      {/* what it is for, when its manifest says: its place is in the details */}
      {b.description ? (
        <span className="smart-desc" title={`${b.description}\n${place(b)}`}>
          {b.description}
        </span>
      ) : (
        <span className="smart-place">{place(b)}</span>
      )}
      {links && <span className="smart-links">{links}</span>}
      <span className="smart-foot">
        {broken ? (
          <span className="smart-files danger-text" title={broken.first.join("\n") || undefined}>
            {whatFails(broken)}
          </span>
        ) : risk ? (
          <span className="smart-files warn-text" title={risk.map((m) => `!${m.iid} ${m.title}`).join("\n")}>
            {risk.length > 1 ? t("risk.by_many", { n: risk.length }) : isMine(risk[0], me) ? t("risk.by_yours") : t("risk.by", { name: authorOf(risk[0]) })}
          </span>
        ) : (
          b.files > 0 && <span className="smart-files">{`${t("count.files", { count: b.files })}${lang ? ` · ${lang.name}` : ""}`}</span>
        )}
        <span className="smart-people">
          {b.people.slice(0, 3).map((p) => (
            <Avatar key={p.name} name={p.name} username={p.username} title={p.name} />
          ))}
        </span>
      </span>
    </button>
  );
}

type DetailsProps = {
  ctx: Ctx;
  gitRef: string;
  map: S["RepoMap"];
  lay: Plan;
  b: Block;
  jobs: Jobs;
  /** What the CI says of each block: the pipelines that last ran its jobs, the coverage and the
   *  tests of the newest one naming its files, and the default branch's open findings (none for
   *  who may not see them). */
  checks?: S["MapCi"];
  /** It is broken now, and by what. */
  broken?: Broken;
  /** The open merge requests that may break it. */
  risk?: S["MrListItem"][];
  /** The broken block that holds this one up. */
  waits?: string;
  chain: boolean;
  setChain: (on: boolean) => void;
  select: (id: string | null) => void;
  /** Who is looking (a username), for what concerns them. */
  me?: string;
  /** Opens a correction in the editor; none for who cannot commit here. */
  fix?: (edit: AssayEdit) => void;
  /** The merge request shown over the map: what it does to the block comes first. */
  over?: { m: S["MrDetail"]; s: MrSmart };
  /** What the history read tells of it: the chapters that changed it, the latest first, and
   *  since when each link is there. None until the default branch's history is read. */
  history?: { told: Told[]; since?: Map<string, Chapter>; start?: S["HistoryStart"] | null; open: (commit: string) => void; drawn: boolean };
};

function Details({ ctx, gitRef, map, lay, b, jobs, checks, broken, risk, waits, chain, setChain, select, me, fix, over, history }: DetailsProps) {
  const { t } = useTranslation(["smartView", "blocks"]);
  const byId = new Map(map.blocks.map((x) => [x.id, x]));
  const ci = useRef<HTMLElement>(null);
  const go = (id: string) => (
    <button type="button" className="smart-go" onClick={() => select(id)}>
      {byId.get(id) ? title(byId.get(id)!) : id}
    </button>
  );
  const at = (p: S["MapPath"]) => (p.dir ? refLink(ctx.web, "tree", gitRef, p.path === "." ? undefined : p.path) : refLink(ctx.web, "blob", gitRef, p.path));
  // a block in a list: its mark and name, then what the link is, whether it is a guess, since
  // when it is there, and the file that says so
  const row = (id: string, what?: string, e?: Edge) => {
    const since = e && e.kind !== "part" ? history?.since?.get(linkKey({ from: e.from, to: e.to, kind: e.kind })) : undefined;
    return (
      <li key={`${id}:${e?.kind ?? ""}`} className="smart-tied">
        <RowMark b={byId.get(id)} />
        <span className="grow">{go(id)}</span>
        {what && (
          <span className="smart-tie">
            <span className="meta">{what}</span>
            {e?.inferred && <span className="smart-tag">{t("details.guess")}</span>}
            {since && (
              <span className="meta smart-since">
                <Trans t={t} i18nKey="details.since" components={{ chapter: <ChapterLink ctx={ctx} c={since} short /> }} />
              </span>
            )}
            {e?.via && (
              <Link className="smart-via" to={refLink(ctx.web, "blob", gitRef, e.via)} title={t("details.via", { file: e.via })} aria-label={t("details.via", { file: e.via })}>
                <FileText size={13} aria-hidden />
              </Link>
            )}
          </span>
        )}
      </li>
    );
  };
  const verb = (e: Edge) => (e.kind === "part" ? undefined : linkVerb(e.kind));
  const needs = lay.edges.filter((e) => e.from === b.id && e.kind !== "part");
  const holds = lay.edges.filter((e) => e.from === b.id && e.kind === "part");
  const neededBy = lay.edges.filter((e) => e.to === b.id && e.kind !== "part");
  // a file by its path in the block
  const inBlock = (path: string) => {
    const r = b.roots.find((r) => r.dir && r.path !== "." && path.startsWith(`${r.path}/`));
    return r ? path.slice(r.path.length + 1) : path;
  };
  // where it is: its image, its folders or files, and the manifest it was found in (by its name, in one of them)
  const spots = [
    ...(b.image ? [<span key="image">{b.image}</span>] : []),
    ...b.roots.map((r) => (
      <Link key={r.path} to={at(r)}>
        {where(r.path)}
      </Link>
    )),
    ...b.manifests
      .filter((m) => !b.roots.some((r) => r.path === m.path))
      .map((m) => (
        <Link key={m.path} to={at(m)} title={t("details.found_in", { file: m.path })}>
          {inBlock(m.path)}
        </Link>
      )),
  ];
  const own = blockStatus(b, jobs);
  // what its tests run of its files, how its tests went, and what the security scans found in them
  const covered = checks?.coverage?.blocks.find((c) => c.block === b.id && c.lines > 0);
  const tested = checks?.tests?.blocks.find((x) => x.block === b.id && x.total > 0);
  const found = checks?.findings?.blocks.find((f) => f.block === b.id);
  const open = found ? found.severities.reduce((n, x) => n + x.count, 0) : 0;
  // the pipelines that last ran its jobs, each with those jobs (each once, though the block may
  // name one twice), then those that have not run on the branch
  const ran = (checks?.pipelines ?? [])
    .map((p) => ({ ...p, jobs: [...new Map(p.jobs.filter((j) => b.jobs.includes(j.job)).map((j) => [j.id, j])).values()] }))
    .filter((p) => p.jobs.length > 0);
  const notRun = b.jobs.filter((name) => !jobs.has(name));
  // the pipeline all its jobs are from, which their foot names
  const only = ran.length === 1 ? ran[0].iid : undefined;
  // the people to ask: those named for it first, on the line of their commits or reviews when they made some
  const reviews = new Map(b.reviewers.map((r) => [r.username, r]));
  const committers = new Set(b.people.flatMap((p) => (p.username ? [p.username] : [])));
  const onlyReviewed = b.reviewers.filter((r) => !committers.has(r.username));
  const named = new Set(b.owners.flatMap((o) => (o.startsWith("@") ? [o.slice(1).toLowerCase()] : [])));
  const isNamed = (username?: string | null) => !!username && named.has(username.toLowerCase());
  const active = new Set([...committers, ...onlyReviewed.map((r) => r.username)].map((u) => u.toLowerCase()));
  const isMe = (username?: string | null) => !!me && !!username && username.toLowerCase() === me.toLowerCase();
  const declared = (
    <span className="smart-tag" title={t("details.declared_hint")}>
      {t("details.declared")}
    </span>
  );
  const person = (p: Block["people"][number]) => {
    // who changed it and reviewed it too: both, by the latest
    const r = p.username ? reviews.get(p.username) : undefined;
    const last = r && r.last > p.last ? r.last : p.last;
    return (
      <li key={`p:${p.name}`}>
        <Avatar name={p.name} username={p.username} />
        <span className="grow">
          <span className="smart-line">
            {p.username ? <UserLink username={p.username}>{p.name}</UserLink> : p.name}
            {isNamed(p.username) && declared}
          </span>
          <span className="smart-sub">
            <span title={last}>
              {t("count.commits", { count: p.commits })}
              {r && ` · ${t("count.reviews", { count: r.reviews })}`} · {ago(last)}
            </span>
            {fix && isMe(p.username) && (
              <>
                {" · "}
                <button type="button" className="smart-me" title={t("details.leave_hint")} onClick={() => fix({ kind: "exclude", who: p.name })}>
                  {t("details.leave")}
                </button>
              </>
            )}
          </span>
        </span>
      </li>
    );
  };
  const reviewer = (r: Block["reviewers"][number]) => (
    <li key={`r:${r.username}`}>
      <Avatar name={r.name || r.username} username={r.username} />
      <span className="grow">
        <span className="smart-line">
          <UserLink username={r.username}>{r.name || r.username}</UserLink>
          {isNamed(r.username) && declared}
        </span>
        <span className="smart-sub" title={r.last}>
          {t("count.reviews", { count: r.reviews })} · {ago(r.last)}
        </span>
      </span>
    </li>
  );
  // named, without a commit or a review in the window
  const owner = (o: string) => {
    const handle = ownerPath(o);
    return (
      <li key={`o:${o}`}>
        <Avatar name={handle ?? o} username={handle && !handle.includes("/") ? handle : undefined} />
        <span className="grow">
          <span className="smart-line">
            {handle ? <Link to={`/${handle}`}>{o}</Link> : o}
            {declared}
          </span>
        </span>
      </li>
    );
  };
  const people = [
    ...b.people.filter((p) => isNamed(p.username)).map(person),
    ...onlyReviewed.filter((r) => isNamed(r.username)).map(reviewer),
    ...b.owners.filter((o) => !(o.startsWith("@") && active.has(o.slice(1).toLowerCase()))).map(owner),
    ...b.people.filter((p) => !isNamed(p.username)).map(person),
    ...onlyReviewed.filter((r) => !isNamed(r.username)).map(reviewer),
  ];
  const total = b.languages.reduce((n, l) => n + l.files, 0) || 1;
  const langs = b.languages.slice(0, 5);
  const pctOf = (n: number) => percent(Math.max(1, Math.round((100 * n) / total)));
  return (
    <Panel b={b} says={t("details.says")} close={() => select(null)}>
      {broken && <BrokenBand web={ctx.web} b={broken} />}
      <div className="smart-intro">
        {b.description && <p className="smart-about">{b.description}</p>}
        {spots.length > 0 && (
          <div className="smart-where">
            {spots.flatMap((s, i) =>
              i
                ? [
                    <span key={`sep${i}`} className="sep" aria-hidden>
                      ·
                    </span>,
                    s,
                  ]
                : [s],
            )}
          </div>
        )}
        {b.parent && <div className="muted small">
            <Trans t={t} i18nKey="details.part_of" components={{ block: go(b.parent) }} />
          </div>}
        {own && !(broken && own === "failed") && (
          <div className="smart-states">
            <button
              type="button"
              className={`smart-state ${own}`}
              title={t("ci.see_jobs")}
              onClick={() => glideTo(ci.current)}
            >
              <span aria-hidden>
                <StatusIcon status={own} size={13} />
              </span>
              {t("ci.state", { status: statusWord(own) })}
            </button>
          </div>
        )}
        {waits && (
          <p className="smart-note smart-waits">
            <Hourglass size={14} aria-hidden />
            <span>
              <Trans t={t} i18nKey="waits.note" components={{ block: go(waits) }} />
            </span>
          </p>
        )}
        {/* what it would take away, and who to ask, on that merge request's map */}
        {risk?.map((m) => (
          <p key={m.iid} className="smart-note smart-risk">
            <CircleAlert size={14} aria-hidden />
            <span>
              <Trans
                t={t}
                i18nKey={isMine(m, me) ? "risk.yours" : "risk.theirs"}
                values={{ name: authorOf(m), title: m.title, iid: m.iid }}
                components={{ a: <Link to={blockTo(ctx.web, b.id, m.iid)} /> }}
              />
            </span>
          </p>
        ))}
      </div>
      {over && <MrDoes ctx={ctx} m={over.m} s={over.s} b={b} />}
      {b.files > 0 && (
        <Part icon={FileCode} title={t("details.files")} count={b.files}>
          <div className="lang-bar" role="img" aria-label={langs.map((l) => `${l.name} ${pctOf(l.files)}`).join(", ")}>
            {langs.map((l) => (
              <span key={l.name} style={{ flexGrow: l.files, background: l.color ?? "var(--text-faint)" }} title={`${l.name} ${pctOf(l.files)}`} />
            ))}
          </div>
          <div className="smart-langs">
            {langs.map((l) => (
              <span key={l.name}>
                <span className="lang-dot" style={{ background: l.color ?? "var(--text-faint)" }} />
                {l.name} <span className="muted">{pctOf(l.files)}</span>
              </span>
            ))}
          </div>
        </Part>
      )}
      {people.length > 0 && (
        <Part icon={Users} title={t("details.people")} count={people.length}>
          <ul>{people}</ul>
          {solo(b) && <p className="smart-note">{t("solo.note")}</p>}
          {(b.people.length > 0 || b.reviewers.length > 0) && (
            <p className="muted small">
              {t(b.reviewers.length > 0 ? "details.from_reviews" : "details.from_commits", { count: map.days })}
            </p>
          )}
        </Part>
      )}
      {(b.jobs.length > 0 || covered || tested) && (
        <Part icon={Workflow} title={t("ci.title")} count={ran.reduce((n, p) => n + p.jobs.length, notRun.length) || undefined} at={ci}>
          {/* the foot names the jobs' pipeline: the coverage and the tests name theirs only when it is another */}
          {covered && (
            <p className="smart-coverage">
              <Trans t={t} i18nKey="ci.covered" values={{ percent: percent(covered.covered, covered.lines) }} components={{ strong: <strong /> }} />
              <span className="smart-sub">
                {t("ci.in_files", { count: covered.files })}
                <ReadFrom ctx={ctx} r={covered} commit={map.commit} named={only} />
              </span>
            </p>
          )}
          {tested && <BlockTests ctx={ctx} tests={tested} commit={map.commit} named={only} />}
          {/* each workflow has its own pipeline, and a job runs only when its paths change */}
          {ran.map((p) => (
            <Fragment key={p.iid}>
              <ul className="smart-runs">
                {p.jobs.map((j) => (
                  <li key={j.id}>
                    <StatusIcon status={j.status} size={14} allowFailure={j.allow_failure} />
                    <span className="grow">
                      <Link to={`${ctx.web}/-/jobs/${j.id}`}>{j.name}</Link>
                    </span>
                    {/* how long it took once done */}
                    <span className="meta">
                      {j.duration != null && !["running", "pending", "created", "manual", "scheduled"].includes(j.status) ? duration(j.duration) : statusWord(j.status, j.allow_failure)}
                    </span>
                  </li>
                ))}
              </ul>
              <p className="muted small smart-from">
                <Trans
                  t={t}
                  i18nKey={p.commit !== map.commit ? "ci.from_earlier" : "ci.from"}
                  values={{ iid: p.iid, workflow: p.workflow }}
                  components={{ a: <Link to={`${ctx.web}/-/pipelines/${p.iid}`} /> }}
                />
                {` · ${p.status === "failed" && !p.jobs.some(broke) ? t("ci.other_jobs", { status: statusWord(p.status) }) : statusWord(p.status)} · ${ago(p.created_at)}`}
              </p>
            </Fragment>
          ))}
          {notRun.length > 0 && (
            <ul className="smart-runs">
              {notRun.map((name) => (
                <li key={name}>
                  <span className="grow">
                    <code>{name}</code>
                  </span>
                  {checks && <span className="meta">{t("ci.not_run")}</span>}
                </li>
              ))}
            </ul>
          )}
        </Part>
      )}
      {found && (
        <Part icon={ShieldAlert} title={t("findings.title")} count={open}>
          <ul className="smart-findings">
            {found.first.map((f) => (
              <li key={f.id}>
                <SeverityBadge severity={f.severity} />
                <span className="grow">
                  <span className="smart-line">
                    <Link to={`${ctx.web}/-/security?finding=${f.id}`}>{f.title}</Link>
                  </span>
                  <span className="smart-sub" title={f.file}>
                    {inBlock(f.file)}
                  </span>
                </span>
              </li>
            ))}
          </ul>
          <p className="muted small">
            {open > found.first.length ? (
              <>
                <Link to={`${ctx.web}/-/security`}>{t("findings.more", { count: open - found.first.length })}</Link>
                {" · "}
                {t("findings.open_list", {
                  list: found.severities.map((x) => t(`findings.${x.severity as "critical"}`, { count: x.count, defaultValue: `${num(x.count)} ${x.severity}` })).join(", "),
                })}
              </>
            ) : (
              t("findings.open")
            )}
          </p>
        </Part>
      )}
      {needs.length > 0 && (
        <Part icon={ArrowRight} title={t("needs")} count={needs.length}>
          <ul>{needs.map((e) => row(e.to, verb(e), e))}</ul>
        </Part>
      )}
      {holds.length > 0 && (
        <Part icon={Boxes} title={t("details.contains")} count={holds.length}>
          <ul>{holds.map((e) => row(e.to))}</ul>
        </Part>
      )}
      {neededBy.length > 0 && (
        <Part icon={ArrowLeft} title={t("used_by")} count={neededBy.length}>
          <ul>{neededBy.map((e) => row(e.from, verb(e), e))}</ul>
        </Part>
      )}
      <Impact b={b} lay={lay} byId={byId} usedBy={new Set(neededBy.map((e) => e.from))} chain={chain} setChain={setChain} go={go} />
      {history && (history.told.length > 0 || history.start) && (
        <BlockHistory ctx={ctx} told={history.told} start={history.start} name={(id) => (byId.get(id) ? title(byId.get(id)!) : id)} open={history.open} drawn={history.drawn} />
      )}
      {fix && <Fix key={b.id} b={b} map={map} me={me} fix={fix} />}
    </Panel>
  );
}

/** A chosen block's panel: its name stays at the top, over what is told of it; once that scrolls, a
 *  line parts them. `says`: what is told, after its name, for assistive tech. */
function Panel({ b, says, close, children }: { b: Block; says: string; close: () => void; children: ReactNode }) {
  const { t } = useTranslation(["smartView", "blocks"]);
  const [scrolled, setScrolled] = useState(false);
  return (
    <aside className={`side-card smart-panel${scrolled ? " scrolled" : ""}`} aria-label={`${title(b)}, ${says}`} onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 0)}>
      <header className="smart-panel-head" style={{ "--k": kindColor(b) } as CSSProperties}>
        <BlockMark b={b} />
        <div className="grow">
          <h2>{title(b)}</h2>
          <div className="smart-panel-kind">
            {kindAndRole(b)}
            {b.configured && ` · ${t("details.from_file")}`}
          </div>
        </div>
        <button type="button" className="icon-btn" aria-label={t("details.close")} title={t("details.close_hint")} onClick={close}>
          <X size={14} />
        </button>
      </header>
      {children}
    </aside>
  );
}

/** A day, as a chapter of the history says when it came: `24 Nov 2026`. */
// written once each: a timeline's dots each have their date, on every render
const dates = new Map<string, string>();
const longDate = (at: string) => {
  const key = `${i18next.language} ${at}`;
  const known = dates.get(key);
  if (known) return known;
  const said = dayOf(at);
  dates.set(key, said);
  return said;
};
/** `Nov 2026`. */
const month = (at: string) => inLocale(new Date(at), { month: "short", year: "numeric" });

/** Someone by name, a link to their profile when they have an account here. */
function Person({ p }: { p: { name: string; username?: string | null } }) {
  return p.username ? <UserLink username={p.username}>{p.name}</UserLink> : <>{p.name}</>;
}

/** Where a chapter of the history comes from: its merge request (`!12 Its title`), else its
 *  commit's title. `short`: the merge request's number, or the commit's start, alone. */
function ChapterLink({ ctx, c, short }: { ctx: Ctx; c: Chapter; short?: boolean }) {
  useTranslation(); // longDate, again as the language changes
  const mr = c.merge_request;
  const tip = `${mr ? `!${mr.iid} ${mr.title}` : c.title} · ${c.author.name} · ${longDate(c.at)}`;
  if (mr) {
    return (
      <Link to={`${ctx.web}/-/merge_requests/${mr.iid}`} title={tip}>
        !{mr.iid}
        {!short && ` ${mr.title}`}
      </Link>
    );
  }
  return (
    <Link to={`${ctx.web}/-/commit/${c.commit}`} className={short ? "sha" : undefined} title={tip}>
      {short ? c.commit.slice(0, 7) : c.title}
    </Link>
  );
}

/** What a chapter did to a block, in a few words. */
function eventWords(e: Event, name: (id: string) => string): string {
  switch (e.did) {
    case "added":
      return say("event.added");
    case "removed":
      return say("event.removed");
    case "renamed":
      return say("event.renamed", { name: e.from });
    case "kind":
      return `${kindWord(e.from)} → ${kindWord(e.to)}`;
    case "needs":
      return `${capital(linkVerb(e.link.kind, "now"))} ${name(e.link.to)}`;
    case "drops":
      return `${capital(linkVerb(e.link.kind, "gone"))} ${name(e.link.to)}`;
    case "used":
      return say(`event.used.${e.link.kind}`, { name: name(e.link.from) });
    case "unused":
      return say(`event.unused.${e.link.kind}`, { name: name(e.link.from) });
  }
}

/** The chapters shown at first in a block's history; the older ones on asking. */
const SHOWN_CHAPTERS = 5;
/** What one chapter did to a block, told whole up to this many lines; past it, one fewer, and how
 *  many more there are. */
const SHOWN_EVENTS = 4;

/** What the history tells of a block, the latest first: each commit that changed it or its links, a
 *  line for each thing it did, then its merge request (or commit), who made it, and the map of that
 *  day. */
function BlockHistory({
  ctx,
  told,
  start,
  name,
  at,
  open,
  drawn = true,
}: {
  ctx: Ctx;
  told: Told[];
  start?: S["HistoryStart"] | null;
  name: (id: string) => string;
  /** The commit whose map is shown, when it is not the map of now. */
  at?: string;
  /** Opens the map as it was once a commit was made. */
  open: (commit: string) => void;
  /** Whether that day is a map: a phone has its words alone. */
  drawn?: boolean;
}) {
  const { t } = useTranslation(["smartView", "blocks"]);
  const [all, setAll] = useState(false);
  const here = told.findIndex((x) => x.chapter.commit === at);
  const shown = all || here >= SHOWN_CHAPTERS ? told : told.slice(0, SHOWN_CHAPTERS);
  const added = told.some((x) => x.events.some((e) => e.did === "added"));
  // the day shown stays in sight in its panel, which alone scrolls for it
  const day = useRef<HTMLLIElement>(null);
  useEffect(() => {
    const li = day.current;
    const panel = li?.closest<HTMLElement>(".smart-panel");
    if (!li || !panel) return;
    const top = li.offsetTop - parseFloat(getComputedStyle(li).scrollMarginTop);
    const bottom = li.offsetTop + li.offsetHeight + parseFloat(getComputedStyle(panel).paddingBottom) - panel.clientHeight;
    if (panel.scrollTop > top) panel.scrollTop = top;
    else if (panel.scrollTop < bottom) panel.scrollTop = Math.min(top, bottom);
  }, [at]);
  return (
    <Part icon={HistoryIcon} title={t("bar.history")} count={told.length || undefined}>
      {shown.length > 0 && (
        <ul className="smart-told">
          {shown.map(({ chapter: c, events }, i) => {
            const whole = events.length <= SHOWN_EVENTS ? events.length : SHOWN_EVENTS - 1;
            return (
              <li key={`${c.commit}:${c.at}`} ref={i === here ? day : undefined} className={i === here ? "current" : undefined} aria-current={i === here || undefined}>
                {events.slice(0, whole).map((e, n) => (
                  <span key={n}>{eventWords(e, name)}</span>
                ))}
                {events.length > whole && <span className="muted">{t("history.more", { count: events.length - whole })}</span>}
                <span className="smart-sub">
                  <ChapterLink ctx={ctx} c={c} /> · <Person p={c.author} />
                </span>
                {i === here ? (
                  <span className="smart-sub">{t("history.this_day")}</span>
                ) : (
                  <button type="button" className="link-btn small" onClick={() => open(c.commit)}>
                    {t(drawn ? "history.see_map" : "history.see_all", { date: longDate(c.at) })}
                  </button>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {told.length > shown.length && (
        <button type="button" className="smart-go small" onClick={() => setAll(true)}>
          {t("history.older", { count: told.length - shown.length })}
        </button>
      )}
      {start && !added && <p className="muted small">{t("history.here_before", { date: longDate(start.at) })}</p>}
    </Part>
  );
}

/** Names in a line: `a, b and c`; past `max`, `a, b, c and 9 more`. */
const names = (list: string[], max = 6) => (list.length > max ? say("history.names_more", { names: list.slice(0, max - 1).join(", "), count: list.length - max + 1 }) : listedAnd(list));

/** What a chapter changed, in words: the blocks that came or went together in a line, and the
 *  links of a block that came or went alike (an image built from the whole repository's). */
function chapterLines(c: Chapter, name: (id: string) => string): string[] {
  const ch = c.changes;
  // a block it added, as the map has it; one it removed, as the chapter knew it
  const blocks = (did: "adds" | "removes", list: S["ChapterBlock"][], call: (b: S["ChapterBlock"]) => string) =>
    list.length === 1
      ? [say(`history.${did}`, { name: call(list[0]), kind: kindWord(list[0].kind) })]
      : list.length
        ? [say(`history.${did}_many`, { count: list.length, names: names(list.map(call)) })]
        : [];
  const out = [
    ...blocks("adds", ch.blocks_added, (b) => name(b.id)),
    ...blocks("removes", ch.blocks_removed, chapterTitle),
    ...ch.blocks_renamed.map((r) => say("history.renames", { from: chapterTitle(r.from), to: chapterTitle(r.to) })),
    ...ch.kinds_changed.map((k) => say("history.kind", { name: name(k.id), from: kindWord(k.from), to: kindWord(k.to) })),
  ];
  const links = (list: S["MapLink"][], now: boolean) => {
    const alike = new Map<string, S["MapLink"][]>();
    for (const l of list) alike.set(`${l.from} ${l.kind}`, [...(alike.get(`${l.from} ${l.kind}`) ?? []), l]);
    for (const [first, ...more] of alike.values()) {
      out.push(say("tip.link", { from: name(first.from), verb: linkVerb(first.kind, now ? "now" : "gone"), to: names([first, ...more].map((l) => name(l.to))) }));
    }
  };
  links(ch.links_added, true);
  links(ch.links_removed, false);
  return out;
}

/** The lines of a chapter told at first. */
const SHOWN_LINES = 10;
const NO_JOBS: Jobs = new Map();
const NO_WAIT = () => undefined;
/** How long a step stays while the history plays. */
const PLAY_STEP = 1400;

/** The history in a line: from how many blocks, when, to how many now, by how many changes and
 *  people. */
function storyLine(h: S["MapHistory"], now: number) {
  const s = storyOf(h, now);
  const said = {
    from: say("count.blocks", { count: s.from }),
    now: say("count.blocks", { count: now }),
    changes: say("count.changes", { count: s.changes }),
    people: say("count.people", { count: s.people }),
  };
  return s.since ? say("history.story", { ...said, month: month(s.since) }) : say("history.story_start", said);
}

/** What a browser last saw of a project's history: the commit it was read to, its latest chapter, and
 *  when that one came. */
type Seen = { head: string; last: string; at: string };

/** The chapters of a project's history come since this browser last saw it: none the first time, nor
 *  while the branch has not moved (read again by a newer engine, its history may tell more). Read
 *  once, when the history comes; what is seen is kept for the next visit, in this browser only. */
function useLastVisit(projectId: number, h: S["MapHistory"] | undefined): Chapter[] | null {
  const [unseen, setUnseen] = useState<Chapter[] | null>(null);
  useEffect(() => {
    if (unseen || !h?.head || !h.chapters.length) return;
    const key = `smart-view.seen.${projectId}`;
    const latest = h.chapters[h.chapters.length - 1];
    const was = readPref<Seen | null>(key, null);
    // nothing kept, or what an older version did: a first visit
    if (!was?.head || was.head === h.head) setUnseen([]);
    else {
      const { last, at } = was;
      const seen = h.chapters.findIndex((c) => c.commit === last);
      // the latest seen is no longer told (a revert took it out, or the branch was rewritten): what
      // came after it, by when it came
      setUnseen(seen >= 0 ? h.chapters.slice(seen + 1) : h.chapters.filter((c) => Date.parse(c.at) > Date.parse(at)));
    }
    writePref<Seen>(key, { head: h.head, last: latest.commit, at: latest.at });
  }, [unseen, h, projectId]);
  return unseen;
}

/** The first changes of a few chapters, in words. */
function visitWords(chapters: Chapter[], name: (id: string) => string) {
  const lines = chapters.flatMap((c) => chapterLines(c, name));
  return `${lines.length > 1 ? say("visit.two", { a: lines[0], b: lines[1] }) : (lines[0] ?? "")}${lines.length > 2 ? "…" : "."}`;
}

/** What a chapter did to each block and link, by the ids they keep: what the step after it has that
 *  the one before had not (added), the other way (removed), or has otherwise (renamed, another
 *  kind: changed). */
function marksOf(step: Step, before: Step) {
  const blocks = new Map<string, Mark>();
  const links = new Map<string, Mark>();
  for (const [id, b] of step.blocks) {
    const was = before.blocks.get(id);
    if (!was) blocks.set(id, "added");
    else if (was.name !== b.name || was.kind !== b.kind) blocks.set(id, "changed");
  }
  for (const id of before.blocks.keys()) if (!step.blocks.has(id)) blocks.set(id, "removed");
  for (const key of step.links.keys()) if (!before.links.has(key)) links.set(key, "added");
  for (const key of before.links.keys()) if (!step.links.has(key)) links.set(key, "removed");
  return { blocks, links };
}

type HistoryProps = {
  ctx: Ctx;
  map: S["RepoMap"];
  history: S["MapHistory"];
  /** What it tells of each block, by the id the block has now. */
  told: Map<string, Told[]>;
  /** The chapter shown, by its commit: the latest when the history has none of it. */
  at: string;
  /** Another chapter; none: back to the map of now. */
  setAt: (commit: string | null) => void;
  room: number;
  /** Follows the width the view has. */
  measure: (el: HTMLDivElement | null) => void;
  /** The block chosen, if any: its history stays beside the map, to go from a day to another. */
  chosen: string | null;
  select: (id: string | null) => void;
};

/** The map through its history, a chapter at a time. Every block that ever was keeps one place:
 *  a step shows those it has. What the commit brought fades in, what it took away stays the step,
 *  faded, and the view goes to a change out of sight; what it changed is said in words, with why
 *  (its merge request's description). It plays too, a step after another. */
function HistoryView({ ctx, map, history, told: of, at, setAt, room, measure, chosen: asked, select }: HistoryProps) {
  const { t } = useTranslation(["smartView", "blocks"]);
  const chapters = history.chapters;
  const found = chapters.findIndex((c) => c.commit === at);
  const index = found >= 0 ? found : chapters.length - 1;
  const c = chapters[index];
  const told = useMemo(() => replay(map, history), [map, history]);
  // every block and link laid out once
  const laid = useQuery({ queryKey: ["map-all", ctx.p.id, history.head, map.commit], queryFn: () => plan(told.all), staleTime: Infinity });
  const lay = laid.data;
  const step = told.steps[index];
  const before = index > 0 ? told.steps[index - 1] : told.base;
  const marks = useMemo(() => marksOf(step, before), [step, before]);
  // each block as it was then; one the step has not, as it last was
  const byId = useMemo(() => {
    const out = new Map(told.all.blocks.map((b) => [b.id, b]));
    for (const [id, b] of before.blocks) out.set(id, b);
    for (const [id, b] of step.blocks) out.set(id, b);
    return out;
  }, [told, step, before]);
  const states = useMemo(() => {
    const out = new Map<string, NodeState>();
    for (const b of told.all.blocks) out.set(b.id, marks.blocks.get(b.id) ?? (step.blocks.has(b.id) ? "present" : "absent"));
    return out;
  }, [told, marks, step]);
  const edgeStates = useMemo(() => {
    const out = new Map<string, NodeState>();
    for (const e of lay?.drawn ?? []) {
      if (e.kind === "part") {
        out.set(edgeId(e), states.get(e.from) === "absent" || states.get(e.to) === "absent" ? "absent" : "present");
        continue;
      }
      const key = linkKey({ from: e.from, to: e.to, kind: e.kind });
      out.set(edgeId(e), marks.links.get(key) ?? (step.links.has(key) ? "present" : "absent"));
    }
    return out;
  }, [lay, states, marks, step]);
  // what to look at: the blocks the commit changed, and those its links join
  const lit = useMemo(() => {
    const out = new Set(marks.blocks.keys());
    for (const key of marks.links.keys()) {
      const [from, , to] = key.split(" ");
      out.add(from);
      out.add(to);
    }
    return out;
  }, [marks]);
  const [playing, setPlaying] = useState(false);
  // played again from its end: the first chapter is on its way (the address changes in a
  // transition, after `playing`), and the end seen meanwhile does not stop it
  const restart = useRef(false);
  // a step after another while it plays, then it stops at the latest
  useEffect(() => {
    if (!playing) return;
    const next = chapters[index + 1];
    if (!next) {
      if (!restart.current) setPlaying(false);
      return;
    }
    restart.current = false;
    // not once a link was clicked: a step changes the address, and would bring the map back
    const timer = window.setTimeout(() => (isLeaving() ? setPlaying(false) : setAt(next.commit)), PLAY_STEP);
    return () => window.clearTimeout(timer);
  }, [playing, index, chapters, setAt]);
  // a step chosen stops the playing
  const go = (i: number) => {
    restart.current = false;
    setPlaying(false);
    if (chapters[i]) setAt(chapters[i].commit);
  };
  const play = () => {
    if (playing) {
      restart.current = false;
      return setPlaying(false);
    }
    // from the start when it is at its end
    if (index === chapters.length - 1) {
      if (chapters.length < 2) return;
      restart.current = true;
      setAt(chapters[0].commit);
    }
    setPlaying(true);
  };
  // the releases: the tags every page reads (one query, one cache)
  const tags = useTags(ctx);
  const releases = useMemo(() => (tags.data ?? []).flatMap((x) => (x.commit ? [{ name: x.name, at: x.commit.committed_at }] : [])), [tags.data]);
  // a block this chapter removed or renamed is named as it was
  const gone = new Map([...c.changes.blocks_removed.map((b): [string, string] => [b.id, chapterTitle(b)]), ...c.changes.blocks_renamed.map((r): [string, string] => [r.from.id, chapterTitle(r.from)])]);
  const then = new Map([...before.blocks, ...step.blocks].map(([, b]) => [b.id, b]));
  const name = (id: string) => (then.get(id) ? title(then.get(id)!) : (gone.get(id) ?? id));
  const lines = chapterLines(c, name);
  const first = index === 0 && !history.start;
  const when = longDate(c.at);
  const mr = c.merge_request;
  const loose = lay ? lay.loose.filter((id) => states.get(id) !== "absent") : [];
  const marked = lay ? [...lit].filter((id) => lay.at.has(id)) : [];
  // no canvas on a phone, where the words alone tell it
  const drawn = room >= LIST_BELOW ? lay : undefined;
  const framed = !!drawn?.graph.length;
  const b = asked ? byId.get(asked) : undefined;
  const panel = b && (
    <Panel key={asked} b={b} says={t("history.says")} close={() => select(null)}>
      {states.get(asked!) === "absent" && <p className="muted small">{t("history.absent", { date: when })}</p>}
      <BlockHistory ctx={ctx} told={of.get(asked!) ?? []} start={history.start} name={(id) => (byId.get(id) ? title(byId.get(id)!) : id)} at={c.commit} open={setAt} />
    </Panel>
  );
  return (
    <div className="smart-history" role="region" aria-label={t("history.title")} ref={measure}>
      <div className="smart-history-bar">
        <button type="button" className="icon-btn" aria-label={t(playing ? "history.pause" : "history.play")} title={t(playing ? "history.pause" : "history.play")} onClick={play}>
          {playing ? <Pause size={15} /> : <Play size={15} />}
        </button>
        <button type="button" className="icon-btn" aria-label={t("history.before")} title={t("history.before")} disabled={index === 0} onClick={() => go(index - 1)}>
          <ChevronLeft size={15} />
        </button>
        <Timeline chapters={chapters} index={index} onChange={go} releases={releases} />
        <button type="button" className="icon-btn" aria-label={t("history.after")} title={t("history.after")} disabled={index === chapters.length - 1} onClick={() => go(index + 1)}>
          <ChevronRight size={15} />
        </button>
        <span className="meta">
          {t("history.of", { n: index + 1, total: chapters.length })}
        </span>
        <button type="button" className="btn small" onClick={() => setAt(null)}>
          {t("history.back")}
        </button>
      </div>
      <p className="smart-history-story">{storyLine(history, map.blocks.length)}</p>
      <div className="smart-history-chapter" aria-live="polite">
        <div className="smart-history-title">
          <span className="meta">{when}</span>
          <ChapterLink ctx={ctx} c={c} />
          <span className="meta"><Person p={c.author} /></span>
          {mr && mr.comments > 0 && (
            <Link className="meta" to={`${ctx.web}/-/merge_requests/${mr.iid}`}>
              {t("count.comments", { count: mr.comments })}
            </Link>
          )}
        </div>
        {mr?.description && <p className="smart-history-why">{mr.description}</p>}
        {first ? (
          <p>
            {t("history.first", { blocks: t("count.blocks", { count: step.blocks.size }), links: t("count.links", { count: step.links.size }) })}
          </p>
        ) : (
          <ul>
            {lines.slice(0, SHOWN_LINES).map((l) => (
              <li key={l}>{l}</li>
            ))}
            {lines.length > SHOWN_LINES && <li className="muted">{t("history.more", { count: lines.length - SHOWN_LINES })}</li>}
          </ul>
        )}
      </div>
      {drawn && (
        <div className={`smart-layout${panel && !framed ? " open" : ""}`}>
          <div className="smart-main">
            {framed && (
              <Canvas
                key={drawn.id}
                lay={drawn}
                byId={byId}
                jobs={NO_JOBS}
                waitsOn={NO_WAIT}
                chosen={b ? asked : null}
                joined
                lit={lit}
                fit={marked.length ? { ids: marked, key: marked.join(" ") } : undefined}
                select={select}
                room={room}
                panel={panel}
                states={states}
                edgeStates={edgeStates}
                follow
              />
            )}
            {loose.length > 0 && (
              <section className="smart-group" aria-label={t("not_linked")}>
                <h2>{t("not_linked")}</h2>
                <div className="smart-grid">
                  {loose.map((id) => (
                    <BlockCard key={id} b={byId.get(id)!} status={null} chosen={id === asked} dim={!lit.has(id) && id !== asked} mark={markOf(states.get(id))} onSelect={() => select(id)} />
                  ))}
                </div>
              </section>
            )}
          </div>
          {!framed && panel}
        </div>
      )}
    </div>
  );
}

/** A number kept within `lo` and `hi`. */
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
/** Where a label at `x` (in % of the line) is pinned: on it, but by its start or its end near the
 *  line's ends, so that it does not overflow. */
const pin = (x: number) => (x < 10 ? "start" : x > 90 ? "end" : "");
/** What a chapter is called: its merge request's title, else its commit's. */
const chapterName = (c: Chapter) => c.merge_request?.title ?? c.title;

/** The history as a line of its commits, the oldest on the left: a dot each, bigger as it changed
 *  more, the five biggest named above (where they leave each other room), the releases marked, the
 *  years (or the months) below. A slider: the arrows, Page Up and Down, Home and End move it, a
 *  click or a drag too. */
function Timeline({ chapters, index, onChange, releases }: { chapters: Chapter[]; index: number; onChange: (i: number) => void; releases: { name: string; at: number }[] }) {
  const { t } = useTranslation("smartView");
  const track = useRef<HTMLDivElement>(null);
  const n = chapters.length;
  const pos = useCallback((i: number) => (n > 1 ? (i / (n - 1)) * 100 : 50), [n]);
  const sizes = useMemo(() => chapters.map(size), [chapters]);
  const most = Math.max(1, ...sizes);
  const named = useMemo(() => {
    const out: number[] = [];
    const biggest = [...sizes.keys()].sort((a, b) => sizes[b] - sizes[a]).slice(0, 5);
    for (const i of biggest.sort((a, b) => a - b)) if (out.every((j) => Math.abs(pos(i) - pos(j)) > 16)) out.push(i);
    return out;
  }, [sizes, pos]);
  const ticks = useMemo(() => {
    const years = new Set(chapters.map((c) => new Date(c.at).getFullYear())).size > 1;
    const label = (at: string) => inLocale(new Date(at), years ? { year: "numeric" } : { month: "short" });
    const out: { i: number; label: string }[] = [];
    chapters.forEach((c, i) => {
      const l = label(c.at);
      if (i > 0 && l === label(chapters[i - 1].at)) return;
      if (out.length && pos(i) - pos(out[out.length - 1].i) < 9) return;
      out.push({ i, label: l });
    });
    return out;
  }, [chapters, pos, t]);
  // a release between the commits it came between
  const flags = useMemo(() => {
    const first = Date.parse(chapters[0].at) / 1000;
    const last = Date.parse(chapters[n - 1].at) / 1000;
    return releases
      .filter((r) => r.at >= first && r.at <= last)
      .map((r) => {
        const after = chapters.findIndex((c) => Date.parse(c.at) / 1000 > r.at);
        return { name: r.name, x: pos(after < 0 ? n - 1 : clamp(after - 0.5, 0, n - 1)) };
      });
  }, [releases, chapters, n, pos]);
  const at = (clientX: number) => {
    const r = track.current!.getBoundingClientRect();
    return Math.round(clamp((clientX - r.left) / r.width, 0, 1) * (n - 1));
  };
  const page = Math.max(1, Math.round(n / 10));
  const keys: Record<string, (i: number) => number> = {
    ArrowLeft: (i) => i - 1,
    ArrowDown: (i) => i - 1,
    ArrowRight: (i) => i + 1,
    ArrowUp: (i) => i + 1,
    PageDown: (i) => i - page,
    PageUp: (i) => i + page,
    Home: () => 0,
    End: () => n - 1,
  };
  const c = chapters[index];
  // a step other than this one
  const go = (to: number) => to !== index && onChange(to);
  return (
    <div className="smart-timeline">
      <div className="smart-timeline-names" aria-hidden>
        {named.map((i) => (
          <span key={i} className={pin(pos(i))} style={{ left: `${pos(i)}%` }}>
            {chapterName(chapters[i])}
          </span>
        ))}
      </div>
      <div
        ref={track}
        className="smart-timeline-track"
        role="slider"
        tabIndex={0}
        aria-label={t("history.slider")}
        aria-valuemin={1}
        aria-valuemax={n}
        aria-valuenow={index + 1}
        aria-valuetext={t("history.dated", { date: longDate(c.at), name: chapterName(c) })}
        onKeyDown={(e) => {
          const move = keys[e.key];
          if (!move) return;
          e.preventDefault();
          go(clamp(move(index), 0, n - 1));
        }}
        onPointerDown={(e) => {
          e.currentTarget.setPointerCapture(e.pointerId);
          go(at(e.clientX));
        }}
        onPointerMove={(e) => {
          if (e.currentTarget.hasPointerCapture(e.pointerId)) go(at(e.clientX));
        }}
      >
        <span className="smart-timeline-line" />
        <span className="smart-timeline-done" style={{ transform: `scaleX(${pos(index) / 100})` }} />
        {flags.map((f) => (
          <span key={f.name} className="smart-timeline-flag" style={{ left: `${f.x}%` }} title={t("history.release", { name: f.name })} />
        ))}
        {chapters.map((ch, i) => {
          const r = 3 + 4 * Math.sqrt(sizes[i] / most);
          return (
            <span
              key={`${ch.commit}:${i}`}
              className={`smart-timeline-dot${i <= index ? " past" : ""}`}
              style={{ left: `${pos(i)}%`, width: 2 * r, height: 2 * r }}
              title={t("history.dated", { date: longDate(ch.at), name: chapterName(ch) })}
            />
          );
        })}
        <span className="smart-timeline-thumb" style={{ left: `${pos(index)}%` }} />
      </div>
      <div className="smart-timeline-dates" aria-hidden>
        {ticks.map((x) => (
          <span key={x.i} className={pin(pos(x.i))} style={{ left: `${pos(x.i)}%` }}>
            {x.label}
          </span>
        ))}
      </div>
    </div>
  );
}

/** Corrections of the map, each opening assay.toml in the editor with it written in: checked
 *  there before it is committed. */
function Fix({ b, map, me, fix }: { b: Block; map: S["RepoMap"]; me?: string; fix: (edit: AssayEdit) => void }) {
  const { t } = useTranslation("smartView");
  const [open, setOpen] = useState<"rename" | "merge" | null>(null);
  const [name, setName] = useState(b.name);
  const [about, setAbout] = useState(b.description ?? "");
  const others = map.blocks.filter((x) => x.id !== b.id).sort((x, y) => title(x).localeCompare(title(y)));
  const [into, setInto] = useState(others[0]?.id ?? "");
  const known = !!me && b.owners.some((o) => o.toLowerCase() === `@${me.toLowerCase()}`);
  const called = title(b);
  const keys: Record<string, string> = {};
  if (name.trim() && name.trim() !== b.name) keys.name = name.trim();
  if (about.trim() !== (b.description ?? "")) keys.description = about.trim();
  const toggle = (what: "rename" | "merge") => setOpen(open === what ? null : what);
  return (
    <section className="smart-fix">
      <div className="smart-part-head">
        <h3>
          <Pencil size={14} aria-hidden />
          {t("fix.title")}
        </h3>
      </div>
      <div className="row">
        <button type="button" className={`btn small${open === "rename" ? " on" : ""}`} aria-expanded={open === "rename"} onClick={() => toggle("rename")}>
          {t("fix.rename")}
        </button>
        {others.length > 0 && (
          <button type="button" className={`btn small${open === "merge" ? " on" : ""}`} aria-expanded={open === "merge"} onClick={() => toggle("merge")}>
            {t("fix.merge")}
          </button>
        )}
        <button type="button" className="btn small" title={t("fix.ignore_hint")} onClick={() => fix({ kind: "set", block: b.id, title: called, keys: { ignore: true } })}>
          {t("fix.ignore")}
        </button>
        {me && !known && (
          <button type="button" className="btn small" title={t("fix.know_hint")} onClick={() => fix({ kind: "referent", block: b.id, title: called, who: `@${me}` })}>
            {t("fix.know")}
          </button>
        )}
      </div>
      {open === "rename" && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (Object.keys(keys).length) fix({ kind: "set", block: b.id, title: called, keys });
          }}
        >
          <label>
            {t("fix.name")}
            <input value={name} onChange={(e) => setName(e.target.value)} />
          </label>
          <label>
            {t("fix.about")}
            <input value={about} placeholder={t("fix.about_hint")} onChange={(e) => setAbout(e.target.value)} />
          </label>
          <div className="row">
            <button className="btn small primary" disabled={!Object.keys(keys).length}>
              {t("fix.write")}
            </button>
          </div>
        </form>
      )}
      {open === "merge" && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (into) fix({ kind: "set", block: b.id, title: called, keys: { merge_into: into } });
          }}
        >
          <label>
            {t("part_of")}
            <Select value={into} onChange={setInto} options={others.map((x) => ({ value: x.id, label: title(x) }))} label={t("fix.into")} />
          </label>
          <div className="row">
            <button className="btn small primary" disabled={!into}>
              {t("fix.write")}
            </button>
          </div>
        </form>
      )}
      <p className="muted small">{t("fix.note")}</p>
    </section>
  );
}

/** What a change to the block reaches: what uses it (listed above it), then what holds it and
 *  what all those reach in turn, who knows each and their CI jobs; lit up on the map when asked. */
function Impact({
  b,
  lay,
  byId,
  usedBy,
  chain,
  setChain,
  go,
}: {
  b: Block;
  lay: Plan;
  byId: Map<string, Block>;
  usedBy: Set<string>;
  chain: boolean;
  setChain: (on: boolean) => void;
  go: (id: string) => ReactNode;
}) {
  const { t } = useTranslation("smartView");
  const deps = dependents(lay.edges, [b.id]);
  if (!deps.size) return null;
  // reached straight from it, not using it: what holds it
  const more = [...deps].filter(([id]) => !usedBy.has(id));
  const jobs = [...new Set([...deps.keys()].flatMap((id) => byId.get(id)?.jobs ?? []))];
  const name = (id: string) => (byId.has(id) ? title(byId.get(id)!) : id);
  return (
    <Part
      icon={Zap}
      title={t("impact.title")}
      className="smart-impact"
      action={
        <button type="button" className={`btn small${chain ? " on" : ""}`} aria-pressed={chain} onClick={() => setChain(!chain)}>
          {t("impact.light")}
        </button>
      }
    >
      <p className="smart-lead">{t(!usedBy.size ? "impact.reach" : more.length ? "impact.reach_both" : "impact.reach_users", { count: deps.size })}</p>
      {more.length > 0 && (
        <ul>
          {more.map(([id, through]) => {
            const d = byId.get(id);
            return (
              <li key={id}>
                <RowMark b={d} />
                <span className="grow">
                  <span className="smart-line">{go(id)}</span>
                  <span className="smart-sub">{through ? t("impact.through", { name: name(through) }) : t("impact.holds")}</span>
                </span>
                {d && d.people.length > 0 && (
                  <span className="smart-people">
                    {d.people.slice(0, 3).map((p) => (
                      <Avatar key={p.name} name={p.name} username={p.username} title={p.name} />
                    ))}
                  </span>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {jobs.length > 0 && (
        <p className="smart-jobs">
          <span>{t("impact.jobs")}</span>
          {jobs.map((j) => (
            <code key={j}>{j}</code>
          ))}
        </p>
      )}
    </Part>
  );
}

/** A part of the details: its heading, with an icon and how many it lists, and an action. */
function Part({
  icon: Icon,
  title: heading,
  count,
  action,
  className,
  at,
  children,
}: {
  icon: LucideIcon;
  title: string;
  count?: number;
  action?: ReactNode;
  className?: string;
  at?: Ref<HTMLElement>;
  children: ReactNode;
}) {
  return (
    <section className={className} ref={at}>
      <div className="smart-part-head">
        <h3>
          <Icon size={14} aria-hidden />
          {heading}
          {count != null && <span className="smart-count">{num(count)}</span>}
        </h3>
        {action}
      </div>
      {children}
    </section>
  );
}

/** A block's mark in a list of the details, in its kind's colour. */
function RowMark({ b }: { b?: Block }) {
  return (
    <span className="smart-row-mark" style={b ? ({ "--k": kindColor(b) } as CSSProperties) : undefined} aria-hidden>
      {b && <BlockMark b={b} />}
    </span>
  );
}

function Legend() {
  const { t } = useTranslation("smartView");
  const sample = (dash?: string) => (
    <svg width="22" height="6" aria-hidden>
      <line x1="0" y1="3" x2="22" y2="3" stroke="currentColor" strokeWidth="1.5" strokeDasharray={dash} />
    </svg>
  );
  return (
    <span className="smart-legend">
      <span>
        {sample()} {t("details.declared")}
      </span>
      <span>
        {sample("5 3")} {t("details.guess")}
      </span>
      <span>
        {sample("2 3")} {t("legend.part")}
      </span>
      <span>{t("legend.arrows")}</span>
    </span>
  );
}

/** The blocks only one person knows, with no one else named for them (CODEOWNERS naming that
 *  same person keeps it in one head): the most depended on first. What to share, never a
 *  ranking of people. */
function ToShare({
  ctx,
  map,
  lay,
  select,
  me,
  fix,
  onClose,
}: {
  ctx: Ctx;
  map: S["RepoMap"];
  lay: Plan;
  select: (id: string) => void;
  me?: string;
  fix?: (edit: AssayEdit) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation("smartView");
  // a walk of the links per block: once per map, not on each render of the page
  const rows = useMemo(
    () =>
      map.blocks
        .filter((b) => solo(b) && !b.owners.some((o) => o.toLowerCase() !== `@${b.people[0]?.username ?? ""}`.toLowerCase()))
        .map((b) => ({ b, reach: dependents(lay.edges, [b.id]).size, who: b.people[0] }))
        .sort((x, y) => y.reach - x.reach || title(x.b).localeCompare(title(y.b))),
    [map.blocks, lay.edges],
  );
  // in English, as all that is written into a project: who reads it may have another language
  const issue = (b: Block, who?: Block["people"][number]) =>
    `${ctx.web}/-/issues/new${qs({
      title: `Share what we know of ${title(b)}`, // not words: an issue's text
      description: `Only ${who?.username ? `@${who.username}` : (who?.name ?? "one person")} made a fifth or more of the recent changes to **${title(b)}**${b.roots[0] ? ` (\`${b.roots[0].path}\`)` : ""}, and no one else is named for it.\n\nA walk through it, a README, or a second person to review its changes would help.`,
    })}`;
  return (
    <section className="smart-share" aria-label={t("share.title")}>
      <div className="smart-share-head">
        <HandHeart size={15} aria-hidden />
        <h2 className="grow">{t("share.title")}</h2>
        <button type="button" className="icon-btn" aria-label={t("details.close")} title={t("details.close")} onClick={onClose}>
          <X size={14} />
        </button>
      </div>
      <p className="meta">
        {t(rows.length ? "share.why" : "share.none")}
      </p>
      {rows.length > 0 && (
        <ul>
          {rows.map(({ b, reach, who }) => (
            <li key={b.id}>
              <RowMark b={b} />
              <span className="grow">
                <span className="smart-line">
                  <button type="button" className="smart-go" onClick={() => select(b.id)}>
                    {title(b)}
                  </button>
                </span>
                <span className="smart-sub">
                  {who && <Person p={who} />}
                  {who && ` · ${t("count.commits", { count: who.commits })}`}
                  {` · ${reach ? t("share.reach", { count: reach }) : t("share.no_reach")}`}
                </span>
              </span>
              {fix && me && who?.username !== me && (
                <button type="button" className="btn small ghost" title={t("fix.know_hint")} onClick={() => fix({ kind: "referent", block: b.id, title: title(b), who: `@${me}` })}>
                  {t("fix.know")}
                </button>
              )}
              <Link className="btn small ghost" to={issue(b, who)}>
                {t("share.issue")}
              </Link>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

/** Where a block's coverage or tests were read: the pipeline, when it is not the one the CI part's
 *  foot names (`named`), and whether it ran an earlier commit than the map's. */
function ReadFrom({ ctx, r, commit, named }: { ctx: Ctx; r: { pipeline_iid: number; commit: string }; commit: string; named?: number }) {
  const { t } = useTranslation("smartView");
  if (r.pipeline_iid === named) return null;
  return (
    <>
      {" · "}
      <Trans t={t} i18nKey={r.commit !== commit ? "ci.pipeline_earlier" : "ci.pipeline"} values={{ iid: r.pipeline_iid }} components={{ a: <Link to={`${ctx.web}/-/pipelines/${r.pipeline_iid}`} /> }} />
    </>
  );
}

/** How a block's tests went, in the pipeline they are read from, and the first that failed. */
function BlockTests({ ctx, tests, commit, named }: { ctx: Ctx; tests: S["BlockTests"]; commit: string; named?: number }) {
  const { t } = useTranslation("smartView");
  const passed = tests.total - tests.failed - tests.skipped;
  return (
    <>
      <p className="smart-coverage">
        {tests.failed > 0 ? (
          <Trans t={t} i18nKey="ci.failing" count={tests.total} values={{ failed: tests.failed }} components={{ strong: <strong /> }} />
        ) : (
          <Trans t={t} i18nKey="ci.passing" count={passed} components={{ strong: <strong /> }} />
        )}
        <span className="smart-sub">
          {t("ci.in_jobs", { count: tests.jobs })}
          <ReadFrom ctx={ctx} r={tests} commit={commit} named={named} />
          {tests.skipped > 0 && ` · ${t("ci.skipped", { count: tests.skipped })}`}
        </span>
      </p>
      {tests.failures.length > 0 && (
        <ul className="test-failures smart-failures">
          {tests.failures.map((f, i) => (
            <Failure key={i} c={f} job={f.job} />
          ))}
        </ul>
      )}
      {tests.failed > tests.failures.length && (
        <p className="muted small">
          <Trans
            t={t}
            i18nKey="ci.more_failing"
            count={tests.failed - tests.failures.length}
            values={{ iid: tests.pipeline_iid }}
            components={{ a: <Link to={`${ctx.web}/-/pipelines/${tests.pipeline_iid}`} /> }}
          />
        </p>
      )}
    </>
  );
}

/** The files in no block, what the CI's reports name out of them, what could not be read, and
 *  how to correct the map; over a merge request, only what its map may miss. */
function Notes({ ctx, gitRef, map, checks, over }: { ctx: Ctx; gitRef: string; map: S["RepoMap"]; checks?: S["MapCi"]; over: boolean }) {
  const { t } = useTranslation("smartView");
  const coverage = checks?.coverage;
  const findings = checks?.findings;
  const unread = map.warnings.length > 0 && (
    <div>
      <p>{t("notes.unread")}</p>
      <ul>
        {map.warnings.map((w) => (
          <li key={w}>
            <code>{w}</code>
          </li>
        ))}
      </ul>
    </div>
  );
  if (over) return unread && <div className="smart-notes">{unread}</div>;
  return (
    <div className="smart-notes">
      {map.unassigned > 0 && (
        <details className="smart-unassigned">
          <summary>{t("notes.unassigned", { count: map.unassigned })}</summary>
          <p>
            {map.unassigned_sample.map((f, i) => (
              <span key={f}>
                {i > 0 && ", "}
                <Link to={refLink(ctx.web, "blob", gitRef, f)}>
                  <code>{f}</code>
                </Link>
              </span>
            ))}
            {map.unassigned > map.unassigned_sample.length && ", …"}
          </p>
        </details>
      )}
      {coverage?.elsewhere && (
        <p>
          <Trans
            t={t}
            i18nKey="notes.coverage"
            count={coverage.elsewhere.files}
            values={{ iid: coverage.elsewhere.pipeline_iid }}
            components={{ a: <Link to={`${ctx.web}/-/pipelines/${coverage.elsewhere.pipeline_iid}`} /> }}
          />
        </p>
      )}
      {checks?.tests?.elsewhere && (
        <p>
          <Trans
            t={t}
            i18nKey="notes.tests"
            count={checks.tests.elsewhere.tests}
            values={{ iid: checks.tests.elsewhere.pipeline_iid }}
            components={{ a: <Link to={`${ctx.web}/-/pipelines/${checks.tests.elsewhere.pipeline_iid}`} /> }}
          />
        </p>
      )}
      {findings && findings.elsewhere > 0 && (
        <p>
          <Trans t={t} i18nKey="notes.findings" count={findings.elsewhere} components={{ a: <Link to={`${ctx.web}/-/security`} /> }} />
        </p>
      )}
      {unread}
      <p>
        <Trans t={t} i18nKey="notes.about" components={{ code: <code /> }} />
      </p>
    </div>
  );
}

const WAITING = ["pending", "created", "preparing", "waiting_for_resource", "scheduled"];

/** A job that failed, and was not allowed to. */
const broke = (j: S["MapJob"]) => j.status === "failed" && !j.allow_failure;

/** A block's CI: failed when one of its jobs did (unless allowed to), running while one runs. */
function blockStatus(b: Block, jobs: Jobs): string | null {
  const mine = b.jobs.flatMap((name) => jobs.get(name) ?? []);
  if (!mine.length) return null;
  if (mine.some(broke)) return "failed";
  if (mine.some((j) => j.status === "running" || j.status === "canceling")) return "running";
  if (mine.some((j) => WAITING.includes(j.status))) return "pending";
  if (mine.every((j) => ["success", "skipped", "manual"].includes(j.status) || (j.status === "failed" && j.allow_failure))) return "success";
  return mine[0].status;
}

/** Where a block of the graph is, from the graph's top left, inside the blocks holding it. */
function absolute(lay: Plan, id: string): { x: number; y: number } {
  const p = lay.at.get(id)!;
  if (!p.inside) return { x: p.x, y: p.y };
  const o = absolute(lay, p.inside);
  return { x: o.x + p.x, y: o.y + p.y };
}

type Box = { left: number; top: number; right: number; bottom: number };
/** A card whole in a frame `width` by `height`. */
const within = (c: Box, width: number, height: number) => c.left >= 0 && c.top >= 0 && c.right <= width && c.bottom <= height;

/** Where a block's card is in the frame, seen at `view`: of one holding others, at the top of its
 *  frame. */
function cardIn(lay: Plan, id: string, view: { x: number; y: number; zoom: number }): Box {
  const at = absolute(lay, id);
  const inset = lay.holders.has(id) ? INSET : 0;
  const left = view.x + (at.x + inset) * view.zoom;
  const top = view.y + (at.y + inset) * view.zoom;
  return { left, top, right: left + W * view.zoom, bottom: top + H * view.zoom };
}

/** The view that shows the blocks of `fit` whole, in a frame `width` by `height` (its border within)
 *  whose right `side` is covered: clear of the `corner`'s buttons, no closer than it asks, else than
 *  the cards are now. */
function viewOf(lay: Plan, { ids, closest }: Fit, now: number, width: number, height: number, side: number, corner: { h: number }) {
  const at = ids.map((id) => ({ ...absolute(lay, id), of: lay.at.get(id)! }));
  const x = Math.min(...at.map((p) => p.x));
  const y = Math.min(...at.map((p) => p.y));
  const all = { x, y, width: Math.max(...at.map((p) => p.x + p.of.w)) - x, height: Math.max(...at.map((p) => p.y + p.of.h)) - y };
  const px = (n: number): `${number}px` => `${n}px`;
  return getViewportForBounds(all, width, height - 2, 0.4, closest ?? now, { top: px(MARGIN), right: px(side + MARGIN), bottom: px(corner.h), left: px(MARGIN) });
}

/** The height that shows the most of a graph taller than its frame, from its left side: each card's
 *  top is tried, and the first of the best kept. Its top alone may hold nothing: the columns are
 *  centred on one another. */
function fullest(lay: Plan, at: { x: number; zoom: number }, width: number, height: number, corner: { w: number; h: number }): number {
  const cards = lay.graph.map((id) => cardIn(lay, id, { ...at, y: 0 }));
  const lowest = height - MARGIN - lay.height * at.zoom;
  let best = { y: MARGIN, n: -1 };
  for (const y of new Set([MARGIN, ...cards.map((c) => Math.max(lowest, MARGIN - c.top))].sort((a, b) => b - a))) {
    const shift = cornerShift(lay, { ...at, y }, height, corner);
    const n = cards.filter((c) => within({ left: c.left + shift, top: c.top + y, right: c.right + shift, bottom: c.bottom + y }, width, height)).length;
    if (n > best.n) best = { y, n };
  }
  return best.y;
}

/** The view that opens on these blocks at `zoom`: the first, and those after it that fit beside it,
 *  in the middle of the frame as far as the graph's edges let, clear of the `corner`'s buttons. */
function lookAt(lay: Plan, ids: string[], zoom: number, width: number, height: number, corner: { w: number; h: number }) {
  const cards = ids.map((id) => cardIn(lay, id, { x: 0, y: 0, zoom }));
  const box = cards.slice(1).reduce((all, c) => {
    const both = { left: Math.min(all.left, c.left), top: Math.min(all.top, c.top), right: Math.max(all.right, c.right), bottom: Math.max(all.bottom, c.bottom) };
    return both.right - both.left <= width - 2 * MARGIN && both.bottom - both.top <= height - 2 * MARGIN ? both : all;
  }, cards[0]);
  const along = (from: number, to: number, room: number, size: number) =>
    size <= room - 2 * MARGIN ? (room - size) / 2 : Math.min(MARGIN, Math.max(room - MARGIN - size, (room - from - to) / 2));
  const x = along(box.left, box.right, width, lay.width * zoom);
  const y = along(box.top, box.bottom, height, lay.height * zoom);
  const under = x + box.left < corner.w && y + box.bottom > height - corner.h;
  return { zoom, x: under ? corner.w - box.left : x, y };
}

/** How far right the graph must move, opening at `at` in a frame `height` tall, for no card to
 *  be under the frame's bottom-left `corner`: 0 when none is. The room around what a block holds
 *  may go under. */
function cornerShift(lay: Plan, at: { x: number; y: number; zoom: number }, height: number, corner: { w: number; h: number }): number {
  let shift = 0;
  for (const id of lay.graph) {
    const { left, top, bottom } = cardIn(lay, id, at);
    if (left < corner.w && top < height && bottom > height - corner.h) shift = Math.max(shift, corner.w - left);
  }
  return shift;
}

/** The fit button's padding, in a frame `width` by `height`: MARGIN around the whole graph, as
 *  React Flow centres it. Only when a card would then be under the corner's buttons is their room
 *  kept: their side or their top, whichever leaves the graph the larger. Their top across the
 *  whole frame left an empty band under a graph that never reached them. */
function fitPadding(lay: Plan, width: number, height: number, corner: { w: number; h: number }) {
  const zoomFor = (left: number, bottom: number) =>
    Math.min(ZOOM.max, Math.max(ZOOM.min, Math.min((width - left - MARGIN) / lay.width, (height - MARGIN - bottom) / lay.height)));
  const px = (n: number): `${number}px` => `${n}px`;
  const padding = (left: number, bottom: number) => ({ top: px(MARGIN), right: px(MARGIN), bottom: px(bottom), left: px(left) });
  const zoom = zoomFor(MARGIN, MARGIN);
  const centred = { zoom, x: (width - lay.width * zoom) / 2, y: (height - lay.height * zoom) / 2 };
  if (!cornerShift(lay, centred, height, corner)) return padding(MARGIN, MARGIN);
  return zoomFor(corner.w, MARGIN) >= zoomFor(MARGIN, corner.h) ? padding(corner.w, MARGIN) : padding(MARGIN, corner.h);
}

/** Where a block of the graph goes, inside the block holding it if any (`inside`), and its size. */
type Placed = { x: number; y: number; w: number; h: number; inside?: string };

type Plan = {
  /** What the blocks and their links are, for the canvas to open again on a new one. */
  id: string;
  /** The links, and each block's parent holding it (`part`): for the details and what is near. */
  edges: Edge[];
  /** What the canvas draws as lines: the links, and the `part`s of the whole repository (a block
   *  drawn inside the one holding it needs no line). */
  drawn: Edge[];
  /** The blocks of the graph, each after the one holding it; `order`: column by column, top to
   *  bottom (a list's); `loose`: those linked to none. */
  graph: string[];
  order: string[];
  loose: string[];
  /** The blocks holding others, drawn as frames around them. */
  holders: Set<string>;
  at: Map<string, Placed>;
  width: number;
  height: number;
};

const elk = new ELK();
/** The last graph laid out: a map read again has it most of the time, and a large one takes seconds,
 *  the page frozen. */
let lastPlan: Plan | undefined;

/** In layers from left to right, what needs the rest first; a block holding others laid out with
 *  what it holds, its card on top. */
const LAYOUT = {
  "elk.algorithm": "layered",
  "elk.direction": "RIGHT",
  "elk.hierarchyHandling": "INCLUDE_CHILDREN",
  "elk.layered.spacing.nodeNodeBetweenLayers": "56",
  "elk.spacing.nodeNode": "16",
  "elk.layered.nodePlacement.strategy": "NETWORK_SIMPLEX",
  "elk.layered.considerModelOrder.strategy": "NODES_AND_EDGES",
  "elk.padding": "[top=0,left=0,bottom=0,right=0]",
};

/** Past this many lines, a less even layout: the one above takes seconds over two hundred, and
 *  minutes over a thousand (n8n's), the page frozen; this one four at most. */
const MANY_LINES = 120;
const FASTER = {
  "elk.layered.nodePlacement.strategy": "BRANDES_KOEPF",
  "elk.layered.considerModelOrder.strategy": "NONE",
};

/** The graph's top in ELK's tree: no block's id (theirs are letters, digits and dashes). */
const ROOT = "#root";

/** Where the blocks go. A block sits inside its parent (a crate's schema, an app's tool), unless
 *  a link joins them already (an image built from the crate it lies in), or the parent is the
 *  whole repository: then a dotted line says it. */
async function plan(map: S["RepoMap"]): Promise<Plan> {
  const byId = new Map(map.blocks.map((b) => [b.id, b]));
  const links: Edge[] = map.links.filter((l) => byId.has(l.from) && byId.has(l.to)).map((l) => ({ from: l.from, to: l.to, kind: l.kind, inferred: l.inferred, via: l.via }));
  const linked = (a: string, b: string) => links.some((e) => (e.from === a && e.to === b) || (e.from === b && e.to === a));
  const inside = new Map<string, string>();
  const lines: Edge[] = [];
  for (const b of map.blocks) {
    if (!b.parent || !byId.has(b.parent) || linked(b.parent, b.id)) continue;
    const part: Edge = { from: b.parent, to: b.id, kind: "part", inferred: false, via: "" };
    // never inside a block that is inside it (a map made before assay refused such loops)
    let loops = false;
    for (let p: string | undefined = b.parent, n = 0; p && !loops && n <= map.blocks.length; p = inside.get(p), n++) loops = p === b.id;
    if (loops) continue;
    if (byId.get(b.parent)!.roots.some((r) => r.path === ".")) lines.push(part);
    else inside.set(b.id, b.parent);
  }
  const edges = [...links, ...lines, ...[...inside].map(([child, parent]): Edge => ({ from: parent, to: child, kind: "part", inferred: false, via: "" }))];
  const drawn = [...links, ...lines];
  const inGraph = new Set(edges.flatMap((e) => [e.from, e.to]));
  const loose = map.blocks.filter((b) => !inGraph.has(b.id)).map((b) => b.id);
  const holders = new Set(inside.values());
  const id = JSON.stringify([[...inGraph].sort(), drawn.map((e) => [e.from, e.to, e.kind]), [...inside]]);
  const empty: Plan = { id, edges, drawn, graph: [], order: [], loose, holders, at: new Map(), width: 0, height: 0 };
  if (!inGraph.size) return empty;
  if (lastPlan?.id === id) return { ...lastPlan, edges, drawn, loose };

  // the blocks in ELK's tree: each inside the one holding it
  const held = new Map<string, string[]>();
  const top: string[] = [];
  for (const b of map.blocks) {
    if (!inGraph.has(b.id)) continue;
    const p = inside.get(b.id);
    if (p) held.set(p, [...(held.get(p) ?? []), b.id]);
    else top.push(b.id);
  }
  const node = (id: string): ElkNode => {
    const kids = held.get(id);
    if (!kids) return { id, width: W, height: H };
    return {
      id,
      children: kids.map(node),
      layoutOptions: {
        "elk.padding": `[top=${H + 2 * INSET},left=${INSET},bottom=${INSET},right=${INSET}]`,
        "elk.nodeSize.constraints": "MINIMUM_SIZE",
        "elk.nodeSize.minimum": `(${W + 2 * INSET},${H + 2 * INSET})`,
      },
    };
  };
  const root: ElkNode = { id: ROOT, layoutOptions: drawn.length > MANY_LINES ? { ...LAYOUT, ...FASTER } : LAYOUT, children: top.map(node), edges: [] };
  // a line goes in the deepest block holding both of its ends (else the root), as ELK wants it
  const nodes = new Map<string, ElkNode>();
  const index = (n: ElkNode) => {
    nodes.set(n.id, n);
    n.children?.forEach(index);
  };
  index(root);
  const holding = (id: string) => {
    const out: string[] = [];
    for (let p = inside.get(id); p; p = inside.get(p)) out.push(p);
    return out;
  };
  drawn.forEach((e, i) => {
    const around = new Set(holding(e.from));
    const home = holding(e.to).find((p) => around.has(p)) ?? ROOT;
    const line: ElkExtendedEdge = { id: `e${i}`, sources: [e.from], targets: [e.to] };
    const n = nodes.get(home)!;
    n.edges = [...(n.edges ?? []), line];
  });
  const done = await elk.layout(root);

  const at = new Map<string, Placed>();
  const graph: string[] = [];
  const walk = (n: ElkNode, holder?: string) => {
    for (const c of n.children ?? []) {
      at.set(c.id, { x: c.x ?? 0, y: c.y ?? 0, w: c.width ?? W, h: c.height ?? H, inside: holder });
      graph.push(c.id);
      walk(c, c.id);
    }
  };
  walk(done);
  const abs = (id: string): { x: number; y: number } => {
    const p = at.get(id)!;
    if (!p.inside) return { x: p.x, y: p.y };
    const o = abs(p.inside);
    return { x: o.x + p.x, y: o.y + p.y };
  };
  const order = [...graph].sort((a, b) => abs(a).x - abs(b).x || abs(a).y - abs(b).y);
  return (lastPlan = { ...empty, graph, order, at, width: done.width ?? 0, height: done.height ?? 0 });
}
