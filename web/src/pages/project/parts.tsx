import { useEffect, useLayoutEffect, useMemo, useState, type FocusEvent, type ReactNode } from "react";
import { queryOptions, useQuery } from "../../api/query";
import { Link } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { AlertTriangle, ArrowRight, CircleX, GitPullRequest, UserRound } from "lucide-react";
import { api, filesLink, type S } from "../../api/client";
import { Avatar, UserLink, authorOf, useWaiting } from "../../components/ui";
import { BlockFaces, BlockMark, BlockName, BlockTile, withLogos } from "./blockMark";
import { blockTitle, blockTo, experts, firstName, isWhole } from "./blocks";
import { Ask, BrokenBand, brokenNow, whatFails, type Broken } from "./broken";
import { useMrLines } from "./mrQueries";
import { useOpenMrs } from "./MrStack";
import type { Ctx } from "./Project";

// The main parts of a project: what its Smart View and its Overview show first, a handful of parts
// in place of every block. Which they are, what each needs and what the code runs with is the
// server's to say (`MapParts`, by assay's rules, measured); this draws it and says what is going on
// with each part now. Kept apart from SmartView.tsx, which brings the graph's libraries with it.

// read as it is said, in the language chosen then: what shows it calls `useTranslation`
const say = i18next.getFixedT(null, "smartView");

type Block = S["MapBlock"];
type Mr = S["MrListItem"];

/** What is going on with the default branch's blocks now: broken, by their id (the last to break
 *  first), what the open merge requests may break, and what else they change. */
export type BlocksNow = { broken: Map<string, Broken>; risks: Map<string, Mr[]>; changing: Map<string, Mr[]>; open: Mr[] };

/** What is going on with the blocks now, asked for while `enabled`: what is broken, and the open
 *  merge requests with what each changes and may break (until somebody who knows the block
 *  approves). The queries are the map's own: a page waits for them as it waits for the rest. */
export function useBlocksNow(ctx: Ctx, enabled: boolean) {
  const broken = useQuery({ ...brokenNow(ctx.p.id), enabled });
  const open = useOpenMrs(ctx, enabled);
  const lines = useMrLines(ctx, enabled ? open.data : undefined);
  const now = useMemo<BlocksNow>(() => {
    const risks = new Map<string, Mr[]>();
    const changing = new Map<string, Mr[]>();
    const add = (to: Map<string, Mr[]>, id: string, m: Mr) => {
      const had = to.get(id) ?? [];
      if (!had.includes(m)) to.set(id, [...had, m]);
    };
    for (const m of open.data ?? []) {
      const s = lines.lines.get(m.iid);
      if (!s) continue;
      for (const b of s.alerts.flatMap((a) => (a.kind === "break" ? a.blocks : []))) add(risks, b.id, m);
      // the whole repository's block: every one of them changes it
      for (const x of s.changed) if (!isWhole(x.block)) add(changing, x.block.id, m);
    }
    return { broken: new Map((broken.data?.blocks ?? []).map((x) => [x.block.id, x])), risks, changing, open: open.data ?? [] };
  }, [broken.data, open.data, lines.lines]);
  return { now, broken, open, lines, waiting: [useWaiting(broken), useWaiting(open), lines.waiting].some(Boolean) };
}

/** A main part as it is shown: the block that names it, what it is called, the blocks it stands for,
 *  and what is going on with them. */
export type ShownPart = {
  id: string;
  b: Block;
  /** Its name, the same as everywhere else (an npm package's with its scope). */
  name: string;
  blocks: string[];
  language?: string | null;
  broken?: Broken;
  /** The open merge requests that may break it. */
  risk: Mr[];
  /** Those that change it, and may break nothing of it. */
  changing: Mr[];
};

/** The main parts, in the server's order (the biggest first), with what goes on now. `blocks`: the
 *  map's, or those the parts name. */
export function shownParts(told: S["MapParts"], blocks: Block[], now?: BlocksNow): ShownPart[] {
  const byId = new Map(blocks.map((b) => [b.id, b]));
  const listed = told.parts.flatMap((p) => {
    const b = byId.get(p.id);
    return b ? [{ p, b }] : [];
  });
  const mrsOf = (p: S["MainPart"], of?: Map<string, Mr[]>) => {
    const out: Mr[] = [];
    for (const id of p.blocks) for (const m of of?.get(id) ?? []) if (!out.some((x) => x.iid === m.iid)) out.push(m);
    return out;
  };
  return listed.map(({ p, b }) => {
    const risk = mrsOf(p, now?.risks);
    return {
      id: p.id,
      b,
      name: blockTitle(b),
      blocks: p.blocks,
      language: p.language,
      broken: [...(now?.broken.values() ?? [])].find((x) => p.blocks.includes(x.block.id)),
      risk,
      changing: mrsOf(p, now?.changing).filter((m) => !risk.some((r) => r.iid === m.iid)),
    };
  });
}

/** Who wrote a merge request, as a sentence names them; none for who is looking ("you"). */
export type Who = (m: Mr) => string | null;

/** None for `me`, the author's first name when the map knows them (who knows a block of `blocks`), else
 *  their username. */
export function namer(blocks: Block[], me?: string): Who {
  const names = new Map(blocks.flatMap((b) => b.people.flatMap((x) => (x.username ? [[x.username, x.name] as const] : []))));
  return (m) => {
    const name = m.author_username ? names.get(m.author_username) : undefined;
    return m.author_username && m.author_username === me ? null : name ? firstName(name) : `@${authorOf(m)}`;
  };
}

/** What open merge requests may do to a part, in the same words wherever it is told. */
export function mayBreak(risk: Mr[], who: Who) {
  if (risk.length > 1) return say("now.many_break", { count: risk.length });
  const name = who(risk[0]);
  return name === null ? say("now.yours_breaks") : say("now.breaks", { name });
}

/** Who is changing a part: the authors of the merge requests. */
export function changingIt(mrs: Mr[], who: Who) {
  const by = [...new Set(mrs.map(who))];
  const [a, b] = by.map((name) => name ?? say("now.you"));
  if (by.length > 2) return say("now.more_change", { names: `${a}, ${b}`, count: by.length - 2 });
  if (by.length > 1) return say("now.both_change", { a, b });
  return by[0] === null ? say("now.you_change") : say("now.changes", { name: a });
}

/** Broken first, then what a change may break, then the others: where the parts are a list. */
const rank = (p: ShownPart) => (p.broken ? 0 : p.risk.length ? 1 : 2);

/** What a part's card says of it under its name: what it is for, else what it is written in. */
const about = (p: ShownPart) => p.b.description || p.language || undefined;

/** The columns of the picture: a part stands left of what it needs, those nothing shown needs in the
 *  first; then as far right as what needs them sends them (a loop's last line counts for none);
 *  at most `per` a column. Each column ordered by where its neighbours stand, for fewer crossings. */
export function columns(ids: string[], needs: { from: string; to: string }[], per = 5): string[][] {
  const out = new Map(ids.map((i) => [i, needs.filter((l) => l.from === i && ids.includes(l.to)).map((l) => l.to)]));
  const back = new Set<string>();
  const seen = new Map<string, number>();
  const go = (x: string) => {
    seen.set(x, 1);
    for (const y of out.get(x)!) {
      if (seen.get(y) === 1) back.add(`${x}>${y}`);
      else if (!seen.has(y)) go(y);
    }
    seen.set(x, 2);
  };
  for (const i of ids) if (!seen.has(i)) go(i);
  const needed = new Set(needs.filter((l) => ids.includes(l.from) && ids.includes(l.to) && !back.has(`${l.from}>${l.to}`)).map((l) => l.to));
  const level = new Map<string, number>();
  const lv = (x: string): number => {
    const known = level.get(x);
    if (known !== undefined) return known;
    const ups = ids.filter((i) => out.get(i)!.includes(x) && !back.has(`${i}>${x}`));
    const v = ups.length ? Math.max(...ups.map(lv)) + 1 : 0;
    level.set(x, v);
    return v;
  };
  const cols: string[][] = [];
  for (const i of ids) (cols[needed.has(i) ? lv(i) : 0] ??= []).push(i);
  const R = cols.filter(Boolean).flatMap((c) => Array.from({ length: Math.ceil(c.length / per) }, (_, k) => c.slice(k * per, k * per + per)));
  // fewer crossings: each column by where its neighbours are, six times over, both ways
  const pos = new Map<string, number>();
  const place = () => R.forEach((c) => c.forEach((x, i) => pos.set(x, (i + 0.5) / c.length)));
  place();
  for (let s = 0; s < 6; s++) {
    for (const c of s % 2 ? [...R].reverse() : R) {
      const weight = new Map(
        c.map((x) => {
          const near = needs.flatMap((l) => (l.from === x ? [l.to] : l.to === x ? [l.from] : [])).filter((y) => pos.has(y) && !c.includes(y));
          return [x, near.length ? near.reduce((a, y) => a + pos.get(y)!, 0) / near.length : pos.get(x)!];
        }),
      );
      c.sort((a, b) => weight.get(a)! - weight.get(b)!);
      place();
    }
  }
  return R;
}

/** Whether the columns of the picture have room in `width` pixels: a card needs 190 at least, the
 *  arrows between two columns 52, the frame 52; else, and always on a phone, the cards go one
 *  under the other, the broken first. */
export function fits(told: S["MapParts"], width: number) {
  const n = columns(
    told.parts.map((p) => p.id),
    told.needs,
  ).length;
  return width >= 600 && width >= n * 190 + (n - 1) * 52 + 52;
}

type Line = { key: string; d: string; head: string; from: string; to: string };

/** The arrows of the picture, from each part's right side to what it needs: those a longer way
 *  already says are left out, and so is one that would go back to the left. Measured on the page,
 *  again when anything moves. Those of the part chosen are lit; those between parts stepped back
 *  step back too. */
function Lines({ stage: el, needs, lit, bright }: { stage: HTMLDivElement | null; needs: { from: string; to: string }[]; lit?: string; bright: Set<string> | null }) {
  const [lines, setLines] = useState<Line[]>([]);
  useLayoutEffect(() => {
    if (!el) return;
    // another way from `a` to `b` than the line between them
    const reach = (a: string, b: string, skip: boolean, seen = new Set<string>()): boolean =>
      needs.some((l) => l.from === a && !(skip && l.to === b) && !seen.has(l.to) && (l.to === b || (seen.add(l.to), reach(l.to, b, false, seen))));
    const draw = () => {
      const box = el.getBoundingClientRect();
      const at = (id: string) => el.querySelector(`[data-part="${CSS.escape(id)}"]`)?.getBoundingClientRect();
      const ls = needs
        .map((l) => ({ ...l, a: at(l.from), b: at(l.to) }))
        .filter((l): l is typeof l & { a: DOMRect; b: DOMRect } => !!l.a && !!l.b && l.b.left > l.a.right - 4 && !reach(l.from, l.to, true));
      const outs = new Map<string, typeof ls>();
      const ins = new Map<string, typeof ls>();
      for (const l of ls) {
        outs.set(l.from, [...(outs.get(l.from) ?? []), l]);
        ins.set(l.to, [...(ins.get(l.to) ?? []), l]);
      }
      // several lines at a side: spread over its height
      const spread = (n: number, k: number, h: number) => (n === 1 ? 0 : (k - (n - 1) / 2) * Math.min(16, (h - 24) / n));
      setLines(
        ls.map((l) => {
          const o = outs.get(l.from)!.sort((x, y) => x.b.top - y.b.top);
          const n = ins.get(l.to)!.sort((x, y) => x.a.top - y.a.top);
          const x1 = l.a.right - box.left;
          const y1 = l.a.top + l.a.height / 2 - box.top + spread(o.length, o.indexOf(l), l.a.height);
          const x2 = l.b.left - box.left - 7;
          const y2 = l.b.top + l.b.height / 2 - box.top + spread(n.length, n.indexOf(l), l.b.height);
          const d = Math.max(26, (x2 - x1) * 0.5);
          return {
            key: `${l.from}>${l.to}`,
            d: `M${x1},${y1} C${x1 + d},${y1} ${x2 - d},${y2} ${x2},${y2}`,
            head: `M${x2 - 1},${y2 - 5} L${x2 + 7},${y2} L${x2 - 1},${y2 + 5} z`,
            from: l.from,
            to: l.to,
          };
        }),
      );
    };
    draw();
    const watch = new ResizeObserver(draw);
    watch.observe(el);
    for (const card of el.querySelectorAll("[data-part]")) watch.observe(card);
    return () => watch.disconnect();
  }, [el, needs]);
  return (
    <svg className="parts-lines" aria-hidden="true">
      {lines.map((l) => (
        <g key={l.key} className={lit && (l.from === lit || l.to === lit) ? "lit" : bright && !(bright.has(l.from) && bright.has(l.to)) ? "dim" : undefined}>
          <path d={l.d} />
          <path className="head" d={l.head} />
        </g>
      ))}
    </svg>
  );
}

/** Kept between a card and the details beside it. */
const MARGIN = 20;

/** How far left the picture stands: the details, over its right side, never hide the part chosen. It
 *  moves no further than that takes, with those its arrows lead to when they have room too, not at
 *  all when they show already, and goes back once the details close. A card the Tab key reaches out
 *  of sight comes back the same way. `near`: the part chosen and those next to it. */
function useClear(stage: HTMLDivElement | null, chosen: string | undefined, near: Set<string> | null) {
  const [by, setBy] = useState(0);
  // a page that opens on a part opens there: the picture glides from then on
  const [glides, setGlides] = useState(false);
  useEffect(() => setGlides(true), []);
  // where the cards stand on the picture, wherever that is, and how much of it the details leave
  const measure = () => {
    const frame = stage?.parentElement;
    const panel = frame?.querySelector(":scope > .smart-panel");
    // under the picture on a small screen, or none: nothing to clear
    if (!stage || !frame || !panel || getComputedStyle(panel).position !== "absolute") return null;
    const from = stage.getBoundingClientRect().left;
    return {
      free: panel.getBoundingClientRect().left - frame.getBoundingClientRect().left - MARGIN,
      at: (card: Element | null) => {
        const r = card?.getBoundingClientRect();
        return r ? [{ left: r.left - from, right: r.right - from }] : [];
      },
    };
  };
  const key = near ? [...near].join(" ") : "";
  useLayoutEffect(() => {
    if (!stage) return;
    const place = () => {
      const m = measure();
      const card = (id: string) => m?.at(stage.querySelector(`[data-part="${CSS.escape(id)}"]`)) ?? [];
      const [mine] = chosen ? card(chosen) : [];
      if (!m || !mine) return setBy(0);
      const all = [...(near ?? [])].flatMap(card);
      setBy((now) => {
        const shows = (c: { left: number; right: number }) => c.left >= now && c.right - now <= m.free;
        if (all.every(shows)) return now;
        const whole = Math.max(...all.map((c) => c.right)) - m.free;
        if (whole <= Math.min(...all.map((c) => c.left)) - MARGIN) return Math.max(0, whole);
        return shows(mine) ? now : Math.max(0, mine.right - m.free);
      });
    };
    place();
    const watch = new ResizeObserver(place);
    watch.observe(stage);
    return () => watch.disconnect();
  }, [stage, chosen, key]);
  const onFocus = (e: FocusEvent) => {
    const m = e.target.matches(":focus-visible") ? measure() : null;
    const [c] = m?.at(e.target.closest("[data-part]")) ?? [];
    if (m && c) setBy((now) => (c.left < now ? Math.max(0, c.left - MARGIN) : Math.max(now, c.right - m.free)));
  };
  return { style: { transform: by ? `translateX(${-by}px)` : undefined, transition: glides ? undefined : "none" }, onFocus };
}

/** What is going on with a part now, the loudest first: broken, then what may break it, then who
 *  is changing it. A band across the bottom of its card. */
function Now({ p, who }: { p: ShownPart; who: Who }) {
  const { t } = useTranslation("smartView");
  if (p.broken) {
    const who = p.broken.ask;
    return (
      <span className="part-now bad">
        <CircleX size={16} aria-hidden />
        <span className="ellipsis">{whatFails(p.broken)}</span>
        {who && <span className="part-who">{t("parts.ask", { name: firstName(who.name || who.username) })}</span>}
      </span>
    );
  }
  if (p.risk.length)
    return (
      <span className="part-now care" title={p.risk.map((m) => `!${m.iid} ${m.title}`).join("\n")}>
        <AlertTriangle size={15} aria-hidden />
        <span className="ellipsis">{mayBreak(p.risk, who)}</span>
      </span>
    );
  if (p.changing.length)
    return (
      <span className="part-now" title={p.changing.map((m) => `!${m.iid} ${m.title}`).join("\n")}>
        <GitPullRequest size={15} className="part-open" aria-hidden />
        <span className="ellipsis">{changingIt(p.changing, who)}</span>
      </span>
    );
  return null;
}

/** A part on the picture: its logo, its name, what it is for, who knows it, and what goes on with it.
 *  Choosing it opens its details. */
export function PartCard({ p, on, dim, who, onSelect }: { p: ShownPart; on: boolean; dim: boolean; who: Who; onSelect: () => void }) {
  const tone = p.broken ? " bad" : p.risk.length ? " care" : "";
  const words = about(p);
  return (
    <button
      type="button"
      className={`part-card${tone}${on ? " on" : ""}${dim ? " dim" : ""}`}
      data-part={p.id}
      aria-pressed={on}
      onClick={(e) => {
        e.stopPropagation();
        onSelect();
      }}
    >
      <span className="part-top">
        <BlockTile b={p.b} />
        <span className="part-words">
          <span className="part-name" title={p.name}>
            {p.name}
          </span>
          {words && (
            <span className="part-about" title={words}>
              {words}
            </span>
          )}
        </span>
      </span>
      {experts(p.b, 1).length > 0 && (
        <span className="part-faces">
          <BlockFaces b={p.b} max={3} links={false} />
        </span>
      )}
      <Now p={p} who={who} />
    </button>
  );
}

/** What the server says a product is (`Database`), in the language chosen. */
const whatWord = (what: string) => say(`what.${what.toLowerCase() as "database"}`, { defaultValue: what });

/** What the code runs with, by product: a database, a cache, a queue, a search, a store of files, a
 *  mail catcher. */
function RunsWith({ runs, byId, className }: { runs: S["RunsWith"][]; byId: Map<string, Block>; className: string }) {
  const { t } = useTranslation("smartView");
  return (
    <div className={className}>
      <span className="parts-with">{t("parts.runs_with")}</span>
      {runs.map((r) => {
        const b = byId.get(r.id);
        return (
          <span className="parts-store" key={r.id}>
            {b && <BlockTile b={b} />}
            <span>
              <b>{r.name}</b>
              {r.what && r.what !== r.name && <small>{whatWord(r.what)}</small>}
            </span>
          </span>
        );
      })}
    </div>
  );
}

/** The kinds of deployment files, each with its logo. */
function DeployedWith({ map }: { map: S["RepoMap"] }) {
  const { t } = useTranslation("smartView");
  const kinds = map.parts?.deployed_with ?? [];
  if (!kinds.length) return null;
  return (
    <p className="parts-deploy">
      <span className="parts-with">{t("parts.deployed_with")}</span>
      {kinds.map((k) => {
        const b = map.blocks.find((x) => x.kind === k.toLowerCase());
        return (
          <span key={k}>
            {b && <BlockMark b={b} />}
            {k}
          </span>
        );
      })}
    </p>
  );
}

/** The blocks broken now, or that a change may break, that no part shown stands for: told on
 *  arrival all the same, each leading to it among all the blocks. */
function Elsewhere({ web, map, parts, now }: { web: string; map: S["RepoMap"]; parts: ShownPart[]; now: BlocksNow }) {
  const { t } = useTranslation("smartView");
  const byId = new Map(map.blocks.map((b) => [b.id, b]));
  const outside = (ids: Iterable<string>) => [...ids].filter((id) => byId.has(id) && !parts.some((p) => p.blocks.includes(id)));
  const broken = outside(now.broken.keys());
  const risky = outside(now.risks.keys()).filter((id) => !now.broken.has(id));
  const names = (ids: string[]) =>
    ids.map((id, i) => (
      <span key={id}>
        {i > 0 && ", "}
        <BlockName b={byId.get(id)!} to={blockTo(web, id)} />
      </span>
    ));
  return (
    <>
      {broken.length > 0 && (
        <p className="parts-elsewhere danger-text" role="status">
          <CircleX size={15} aria-hidden />
          <span>
            <Trans t={t} i18nKey="parts.also_broken" components={{ blocks: <>{names(broken)}</> }} />
          </span>
        </p>
      )}
      {risky.length > 0 && (
        <p className="parts-elsewhere warn-text" role="status">
          <AlertTriangle size={15} aria-hidden />
          <span>
            <Trans t={t} i18nKey="parts.also_risky" components={{ blocks: <>{names(risky)}</> }} />
          </span>
        </p>
      )}
    </>
  );
}

/** The key of the picture: what an arrow says, what the faces are. */
export function PartsKey({ arrows, faces }: { arrows: boolean; faces: boolean }) {
  const { t } = useTranslation("smartView");
  if (!arrows && !faces) return null;
  return (
    <span className="parts-key">
      {arrows && (
        <span className="parts-key-arrow">
          <i />
          {t("parts.key_needs")}
          <svg width="26" height="10" viewBox="0 0 26 10" aria-hidden="true">
            <path d="M0 5 H19" stroke="currentColor" strokeWidth="1.6" fill="none" />
            <path d="M18 0.5 L26 5 L18 9.5 z" fill="currentColor" />
          </svg>
          <i />
        </span>
      )}
      {faces && (
        <span>
          <span className="parts-key-face">
            <UserRound size={12} aria-hidden />
          </span>
          {t("parts.key_ask")}
        </span>
      )}
    </span>
  );
}

type PartsViewProps = {
  /** The project's address. */
  web: string;
  map: S["RepoMap"];
  now: BlocksNow;
  /** The block chosen: the part that stands for it is lit, the others step back. */
  chosen: string | null;
  select: (id: string) => void;
  /** The chosen block's details, over the picture. */
  panel: ReactNode;
  /** The blocks the words of the search find: the parts that stand for them stay bright. */
  found: string[] | null;
  /** To all the blocks. */
  toAll: () => void;
  /** The columns have no room (`fits`): the cards one under the other, the broken first. */
  listed: boolean;
  me?: string;
};

/** The main parts, the Smart View's first tab: the biggest parts as cards, an arrow to what each
 *  needs, then what the code runs with and is deployed with, and what the list leaves out. A
 *  project of a single part is that part; one with no code says so. */
export function PartsView({ web, map, now, chosen, select, panel, found, toAll, listed, me }: PartsViewProps) {
  const { t } = useTranslation("smartView");
  const told = map.parts!;
  const parts = useMemo(() => shownParts(told, map.blocks, now), [told, map.blocks, now]);
  const byId = useMemo(() => new Map(map.blocks.map((b) => [b.id, b])), [map]);
  const cols = useMemo(() => columns(parts.map((p) => p.id), told.needs), [parts, told.needs]);
  // the frame the arrows are drawn in: a state, its arrows measured once it is on the page (a ref
  // is set after the effects of what it holds)
  const [stage, setStage] = useState<HTMLDivElement | null>(null);
  const mine = chosen ? parts.find((p) => p.blocks.includes(chosen)) : undefined;
  // what stays bright: the part chosen and those next to it; else those the words find
  const bright = mine
    ? new Set([mine.id, ...told.needs.flatMap((l) => (l.from === mine.id ? [l.to] : l.to === mine.id ? [l.from] : []))])
    : found
      ? new Set(parts.filter((p) => p.blocks.some((id) => found.includes(id))).map((p) => p.id))
      : null;
  const clear = useClear(stage, mine?.id, mine ? bright : null);
  const who = useMemo(() => namer(map.blocks, me), [map.blocks, me]);
  const card = (p: ShownPart) => <PartCard key={p.id} p={p} on={mine?.id === p.id} dim={!!bright && !bright.has(p.id)} who={who} onSelect={() => select(p.id)} />;
  const elsewhere = <Elsewhere web={web} map={map} parts={parts} now={now} />;
  if (told.says === "nothing")
    return (
      <>
        {elsewhere}
        <p className="parts-say">{t("parts.nothing")}</p>
      </>
    );
  if (told.says === "single") return <SinglePart web={web} map={map} p={parts[0]} now={now} elsewhere={elsewhere} />;
  return (
    <>
      {elsewhere}
      {told.says === "tools" && <p className="parts-say">{t("parts.tools")}</p>}
      <div className={`smart-frame parts-frame${listed ? " listed" : ""}`}>
        <div className="parts-stage" ref={setStage} {...clear}>
          {listed ? (
            <div className="parts-list">
              {[...parts].sort((a, b) => rank(a) - rank(b)).map(card)}
            </div>
          ) : (
            <>
              <Lines stage={stage} needs={told.needs} lit={mine?.id} bright={bright} />
              <div className="parts-cols">
                {cols.map((c) => (
                  <div className="parts-col" key={c.join(" ")}>
                    {c.map((id) => card(parts.find((x) => x.id === id)!))}
                  </div>
                ))}
              </div>
            </>
          )}
          {told.runs_with.length > 0 && <RunsWith runs={told.runs_with} byId={byId} className="parts-runs" />}
        </div>
        {panel}
      </div>
      {(told.smaller > 0 || told.not_counted) && (
        <p className="parts-more">
          {told.smaller > 0 && (
            <>
              <Trans t={t} i18nKey="parts.smaller" count={told.smaller} components={{ a: <button type="button" className="link-btn" onClick={toAll} /> }} />{" "}
            </>
          )}
          {told.not_counted && <span className="muted">{t("parts.not_counted")}</span>}
        </p>
      )}
      <DeployedWith map={map} />
    </>
  );
}

/** A project that is a single part: that part, large, with who to ask and what is under way. */
function SinglePart({ web, map, p, now, elsewhere }: { web: string; map: S["RepoMap"]; p: ShownPart; now: BlocksNow; elsewhere: ReactNode }) {
  const { t } = useTranslation("smartView");
  const byId = new Map(map.blocks.map((b) => [b.id, b]));
  const who = experts(p.b, 3);
  // the whole project: every merge request is under way in it
  const mrs = isWhole(p.b) ? now.open : [...p.risk, ...p.changing];
  const SHOWN = 3;
  return (
    <>
      {elsewhere}
      <p className="parts-say">{t("parts.single")}</p>
      <section className="card part-one" aria-label={p.name}>
        <div className="part-one-head">
          <BlockTile b={p.b} />
          <div>
            <h2>
              {p.name}
            </h2>
            {about(p) && <p>{about(p)}</p>}
          </div>
        </div>
        {p.broken && <BrokenBand web={web} b={p.broken} />}
        {(who.length > 0 || mrs.length > 0) && (
          <dl className="part-facts">
            {who.length > 0 && (
              <>
                <dt>{t("ask")}</dt>
                <dd>
                  {who.map((x) => (
                    <span key={x.username ?? x.name}>
                      <Avatar name={x.name} username={x.username} />
                      {x.username ? (
                        <UserLink username={x.username} className="part-link">
                          <b>{x.name}</b>
                        </UserLink>
                      ) : (
                        <b>{x.name}</b>
                      )}
                    </span>
                  ))}
                </dd>
              </>
            )}
            {mrs.length > 0 && (
              <>
                <dt>{t("parts.under_way")}</dt>
                <dd>
                  {mrs.slice(0, SHOWN).map((m) => (
                    <Link key={m.iid} className="part-link" to={`${web}/-/merge_requests/${m.iid}`}>
                      <GitPullRequest size={15} className="part-open" aria-hidden />
                      {m.title}
                      {p.risk.some((r) => r.iid === m.iid) && <span className="part-care">{t("parts.may_break")}</span>}
                    </Link>
                  ))}
                  {mrs.length > SHOWN && <span className="muted">{t("parts.more", { count: mrs.length - SHOWN })}</span>}
                </dd>
              </>
            )}
          </dl>
        )}
      </section>
      {(map.parts?.runs_with.length ?? 0) > 0 && <RunsWith runs={map.parts!.runs_with} byId={byId} className="parts-runs alone" />}
      <DeployedWith map={map} />
    </>
  );
}

/** A part as a row of the Overview's card: its logo, its name leading to it in the Smart View,
 *  what it is for or what goes on with it, and who knows it (who to ask, when it is broken). */
function PartRow({ web, p, who }: { web: string; p: ShownPart; who: Who }) {
  useTranslation(["smartView", "blocks"]); // mayBreak and whatFails, again as the language changes
  const tone = p.broken ? " bad" : p.risk.length ? " care" : "";
  const words = about(p);
  return (
    <div className={`part-row${tone}`}>
      <BlockTile b={p.b} />
      <div className="part-words">
        <Link className="part-name part-link" to={blockTo(web, p.id)}>
          {p.name}
        </Link>
        {p.broken ? (
          <span className="part-say">
            <CircleX size={15} aria-hidden />
            {whatFails(p.broken)}
          </span>
        ) : p.risk.length ? (
          <span className="part-say" title={p.risk.map((m) => `!${m.iid} ${m.title}`).join("\n")}>
            <AlertTriangle size={15} aria-hidden />
            {mayBreak(p.risk, who)}
          </span>
        ) : (
          words && (
            <span className="part-about" title={words}>
              {words}
            </span>
          )
        )}
      </div>
      {p.broken?.ask ? <Ask web={web} b={p.broken} who={p.broken.ask} /> : <BlockFaces b={p.b} max={3} />}
    </div>
  );
}

/** The main parts of the default branch, with the blocks they name: what the Overview asks for. */
export const mainParts = (pid: number) =>
  queryOptions({
    queryKey: ["map-parts", pid],
    queryFn: () => withLogos(api.get<S["MainParts"]>(`/projects/${pid}/repository/map/parts`), (x) => x.blocks.length),
    staleTime: 30_000,
  });

/** Whether the Overview's code card offers the main parts beside the root's files: two or more of
 *  the biggest. */
export const partsToShow = (told?: S["MapParts"] | null): told is S["MapParts"] => told?.says === "biggest" && told.parts.length >= 2;

/** The main parts in the Overview's code card: a row each, what is broken first (across), then
 *  what a change may break, then the others biggest first; under them what the code runs with,
 *  and Files. */
export function PartRows({ web, told, blocks, now, gitRef, me }: { web: string; told: S["MapParts"]; blocks: Block[]; now: BlocksNow; gitRef: string; me?: string }) {
  const { t } = useTranslation("smartView");
  const parts = useMemo(() => shownParts(told, blocks, now), [told, blocks, now]);
  const who = namer(blocks, me);
  const rows = [...parts].sort((a, b) => rank(a) - rank(b));
  const halves = rows.filter((p) => !p.broken).length;
  const byId = new Map(blocks.map((b) => [b.id, b]));
  const runs = told.runs_with;
  return (
    <>
      <div className="part-rows">
        {rows.map((p) => (
          <PartRow key={p.id} web={web} p={p} who={who} />
        ))}
        {/* two by two: the last one alone keeps its half */}
        {halves % 2 === 1 && <span className="part-filler" aria-hidden="true" />}
      </div>
      <div className="part-foot">
        {runs.map((r) => {
          const b = byId.get(r.id);
          return (
            <span key={r.id} title={r.what ? whatWord(r.what) : undefined}>
              {b && <BlockMark b={b} />}
              {r.name}
            </span>
          );
        })}
        <Link className="part-files" to={filesLink(web, gitRef)}>
          {t("parts.browse")} <ArrowRight size={13} aria-hidden />
        </Link>
      </div>
    </>
  );
}
