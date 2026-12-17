import { plural, type S } from "../../api/client";
import { LINK_VERB, experts } from "./blocks";
import { blank, chapterTitle } from "./mapHistory";

// What a merge request does to the blocks of the Smart View, read from its `blocks` answer: what may
// break, what it says first, and the drawing its page makes of it (what it changes on one side, who
// it reaches on the other). No markup here: MrSmartCard.tsx draws it, the merge box names its alerts.

type Block = S["MapBlock"];

/** What its answer says, at hand. */
type Answer = {
  /** The blocks it changes, the most changed first. */
  changed: S["MrBlock"][];
  /** What it changes to the map; none when its architecture stays as it is. */
  changes?: S["MapChanges"];
  /** A block by its id, whatever part of the answer (or of the map) describes it. */
  at: (id: string) => Block;
  /** Still to be merged: what it takes away may break a block. */
  open: boolean;
  /** Why its head's assay.toml could not be read: nothing is mapped then. */
  error?: string;
  /** Who could be asked to review it for a block it may break. */
  asks: Map<string, S["UserBrief"][]>;
  /** Who approved it, and who is asked to review it, by username in lower case. */
  approved: Set<string>;
  asked: Set<string>;
};
/** What it says, and the drawing its page makes of it. */
export type MrSmart = Answer & Drawing;

/** The ids `changes` names, whatever it says of them. */
const named = (c: S["MapChanges"]) => [
  ...[...c.contracts, ...c.migrations].flatMap((x) => x.readers),
  ...[...c.links_added, ...c.links_removed].flatMap((l) => [l.from, l.to]),
  ...c.blocks_renamed.map((r) => r.to.id),
];

/** The blocks the answer describes whole. */
const described = (mb: S["MrBlocks"]): Block[] => [
  ...mb.readers.map((r) => r.block),
  ...(mb.changes ? [...mb.changes.blocks_removed, ...mb.changes.blocks_added, ...mb.changes.blocks_changed.map((x) => x.block)] : []),
  ...mb.blocks.map((x) => x.block),
];

/** Whether the map itself is to be read too: for a block named by its id alone (the other end of a
 *  link, who reads a contract that only gains, who runs the migrations), and when something goes,
 *  which an assay.toml that cannot be read does to every block. */
export function needsMap(mb: S["MrBlocks"] | undefined): boolean {
  const c = mb?.changes;
  if (!mb || !c) return false;
  if (c.blocks_removed.length || c.links_removed.length) return true;
  const known = new Set(described(mb).map((b) => b.id));
  return named(c).some((id) => !known.has(id));
}

/** What is to be known of the merge request itself: who approved it, who is asked to review it. */
type Asked = Pick<S["MrDetail"], "state" | "source_branch"> & Record<"approvals" | "reviewers", { username: string }[]>;

/** Reads a merge request's blocks, with the map's when `needsMap`. */
export function readSmart(m: Asked, mb: S["MrBlocks"], map?: Pick<S["RepoMap"], "ref" | "blocks" | "config_error"> | null): MrSmart {
  const byId = new Map([...(map?.blocks ?? []), ...described(mb)].map((b) => [b.id, b]));
  // its own error: the map of its head, not the default branch's, which stands in until there is one
  const error = (m.state === "opened" && map?.ref === m.source_branch && map.config_error) || undefined;
  const s: Answer = {
    changed: mb.blocks,
    changes: error ? undefined : (mb.changes ?? undefined),
    at: (id) => byId.get(id) ?? blank({ id, name: id, kind: "other" }),
    open: m.state === "opened",
    error,
    asks: new Map(mb.readers.map((r) => [r.block.id, r.suggested_reviewers])),
    approved: new Set(m.approvals.map((a) => a.username.toLowerCase())),
    asked: new Set(m.reviewers.map((r) => r.username.toLowerCase())),
  };
  return { ...s, ...drawing(s) };
}

/** Who approved it among those who know one of these blocks: their word is the check, the alert goes. */
function okBy(s: Answer, blocks: Block[]): string | undefined {
  for (const b of blocks) for (const p of experts(b, 99)) if (p.username && s.approved.has(p.username.toLowerCase())) return p.username;
  return undefined;
}

/** The block a path is in, among those it changes: the one whose root holds it the deepest. */
function blockOf(s: Answer, path: string): Block | undefined {
  let best: [Block, number] | undefined;
  for (const { block: b } of s.changed)
    for (const r of b.roots) {
      const depth = r.path === "." ? 0 : r.path.length;
      if ((r.path === "." || path === r.path || path.startsWith(`${r.path}/`)) && (!best || depth > best[1])) best = [b, depth];
    }
  return best?.[0];
}

/** Whether a contract's change takes something from who reads it: its file, or an element. */
const takesAway = (k: S["MapContractChange"]) => k.how === "removed" || k.removed.length + k.more_removed > 0;

/** What deletes rows or columns of data: a revert brings back the table, empty. Not a table made
 *  again, whose rows its migration may copy. */
const DELETES: ReadonlySet<S["MapDbWhat"]> = new Set(["drop_table", "delete_rows", "drop_column"]);
const deleted = (g: S["MapMigrationsChange"]) => [...new Set(g.done.filter((d) => DELETES.has(d.what)).map((d) => d.name))];

/** What an open merge request may do that its checks do not see: `break` a block that reads what it
 *  removes, delete `data`. Gone once somebody who knows the block approved it. */
export type Alert = { kind: "break"; blocks: Block[] } | { kind: "data" };

/** What a merge request does to the map in a few words: its alerts first, then the blocks that come
 *  and go; without any, what it changes. */
export type Fact =
  | Alert
  | { kind: "config" }
  | { kind: "removes" | "adds" | "renames"; blocks: Block[] }
  | { kind: "link"; from: Block; verb: string; to: Block }
  | { kind: "becomes"; blocks: Block[] }
  | { kind: "changes"; words: string };
export function facts(s: MrSmart): Fact[] {
  if (s.error) return [{ kind: "config" }];
  const c = s.changes;
  if (!c) return [];
  const out: Fact[] = [...s.alerts];
  if (c.blocks_removed.length) out.push({ kind: "removes", blocks: c.blocks_removed });
  if (c.blocks_added.length) out.push({ kind: "adds", blocks: c.blocks_added });
  if (out.length) return out;
  const apis = c.contracts;
  const db = c.migrations.length > 0;
  if (apis.length) {
    const all = (how: S["MapContractChange"]["how"]) => apis.every((k) => k.how === how);
    const verb = all("added") ? "Adds" : all("removed") ? "Removes" : "Changes";
    const an = `${verb} ${apis.length === 1 ? "an API" : plural(apis.length, "API")}`;
    return [{ kind: "changes", words: !db ? an : verb === "Changes" ? `${an} and the database` : `${an}, changes the database` }];
  }
  if (db) return [{ kind: "changes", words: "Changes the database" }];
  if (c.blocks_renamed.length) return [{ kind: "renames", blocks: c.blocks_renamed.map((r) => s.at(r.to.id)) }];
  const l = c.links_added[0] ?? c.links_removed[0];
  if (l) return [{ kind: "link", from: s.at(l.from), verb: `${c.links_added.length ? "now" : "no longer"} ${LINK_VERB[l.kind]}`, to: s.at(l.to) }];
  return c.blocks_changed.length ? [{ kind: "becomes", blocks: c.blocks_changed.map((x) => x.block) }] : [];
}

/** A file it changes, and what it changes there. */
export type Part = {
  key: string;
  path: string;
  contract?: S["MapContractChange"];
  database?: S["MapMigrationsChange"];
  links?: { to: Block; gone: boolean }[];
  /** The blocks that read it and that the merge request changes too: they go along. */
  along: Block[];
};
/** What the drawing shows on its left: a block it changes, once, with its files that reach another
 *  block; a file of no block has none. */
export type Source = { key: string; block?: Block; isNew: boolean; parts: Part[] };
export type WireTone = "warn" | "ok" | "gone" | "none";
/** What it reaches, on the right: a block, once, or a database's data. */
export type Target = {
  key: string;
  block?: Block;
  /** How it is reached, in a word or two: `may break`, `now uses`. */
  verb: string;
  tone: WireTone;
  /** It reads a contract's files: those that lose something when some do (`risk`), else all. */
  reads?: { paths: string[]; risk: boolean };
  /** The tables whose data goes. */
  data?: string[];
  /** Who knows it and approved. */
  ok?: string;
  state?: "new" | "gone";
};
/** A block it may break: it reads what goes, and nobody who knows it approved. */
export type AtRisk = Target & { block: Block };
export const mayBreak = (t: Target): t is AtRisk => !!t.block && t.tone === "warn";
/** From a file it changes, a block's or of none, to what it reaches. */
export type Wire = { block?: Block; part: Part; target: Target; tone: WireTone };
/** What holds together: its files on one side, what they reach on the other, and the wires between. */
export type Group = { key: string; sources: Source[]; targets: Target[]; wires: Wire[] };
/** A file it changes that reaches nobody else. */
export type Rest = { part: Part; block?: Block; isNew: boolean };
/** A block that comes or goes with no link to tell it by, or that becomes something else: renamed,
 *  of another kind or role. */
export type Alone = { key: string; block: Block; state?: "new" | "gone"; renamed?: string; before?: S["BlockChange"] };
/** The drawing: what reaches something, what needs care first; what reaches nobody else; the
 *  blocks on their own; and what it warns of. */
type Drawing = { groups: Group[]; rest: Rest[]; alone: Alone[]; alerts: Alert[] };
/** The blocks tied to others in it, by id (a file of no block, by its path). */
export const tied = (groups: Group[]) => groups.flatMap((g) => [...g.sources.map((x) => x.key), ...g.targets.flatMap((t) => (t.block ? [t.block.id] : []))]);

/** Where its diff says who still reads a contract that loses something: under the last (`line`, on
 *  the old side) of the removed lines that name most of what goes; without any (the whole file goes,
 *  or those lines are not shown), under its head. */
export function stillRead(s: MrSmart, f: S["DiffFile"]): { blocks: Block[]; line?: number } | undefined {
  const path = f.old_path || f.new_path;
  const at = s.groups.flatMap((g) => g.wires).filter((w) => w.tone === "warn" && w.target.block && w.part.contract?.path === path);
  if (!at.length) return undefined;
  const blocks = once(at.map((w) => w.target.block!));
  const k = at[0].part.contract!;
  if (k.how === "removed") return { blocks };
  const gone = k.removed.map(wordsOf);
  const names = (lines: ReadonlySet<string>[], words: string[]) => lines.some((l) => words.every((w) => l.has(w)));
  let most = 0;
  let line: number | undefined;
  for (const { last, dels, adds } of edits(f)) {
    // one the lines in their place name too is there still: its description, reworded
    const n = gone.filter((words) => names(dels, words) && !names(adds, words)).length;
    if (n > most) [most, line] = [n, last];
  }
  return { blocks, line };
}
/** The words that tell an element in its file: an operation's method; the end of another's name, with
 *  its number in a `.proto`. */
const wordsOf = ({ name }: S["MapContractElement"]): string[] => {
  const method = /^([A-Z]+) \//.exec(name)?.[1];
  if (method) return [method.toLowerCase()];
  const [what, number] = name.split(" = ");
  return [what.split(/[\s.]/).pop()!, ...(number ? [number] : [])];
};
/** Where a file loses lines: those that go together and those that take their place, by their words,
 *  and the last one's number. */
const edits = (f: S["DiffFile"]) => {
  type Edit = { last?: number; dels: Set<string>[]; adds: Set<string>[] };
  const all: Edit[] = [];
  for (const h of f.hunks) {
    let at: Edit | undefined;
    for (const l of h.lines) {
      const words = new Set(l.text.split(/[^\w$-]+/));
      if (l.kind === "del") {
        if (!at || at.adds.length) all.push((at = { dels: [], adds: [] }));
        at.dels.push(words);
        at.last = l.old ?? undefined;
      } else if (l.kind === "add") at?.adds.push(words);
      else if (l.kind !== "nonewline") at = undefined;
    }
  }
  return all;
};

/** The migrations already there that it changes or removes: a database that ran them does not see it. */
export const rewrites = (g?: S["MapMigrationsChange"]) => !!g && g.edited.length + g.removed.length + g.more_edited + g.more_removed > 0;

/** What comes first in the drawing: what needs care, then what goes. */
const FIRST: WireTone[] = ["warn", "gone", "ok", "none"];

function drawing(s: Answer): Drawing {
  const c = s.changes;
  if (!c) return { groups: [], rest: [], alone: [], alerts: [] };
  const ids = (blocks: Block[]) => new Set(blocks.map((b) => b.id));
  const [isNew, isGone, mine] = [ids(c.blocks_added), ids(c.blocks_removed), ids(s.changed.map((x) => x.block))];
  const wires: Wire[] = [];
  const rest: Rest[] = [];
  const quiet = (part: Part, block?: Block) => rest.push({ part, block, isNew: !!block && isNew.has(block.id) });
  const targets = new Map<string, Target>();
  const reach = (t: Target) => targets.get(t.key) ?? (targets.set(t.key, t), t);

  for (const k of c.contracts) {
    const owner = blockOf(s, k.path);
    const part: Part = { key: k.path, path: k.path, contract: k, along: k.readers.filter((id) => id !== owner?.id && mine.has(id)).map(s.at) };
    // who reads it and that it does not change too: there, nobody would look
    const readers = k.readers.filter((id) => !mine.has(id)).map(s.at);
    if (!readers.length) quiet(part, owner);
    for (const block of readers) {
      const risk = s.open && takesAway(k);
      const ok = risk ? okBy(s, [block]) : undefined;
      const t = reach({ key: `reads ${block.id}`, block, verb: "", tone: "none", reads: { paths: [], risk: false } });
      const was = t.reads!;
      if (risk && !was.risk) t.reads = { paths: [k.path], risk: true };
      else if (risk === was.risk) was.paths.push(k.path);
      if (risk) {
        t.ok = ok;
        if (!ok) [t.verb, t.tone] = ["may break", "warn"];
      }
      wires.push({ block: owner, part, target: t, tone: risk && !ok ? "warn" : "none" });
    }
  }
  for (const g of c.migrations) {
    const owner = blockOf(s, g.path);
    const part: Part = { key: g.path, path: g.path, database: g, along: [] };
    const data = s.open ? deleted(g) : [];
    if (!data.length) {
      quiet(part, owner);
      continue;
    }
    // who knows a database: its block's, then those of the block that runs its migrations
    const ok = okBy(s, [...(owner ? [owner] : []), ...g.readers.map(s.at)]);
    const tone = ok ? "none" : "warn";
    wires.push({ block: owner, part, target: reach({ key: `data ${g.path}`, verb: "deletes", tone, data, ok }), tone });
  }
  // a file that says several links tells them together
  const files = new Map<string, Part>();
  for (const [links, gone] of [
    [c.links_removed, true],
    [c.links_added, false],
  ] as const)
    for (const l of links) {
      // a block that goes needs nothing any more: that it goes says it
      if (isGone.has(l.from)) continue;
      const key = `${l.from} ${l.via}`;
      const part = files.get(key) ?? { key, path: l.via, links: [], along: [] };
      files.set(key, part);
      // the same need told twice (it runs a block and connects to it) is one
      if (part.links!.some((x) => x.to.id === l.to && x.gone === gone)) continue;
      const to = s.at(l.to);
      part.links!.push({ to, gone });
      const tone = gone ? "gone" : "ok";
      const when = gone ? "no longer" : "now";
      const verb = `${when} ${LINK_VERB[l.kind]}`;
      const target = reach({ key: `${tone} ${l.to}`, block: to, verb, tone, state: isNew.has(l.to) ? "new" : isGone.has(l.to) ? "gone" : undefined });
      // reached in more than one way (one runs it, another calls it): said once, true of each
      if (target.verb !== verb) target.verb = `${when} uses`;
      wires.push({ block: s.at(l.from), part, target, tone });
    }

  // what is tied, by a block or by what it reaches, is one group
  const from = (w: Wire) => w.block?.id ?? w.part.path;
  const groupOf = new Map<string, string>();
  const root = (k: string): string => {
    const up = groupOf.get(k) ?? k;
    return up === k ? k : root(up);
  };
  for (const w of wires) groupOf.set(root(`s ${from(w)}`), root(`t ${w.target.key}`));
  const groups = new Map<string, Group>();
  for (const w of [...wires].sort((a, b) => FIRST.indexOf(a.tone) - FIRST.indexOf(b.tone))) {
    const key = root(`t ${w.target.key}`);
    const g = groups.get(key) ?? { key, sources: [], targets: [], wires: [] };
    groups.set(key, g);
    const id = from(w);
    let source = g.sources.find((x) => x.key === id);
    if (!source) g.sources.push((source = { key: id, block: w.block, isNew: isNew.has(id), parts: [] }));
    if (!source.parts.includes(w.part)) source.parts.push(w.part);
    if (!g.targets.includes(w.target)) g.targets.push(w.target);
    g.wires.push(w);
  }

  const drawn = new Set(tied([...groups.values()]));
  const told = new Set(rest.flatMap((r) => (r.block ? [r.block.id] : [])));
  const alone: Alone[] = [
    ...c.blocks_removed.filter((b) => !drawn.has(b.id)).map((b) => ({ key: b.id, block: b, state: "gone" as const })),
    ...c.blocks_added.filter((b) => !drawn.has(b.id) && !told.has(b.id)).map((b) => ({ key: b.id, block: b, state: "new" as const })),
    ...c.blocks_renamed.map((r) => ({ key: `renamed ${r.to.id}`, block: s.at(r.to.id), renamed: chapterTitle(r.from) })),
    ...c.blocks_changed.map((x) => ({ key: `changed ${x.block.id}`, block: x.block, before: x })),
  ];
  // what needs care, as its files say it
  const warned = wires.flatMap((w) => (w.tone === "warn" ? [w.target] : []));
  const risky = [...new Set(warned.flatMap((t) => t.block ?? []))];
  const alerts: Alert[] = [];
  if (risky.length) alerts.push({ kind: "break", blocks: risky });
  if (warned.some((t) => t.data)) alerts.push({ kind: "data" });
  return { groups: [...groups.values()], rest, alone, alerts };
}

/** What the Smart View says of a block of its map for a merge request: it may break, its data goes,
 *  it comes, or the merge request changes it. */
export type MapMark = "risk" | "data" | "new" | "touched";
/** A link it tells apart: who still uses what the merge request takes something from, one that comes,
 *  one that goes. From the block that needs the other, as the map's own arrows. */
export type MapWire = { from: string; to: string; tone: Exclude<WireTone, "none">; verb: string };
/** A part of the sentence over the map: what it does, and to which blocks. */
export type Said = { kind: "changes" | "adds" | "removes" | "break" | "data"; blocks: Block[] };
export type OnMap = {
  said: Said[];
  marks: Map<string, MapMark>;
  wires: MapWire[];
  /** The blocks it is about: those marked, and the ends of its links. */
  about: Set<string>;
};

/** Whose a file is on the map: the block's it is in; migrations in none, the blocks' that run them. */
const whose = (s: MrSmart, { part, block }: { part: Part; block?: Block }) => (block ? [block] : (part.database?.readers ?? []).map(s.at));
/** The files it changes that say something, each with whose it is. */
const owned = (s: MrSmart) =>
  [...s.groups.flatMap((g) => g.sources.flatMap((x) => x.parts.map((part) => ({ part, block: x.block })))), ...s.rest].map((x) => ({ part: x.part, of: whose(s, x) }));
/** What its arrow says, short enough for the room between two blocks. */
const WIRE_WORD: Record<MapWire["tone"], string> = { warn: "still uses", ok: "now uses", gone: "no longer" };
/** Past this many links of a kind, their arrows have no word: the sentence says it. */
const WORDED = 3;
const once = (blocks: Block[]) => blocks.filter((b, i) => blocks.findIndex((x) => x.id === b.id) === i);

/** A merge request over the Smart View's map: the alerts and the links its page draws, told there. */
export function onMap(s: MrSmart): OnMap {
  const risky = s.alerts.flatMap((a) => (a.kind === "break" ? a.blocks : []));
  const wires: Omit<MapWire, "verb">[] = [];
  const losing: Block[] = [];
  for (const w of s.groups.flatMap((g) => g.wires)) {
    const { target: t, tone } = w;
    if (tone === "none") continue;
    if (!t.block) losing.push(...whose(s, w));
    // its page draws the change towards who it reaches; the map, who needs whom
    else for (const b of whose(s, w)) wires.push(t.reads ? { from: t.block.id, to: b.id, tone } : { from: b.id, to: t.block.id, tone });
  }
  // the blocks it changes: a file of theirs, or one that says what they are (assay.toml) or need (a
  // compose file)
  const changed = [...s.changed.map((x) => x.block), ...s.alone.filter((a) => !a.state).map((a) => a.block), ...owned(s).flatMap((x) => x.of)];
  const added = s.changes?.blocks_added ?? [];
  const data = once(losing);
  const apart = new Set([...added, ...data].map((b) => b.id));
  const all: Said[] = [
    { kind: "changes", blocks: once(changed).filter((b) => !apart.has(b.id)) },
    { kind: "adds", blocks: added },
    { kind: "removes", blocks: s.changes?.blocks_removed ?? [] },
    { kind: "break", blocks: risky },
    { kind: "data", blocks: data },
  ];
  const marks = new Map<string, MapMark>();
  for (const [mark, blocks] of [
    ["touched", changed],
    ["new", added],
    ["data", data],
    ["risk", risky],
  ] as const)
    for (const b of blocks) marks.set(b.id, mark);
  // two files that tell the same link are one arrow
  const each = wires.filter((w, i) => wires.findIndex((x) => x.from === w.from && x.to === w.to && x.tone === w.tone) === i);
  const many = (tone: WireTone) => each.filter((w) => w.tone === tone).length > WORDED;
  return {
    // a database nobody is known to run loses its data all the same
    said: all.filter((x) => x.blocks.length > 0 || (x.kind === "data" && s.alerts.some((a) => a.kind === "data"))),
    marks,
    wires: each.map((w) => ({ ...w, verb: many(w.tone) ? "" : WIRE_WORD[w.tone] })),
    about: new Set([...marks.keys(), ...each.flatMap((w) => [w.from, w.to])]),
  };
}

/** What a merge request does to one block, for its details in the Smart View. */
export type ToBlock = {
  /** Its files that change. */
  files: number;
  /** Its files that say something (a contract, a link, migrations), and who they reach. */
  parts: Part[];
  hits: Target[];
  /** How others reach it: by a file of theirs it reads, by a link. */
  reached: { t: Target; from: Source[] }[];
  /** The files of others it reads and goes along with. */
  along: { part: Part; of: Block[] }[];
  /** It is renamed, or becomes something else. */
  alone?: Alone;
};
export function toBlock(s: MrSmart, id: string): ToBlock {
  const is = (b?: Block) => b?.id === id;
  const all = owned(s);
  return {
    files: s.changed.find((x) => is(x.block))?.files ?? 0,
    parts: all.filter((x) => x.of.some(is)).map((x) => x.part),
    hits: s.groups.flatMap((g) => g.targets.filter((t) => g.wires.some((w) => w.target === t && whose(s, w).some(is)))),
    reached: s.groups.flatMap((g) => g.targets.filter((t) => is(t.block)).map((t) => ({ t, from: g.sources.filter((x) => g.wires.some((w) => w.target === t && x.parts.includes(w.part))) }))),
    along: all.filter((x) => x.part.along.some(is)),
    alone: s.alone.find((a) => is(a.block)),
  };
}

/** Who the details panel offers to ask: the owners of its files where CODEOWNERS names some (their
 *  own button), else who knows the blocks it changes. */
export const offered = (mb: S["MrBlocks"] | undefined, co: S["CodeOwners"] | undefined): { owners: boolean; people: S["UserBrief"][] } =>
  co?.sections.some((x) => x.owners.length > 0) ? { owners: true, people: co.suggested_reviewers } : { owners: false, people: mb?.suggested_reviewers ?? [] };

/** Who could be asked about a block it may break, and is not yet (the answer that suggests them comes
 *  after the one that says so). */
export const askable = (s: MrSmart, b: Block) => (s.asks.get(b.id) ?? []).filter((u) => !s.asked.has(u.username.toLowerCase()));

/** Who to name for each block it may break, beside the button that asks them: a person once, not
 *  those the details panel offers (`already`, by id). */
export function asksFor(s: MrSmart, already: Iterable<number>): Map<string, S["UserBrief"][]> {
  const seen = new Set(already);
  return new Map(s.groups.flatMap((g) => g.targets.filter(mayBreak)).map((t) => [t.key, askable(s, t.block).filter((u) => !seen.has(u.id) && !!seen.add(u.id))]));
}

/** Who knows a block and is asked to review already: one of them is enough. */
export const waitedFor = (s: MrSmart, b: Block) => experts(b, 99).filter((p) => !!p.username && s.asked.has(p.username.toLowerCase()));
