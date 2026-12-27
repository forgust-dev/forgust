/* The lines behind a branch's rows: one drawing, worked out from where the rows are on the page. The
 * branch goes down the left of the text; an open one leaves it below, comes up beside it, and its dashes
 * go to where it will get in. */
import { leaves, type Clash, type Health, type Lane, type Place, type Row, type RowOf } from "./rows";

/** Where the lines go: the branch at `x0`, what came beside it at `twig`, the open ones from `lane` on,
 *  `step` apart, the text at `text`; how far under its node a line turns, and how round. Then where a
 *  row's node is, from the row's top. */
export type Geometry = { small: boolean; x0: number; twig: number; lane: number; step: number; text: number; turn: number; round: number; node: number; at: Record<Row["kind"], number> };

/** As many open branches as are always given their room: fewer leave the text where it is. */
const LANES = 5;
/** More than this many get closer to one another, in the same room. */
const MOST = 8;

/** `lanes`: how many places the open ones take. */
export function geometryOf(tree: boolean, small: boolean, lanes: number): Geometry {
  if (small) {
    const at = { more: 14, next: 29, clash: 18, none: 29, now: tree ? 28 : 24, day: 0, seen: 19, live: 19, push: 21, came: 21, base: 24, split: 21, sub: 13 };
    const room = { small, turn: 20, round: 5, node: 4.5, at };
    return tree ? { ...room, x0: 20, twig: 28, lane: 35, step: 38 / (Math.max(lanes, LANES) - 1), text: 89 } : { ...room, x0: 18, twig: 27, lane: 0, step: 0, text: 46 };
  }
  const at = { more: 14, next: 33, clash: 14, none: 33, now: tree ? 29 : 26, day: 0, seen: 20, live: 20, push: 23, came: tree ? 23 : 21, base: 26, split: 21, sub: 14 };
  const room = { small, x0: 96, twig: 112, turn: 23, round: 9, node: 5, at };
  if (!tree) return { ...room, lane: 0, step: 0, text: 130 };
  const wide = Math.min(Math.max(lanes, LANES), MOST) - 1;
  return { ...room, lane: 128, step: (23 * wide) / Math.max(lanes - 1, wide), text: 148 + 23 * wide };
}

/** `node`: where it will get in, `end` where its row starts. */
export type LaneDrawn = { id: string; link: string; cut: string; dash: string; live: string; pour: string; node: string; end: string };

export type Drawn = {
  /** From now up, to what is coming. */
  soon: string;
  trunk: string;
  /** What production, or the last release, has already. */
  old: string;
  red: string;
  dots: string;
  was: string;
  sick: string;
  /** The commits whose pipeline runs. */
  turning: { x: number; y: number; r: number }[];
  twig: string;
  /** Of one that was squashed: what the branch does not have. */
  apart: string;
  buds: string;
  clash: string;
  lanes: LaneDrawn[];
};

const ring = (x: number, y: number, r: number) => `M${x - r},${y}a${r},${r} 0 1 0 ${2 * r},0a${r},${r} 0 1 0 ${-2 * r},0z`;
/** A dot that stands for several. */
const bean = (x: number, y: number, r: number, l: number) => `M${x - r},${y - l}a${r},${r} 0 0 1 ${2 * r},0v${2 * l}a${r},${r} 0 0 1 ${-2 * r},0z`;

/** Where an open branch goes down. */
export const laneAt = (place: Place | undefined, g: Geometry) => g.lane + (place?.at ?? 0) * g.step;

/** How far a face, or a release's tag, goes around the branch. */
const FACE = 14;

export type Placed = {
  rows: Row[];
  lanes: Lane[];
  places: ReadonlyMap<string, Place>;
  geometry: Geometry;
  health: Health;
  tree: boolean;
  whole: boolean;
  /** Some of its commits alone: a branch may have left from one that is not shown. */
  looked: boolean;
  /** Those another one does not have: none of them is told apart as released. */
  compared: boolean;
  /** Those going in now, by their lane. */
  pouring: ReadonlySet<string>;
  /** Where each row starts, by its key, and how tall they all are. */
  tops: ReadonlyMap<string, number>;
  height: number;
};

export function linesOf({ rows, lanes, places, geometry: g, health, tree, whole, looked, compared, pouring, tops, height }: Placed): Drawn {
  const { x0, round } = g;
  const y = (r: Row) => (tops.get(r.key) ?? 0) + g.at[r.kind];
  const of = <K extends Row["kind"]>(kind: K) => rows.filter((r): r is RowOf<K> => r.kind === kind);
  const came = of("came");
  const now = y(of("now")[0]);
  const drawn: Drawn = { soon: "", trunk: "", old: "", red: "", dots: "", was: "", sick: "", turning: [], twig: "", apart: "", buds: "", clash: "", lanes: [] };

  // ---- the branch
  // each commit there is a dot for, a row that stands for several having one of its own
  const dotted = rows.filter((r): r is RowOf<"came"> | RowOf<"sub"> => r.kind === "came" || (r.kind === "sub" && !r.beside));
  // its first commit is there: it starts from it, or from the one it is compared with; nothing is under
  // now: nor does it go there
  const last = rows.at(-1)!;
  const met = last.kind === "base" || last.kind === "split";
  const first = met ? last : whole && !looked ? dotted.at(-1) : undefined;
  const foot = first ? y(first) : last.kind === "now" ? now : height;
  const old = compared ? undefined : (of("live")[0] ?? came.find(isOld));
  const cut = !old ? foot : old.key === came[0]?.key ? now : y(old);
  if (tree) drawn.soon = `M${x0},${now}V42`;
  drawn.trunk = `M${x0},${now}V${cut}`;
  if (cut < foot) drawn.old = `M${x0},${cut}V${foot}`;
  if (last.kind === "split") drawn.was = ring(x0, foot, 4.5);
  dotted.forEach((r, i) => {
    const its = r.kind === "came" ? r.its.flatMap((l) => l.commits) : r.landed ? r.landed.commits : r.commit ? [r.commit] : [];
    const [top] = its;
    if (!top) return;
    const at = y(r);
    const sick = health.red.has(top.id);
    if (sick && !looked) drawn.red += `M${x0},${at}V${dotted[i - 1] ? y(dotted[i - 1]) : now}`;
    const faced = r.kind === "came" && hasFace(r, !tree && !g.small);
    const small = r.kind === "sub";
    if (its.some((c) => health.runs.has(c.id))) drawn.turning.push({ x: x0, y: at, r: faced ? FACE : small ? 3.5 : 4.5 });
    if (faced) return;
    const dot = small ? ring(x0, at, 3.5) : its.length > 1 ? bean(x0, at, 4.5, Math.min(9, 2 + its.length)) : ring(x0, at, 4.5);
    drawn[sick ? "sick" : at > cut ? "was" : "dots"] += dot;
  });
  // ---- beside it, what a merge brought, which leaves it and comes back; what was squashed never touches it
  for (const r of came) {
    const own = rows.filter((s): s is RowOf<"sub"> => s.kind === "sub" && s.of === r.key && !!s.beside);
    if (!own.length) continue;
    const side = g.twig - x0;
    const last = y(own[own.length - 1]);
    const end = last + 11;
    const q = Math.min(round, side / 2);
    if (own[0].squashed) drawn.apart += `M${g.twig},${y(own[0])}V${last}`;
    else drawn.twig += `M${x0},${y(r)}h${side - q}a${q},${q} 0 0 1 ${q},${q}V${end - q}a${q},${q} 0 0 1 ${-q},${q}h${-(side - 2 * q)}a${q},${q} 0 0 0 ${-q},${q}`;
    for (const s of own) if (s.commit) drawn.buds += ring(g.twig, y(s), 3.5);
  }

  // ---- the open ones
  const pushes = of("push");
  const pushesOf = (id: string) => pushes.filter((r) => r.push.lane.id === id);
  const placed = lanes.flatMap((lane) => {
    const x = laneAt(places.get(lane.id), g);
    const node = rows.find((r) => r.kind === "next" && r.lane.id === lane.id);
    const its = pushesOf(lane.id);
    // no row says whose it is
    if (lane.gone || (!node && !its.length)) return [];
    let into = x0;
    let home = homeOf(lane, came, y) ?? height + 40;
    // a layer of a stack leaves the one it is on, where it went on from
    const under = lane.on ? pushesOf(lane.on) : [];
    if (lane.on && lanes.some((l) => l.id === lane.on && !l.gone)) {
      const from = leaves(lane, under.map((r) => r.push));
      const row = under.find((r) => r.push === from);
      into = laneAt(places.get(lane.on), g);
      home = (row ? y(row) : height + 64) - 24;
    }
    const p = Math.min(round, (x - into) / 2);
    const last = its.length ? y(its[0]) : Math.min(height, home - p);
    return { lane, x, into, home, last, p, top: node ? y(node) : now, coming: !!node };
  });
  // the shortest over the others; of those that leave the same commit, the closest to the branch
  for (const { lane, x, into, home, last, p, top, coming } of placed.sort((a, b) => b.home - a.home || b.x - a.x)) {
    const q = Math.min(round, (x - x0) / 2);
    const turn = top + g.turn;
    drawn.lanes.push({
      id: lane.id,
      link: coming ? `M${x0 + 10},${top}H${g.text - (g.small ? 7 : 13)}` : "",
      cut: `M${x - p},${home}H${into + p + 3}`,
      dash: coming ? `M${x0},${top + g.node}V${turn - q}a${q},${q} 0 0 0 ${q},${q}H${x - q}a${q},${q} 0 0 1 ${q},${q}V${last}` : "",
      live: `M${x},${coming ? last : top}V${home - p}a${p},${p} 0 0 1 ${-p},${p}H${into + p}a${p},${p} 0 0 0 ${-p},${p}${lane.on && into !== x0 ? `V${home + 24}` : ""}`,
      pour: coming && pouring.has(lane.id) ? `M${x},${last}V${turn + q}a${q},${q} 0 0 0 ${-q},${-q}H${x0 + q}a${q},${q} 0 0 1 ${-q},${-q}V${top + g.node}` : "",
      node: coming ? ring(x0, top, g.node) : "",
      end: !coming ? ring(x, top, 2.75) : g.small ? "" : ring(g.text - 9, top, 2.75),
    });
  }
  drawn.clash = of("clash").map((r) => bracket(r.clash, rows, y, g)).join("");
  return drawn;
}

/** Whether production has it; without a production, whether it was released. */
const isOld = (r: RowOf<"came">) => {
  const live = r.its[0].commits[0].in_production;
  return live ?? r.its.some((l) => l.releases.length > 0);
};

/** Whoever pushed to the branch itself stands on it, unless faces have a column of theirs; a release has
 *  its tag there. */
export const hasFace = (r: RowOf<"came">, column: boolean) => r.as === "one" && (r.its[0].releases.length > 0 || (!column && !r.its[0].mr));

/** Where a branch left: just over its commit, or over the next one down when that one is not among those
 *  shown. None: further down than what was read. */
function homeOf(lane: Lane, came: RowOf<"came">[], y: (r: Row) => number): number | undefined {
  const base = came.find((r) => r.its.some((l) => l.commits.some((c) => c.id === lane.base))) ?? came.find((r) => r.its[r.its.length - 1].at <= lane.baseAt);
  return base && y(base) - 18;
}

/** Where what ties those that cannot all land goes down, left of the branch: a second one beside the first. */
export const clashAt = (clash: Clash, g: Geometry) => g.x0 - (g.small ? 9 + 3 * clash.at : 20 + 9 * clash.at);

function bracket(clash: Clash, rows: Row[], y: (r: Row) => number, g: Geometry): string {
  const [a, ...others] = clash.iids.flatMap((iid) => rows.filter((r) => r.kind === "next" && r.mr.iid === iid)).map(y);
  if (!others.length) return "";
  const x = clashAt(clash, g);
  const e = g.x0 - g.node - 4;
  const q = Math.min(g.round, e - x);
  const z = others.pop()!;
  return `M${e},${a}h${-(e - x - q)}a${q},${q} 0 0 0 ${-q},${q}V${z - q}a${q},${q} 0 0 0 ${q},${q}h${e - x - q}${others.map((m) => `M${x},${m}H${e}`).join("")}`;
}
