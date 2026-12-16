import { useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { Boxes, ChevronDown, CircleAlert, CircleCheck, CircleMinus, CirclePlus, Clock3, Database, FileBraces, PencilLine, UserRoundPlus } from "lucide-react";
import { api, plural, qs, type S } from "../../api/client";
import { PathCode } from "../../components/ui";
import { BlockFaces, BlockMark, BlockName, Faces, KIND, ROLE, kindAndRole } from "./blockMark";
import { blockTitle, type Expert } from "./blocks";
import { TYPES_WORD, andList } from "./mapWords";
import { useMrAct, useMrBlocks, useMrCodeOwners, useMrSmart } from "./mrQueries";
import { alerts, asksFor, drawing, facts, offered, rewrites, waitedFor, type Alert, type Alone, type Drawing, type Fact, type Group, type MrSmart, type Part, type Rest, type Source, type Target, type WireTone } from "./mrSmart";
import type { Ctx } from "./Project";

// The Smart View on a merge request's page: what it changes on one side, who it reaches on the
// other, drawn as the Smart View draws its blocks, its answer in words on top; and the same words
// for the merge box. What is said is worked out in mrSmart.ts.

/** Where a block is in the Smart View of the merge request; without one, the map it changes. */
type To = (block?: string) => string;
const smartTo =
  (ctx: Ctx, m: S["MrDetail"]): To =>
  (block) =>
    `${ctx.web}/-/smart_view${qs({ mr: m.iid, block })}`;

// ---------------------------------------------------------------- in words

const FACT: Record<Fact["kind"], { tone: "warn" | "danger" | "ok" | ""; icon?: typeof CircleAlert }> = {
  break: { tone: "warn", icon: CircleAlert },
  data: { tone: "warn", icon: CircleAlert },
  config: { tone: "warn", icon: CircleAlert },
  removes: { tone: "danger", icon: CircleMinus },
  adds: { tone: "ok", icon: CirclePlus },
  renames: { tone: "" },
  becomes: { tone: "" },
  link: { tone: "" },
  changes: { tone: "" },
};

/** A fact in a few words, its blocks named up to `max`, else counted; leading to them (`to`). */
export function FactWords({ f, max = 2, to }: { f: Fact; max?: number; to?: To }) {
  const list = (blocks: S["MapBlock"][]) =>
    blocks.length > max ? <span className="map-fact-count">{plural(blocks.length, "block")}</span> : andList(blocks.map((b) => <BlockName key={b.id} b={b} to={to?.(b.id)} />));
  switch (f.kind) {
    case "break":
      return <><span>May break</span> {list(f.blocks)}</>;
    case "data":
      return <>Deletes data</>;
    case "config":
      return <>assay.toml has an error</>;
    case "removes":
      return <><span>Removes</span> {list(f.blocks)}</>;
    case "adds":
      return <><span>Adds</span> {list(f.blocks)}</>;
    case "renames":
      return <><span>Renames</span> {list(f.blocks)}</>;
    case "becomes":
      return <><span>Changes what</span> {list(f.blocks)} is</>;
    case "link":
      return <>{list([f.from])} <span>{f.verb}</span> {list([f.to])}</>;
    case "changes":
      return <>{f.words}</>;
  }
}

/** The alerts of an open merge request, for its merge box. */
export const useMrAlerts = (ctx: Ctx, m: S["MrDetail"]): Alert[] => {
  const s = useMrSmart(ctx, m);
  return s ? alerts(s) : [];
};

// ---------------------------------------------------------------- a small diff

type Sign = "del" | "mod" | "add" | "more" | "unread";
/** A line of it; or several of a kind, counted, which open in place. */
type Line = { sign: Sign; text: ReactNode } | { sign: Sign; more: string; lines: Line[] };
const SIGN: Record<Sign, [mark: string, said: string]> = { del: ["−", "Removed: "], mod: ["~", "Changed: "], add: ["+", "Added: "], more: ["…", ""], unread: ["?", ""] };

function Lines({ lines }: { lines: Line[] }) {
  return (
    <ul className="map-diff">
      {lines.map((l, i) => (
        <LineRow key={i} l={l} />
      ))}
    </ul>
  );
}

function LineRow({ l }: { l: Line }) {
  const [open, setOpen] = useState(false);
  const [mark, said] = SIGN[l.sign];
  return (
    <>
      <li className={l.sign}>
        <b aria-hidden>{mark}</b>
        <span>
          <span className="visually-hidden">{said}</span>
          {"more" in l ? (
            <button type="button" className="map-more" aria-expanded={open} onClick={() => setOpen(!open)}>
              {l.more}
              <ChevronDown size={13} aria-hidden />
            </button>
          ) : (
            l.text
          )}
        </span>
      </li>
      {"more" in l && open && l.lines.map((x, i) => <LineRow key={i} l={x} />)}
    </>
  );
}

const ELEMENTS = ["field", "value", "schema"] as const;

/** What a contract loses or gains: its operations named, three at most; the rest named when there
 *  is little of it, else counted. */
function elements(k: S["MapContractChange"], list: S["MapContractElement"][], more: number, sign: Sign): Line[] {
  const line = (e: S["MapContractElement"]): Line => ({
    sign,
    text: (
      <>
        {e.kind === "schema" && <i>{TYPES_WORD[k.kind]} </i>}
        {/* a nested name breaks after its dots, a route after its slashes */}
        {e.kind === "operation" ? <PathCode text={e.name} /> : <PathCode text={(e.schema ? `${e.schema}.${e.name}` : e.name).replace(" = ", " = ")} at="." />}
      </>
    ),
  });
  const ops = list.filter((e) => e.kind === "operation");
  const named = ops.length === 4 ? 4 : 3;
  const out = ops.slice(0, named).map(line);
  if (ops.length > named) out.push({ sign, more: plural(ops.length - named, "more operation"), lines: ops.slice(named).map(line) });
  for (const kind of ELEMENTS) {
    const of = list.filter((e) => e.kind === kind);
    if (of.length === 1 || (of.length === 2 && !ops.length)) out.push(...of.map(line));
    else if (of.length) out.push({ sign, more: plural(of.length, kind === "schema" ? TYPES_WORD[k.kind] : kind), lines: of.map(line) });
  }
  // more than the server lists
  if (more) out.push({ sign, text: `${more} more` });
  return out;
}

function contractLines(k: S["MapContractChange"]): Line[] {
  if (k.how !== "changed") return [{ sign: k.how === "removed" ? "del" : "add", text: "the whole file" }];
  return [...elements(k, k.removed, k.more_removed, "del"), ...elements(k, k.added, k.more_added, "add")];
}

/** What a migration does, as SQL says it: one, then several of a kind. In the order shown, what
 *  goes first. */
const DB: [what: S["MapDbWhat"], sign: Sign, one: (n: ReactNode, c: ReactNode, to: ReactNode, d: S["MapDbChange"]) => ReactNode, many: (n: number) => string][] = [
  ["drop_table", "del", (n) => <><i>drop table</i> {n}</>, (n) => `drop ${n} tables`],
  ["delete_rows", "del", (n) => <><i>delete rows of</i> {n}</>, (n) => `delete rows of ${n} tables`],
  ["drop_column", "del", (_, c) => <><i>drop</i> {c}</>, (n) => `drop ${n} columns`],
  ["drop_view", "del", (n) => <><i>drop view</i> {n}</>, (n) => `drop ${n} views`],
  ["recreate_table", "mod", (n) => <><i>recreate table</i> {n}</>, (n) => `recreate ${n} tables`],
  ["rename_table", "mod", (n, _, to) => <><i>rename</i> {n} <i>→</i> {to}</>, (n) => `rename ${n} tables`],
  ["rename_column", "mod", (_, c, to) => <><i>rename</i> {c} <i>→</i> {to}</>, (n) => `rename ${n} columns`],
  ["rename_value", "mod", (n, _, to, d) => <><i>rename</i> {d.column} <i>→</i> {to} <i>in</i> {n}</>, (n) => `rename ${n} values`],
  ["change_column", "mod", (_, c, to, d) => <><i>change</i> {c}{d.to && <> <i>→</i> {to}</>}</>, (n) => `change ${n} columns`],
  ["require_column", "mod", (_, c) => <><i>require</i> {c}</>, (n) => `require ${n} columns`],
  ["change_view", "mod", (n) => <><i>change view</i> {n}</>, (n) => `change ${n} views`],
  ["update_rows", "mod", (n) => <><i>update rows of</i> {n}</>, (n) => `update rows of ${n} tables`],
  ["create_table", "add", (n) => <><i>create table</i> {n}</>, (n) => `create ${n} tables`],
  ["create_view", "add", (n) => <><i>create view</i> {n}</>, (n) => `create ${n} views`],
  ["add_column", "add", (_, c) => <><i>add</i> {c}</>, (n) => `add ${n} columns`],
  ["add_value", "add", (n, _, to) => <><i>add</i> {to} <i>to</i> {n}</>, (n) => `add ${n} values`],
  ["insert_rows", "add", (n) => <><i>insert rows into</i> {n}</>, (n) => `insert rows into ${n} tables`],
];

function databaseLines(g: S["MapMigrationsChange"]): Line[] {
  const out: Line[] = [];
  for (const [what, sign, one, many] of DB) {
    const of = g.done.filter((d) => d.what === what);
    const lines = of.map((d): Line => ({ sign, text: one(<PathCode text={d.name} at="." />, <PathCode text={`${d.name}.${d.column ?? ""}`} at="." />, <PathCode text={d.to ?? ""} at="." />, d) }));
    if (of.length <= 2) out.push(...lines);
    else out.push({ sign, more: many(of.length), lines });
  }
  if (g.how === "added" && !out.length) out.push({ sign: "add", text: "the whole folder" });
  if (g.more) out.push({ sign: "more", text: plural(g.more, "more change") });
  if (g.unread) out.push({ sign: "unread", text: `${plural(g.unread, "statement")} not read` });
  return out;
}

const partLines = (p: Part): Line[] =>
  p.contract
    ? contractLines(p.contract)
    : p.database
      ? databaseLines(p.database)
      : (p.links ?? []).map((l) => ({ sign: l.gone ? "del" : "add", text: blockTitle(l.to) }));

/** How many lines a file loses, changes and gains, for one shown folded. */
function tally(p: Part): [del: number, mod: number, add: number] {
  if (p.contract) return p.contract.how === "changed" ? [p.contract.removed.length + p.contract.more_removed, 0, p.contract.added.length + p.contract.more_added] : [0, 0, 0];
  const signs = new Map(DB.map(([what, sign]) => [what, sign]));
  const n = (sign: Sign) => p.database?.done.filter((d) => signs.get(d.what) === sign).length ?? 0;
  return [n("del"), n("mod"), n("add") + (p.database?.more ?? 0)];
}

/** The migrations already there that it changes or removes: the database that ran them does not see
 *  it. Its own line whatever else there is. */
function Rewrites({ g }: { g: S["MapMigrationsChange"] }) {
  const which = (paths: string[], more: number) => {
    const names: ReactNode[] = paths.slice(0, 2).map((p) => <PathCode key={p} text={p.startsWith(`${g.path}/`) ? p.slice(g.path.length + 1) : p} />);
    const n = paths.length + more;
    if (n > names.length) names.push(`${n - names.length} more`);
    return { names: andList(names), it: n === 1 ? "it" : "them" };
  };
  const edited = which(g.edited, g.more_edited);
  const removed = which(g.removed, g.more_removed);
  return (
    <>
      {g.edited.length > 0 && (
        <Note care>
          Changes {edited.names}, already there: a database that ran {edited.it} does not run {edited.it} again
        </Note>
      )}
      {g.removed.length > 0 && (
        <Note care>
          Removes {removed.names}, already there: a database that ran {removed.it} keeps what {removed.it === "it" ? "it" : "they"} did
        </Note>
      )}
    </>
  );
}

function Note({ care, children }: { care?: boolean; children: ReactNode }) {
  return (
    <p className={`map-note${care ? " care" : ""}`}>
      {care ? <CircleAlert size={13} role="img" aria-label="Needs care:" /> : <PencilLine size={13} aria-hidden />}
      <span>{children}</span>
    </p>
  );
}

/** What changes in a file, and what else is to be known of it. */
function PartBody({ p, to }: { p: Part; to: To }) {
  return (
    <>
      <Lines lines={partLines(p)} />
      {p.along.length > 0 && (
        <Note>
          Used by {andList(p.along.slice(0, 3).map((b) => <BlockName key={b.id} b={b} to={to(b.id)} />))}
          {p.along.length > 3 && ` and ${p.along.length - 3} more`}, also changed here
        </Note>
      )}
      {p.database && rewrites(p.database) && <Rewrites g={p.database} />}
    </>
  );
}

// ---------------------------------------------------------------- the blocks

function TileHead({ mark, name, to, sub, children }: { mark: ReactNode; name: ReactNode; to?: string; sub: ReactNode; children?: ReactNode }) {
  return (
    <div className="map-tile-head">
      {mark}
      <span className="map-tile-words">
        {to ? (
          <Link className="map-tile-name" to={to}>
            {name}
          </Link>
        ) : (
          <span className="map-tile-name">{name}</span>
        )}
        <span className="map-tile-sub">{sub}</span>
      </span>
      {children}
    </div>
  );
}

const base = (path: string) => path.split("/").pop()!;
const Tag = ({ state }: { state: "new" | "gone" }) => <span className={`smart-mark-tag tone-${state === "new" ? "ok" : "danger"}`}>{state === "new" ? "New" : "Gone"}</span>;
const Path = ({ path }: { path: string }) => (
  <span className="map-path" title={path}>
    <bdi>{path}</bdi>
  </span>
);

/** A block it changes, with the files of it that reach another one; a file of no block, by itself. */
function SourceTile({ from, to }: { from: Source; to: To }) {
  const { block: b, parts } = from;
  const one = parts.length === 1;
  return (
    <div className={`map-tile${from.isNew ? " new" : ""}`} data-part={one ? parts[0].key : undefined}>
      <TileHead
        mark={b ? <BlockMark b={b} /> : <FileBraces className="smart-mark map-file" aria-hidden />}
        name={b ? blockTitle(b) : base(parts[0].path)}
        to={b && to(b.id)}
        sub={one ? <Path path={parts[0].path} /> : b && kindAndRole(b)}
      >
        {from.isNew && <Tag state="new" />}
      </TileHead>
      {parts.map((p) => (
        <div key={p.key} data-part={one ? undefined : p.key}>
          {!one && (
            <div className="map-part-path">
              <Path path={p.path} />
            </div>
          )}
          <PartBody p={p} to={to} />
        </div>
      ))}
    </div>
  );
}

const Approved = ({ by }: { by: string }) => (
  <span className="map-fine">
    <CircleCheck size={13} aria-hidden />
    Approved by @{by}
  </span>
);

/** A block it reaches: what it has to do with the change, who knows it, and asking them. */
function TargetTile({ t, files, to, ask }: { t: Target; files: number; to: To; ask: ReactNode }) {
  if (t.data) {
    const tables = t.data.length > 2 ? plural(t.data.length, "table") : andList(t.data.map((n) => <PathCode key={n} text={n} at="." />));
    return (
      <div className={`map-tile${t.ok ? "" : " risk"}`} data-target={t.key}>
        <TileHead mark={<Database className="smart-mark map-data" aria-hidden />} name={<>Data in {tables}</>} sub={t.ok ? <Approved by={t.ok} /> : <span className="map-why">A revert does not bring it back</span>} />
      </div>
    );
  }
  const b = t.block!;
  let sub: ReactNode = kindAndRole(b);
  if (t.ok) sub = <Approved by={t.ok} />;
  else if (t.reads) {
    // this file, when there is one; which of them, when there are others beside it
    const n = t.reads.paths.length;
    const which = n > 1 ? `these ${n} files` : files > 1 ? base(t.reads.paths[0]) : "this file";
    sub = t.reads.risk ? <span className="map-why">Still uses {which}</span> : `Uses ${which}`;
  }
  return (
    <div className={`map-tile${t.tone === "warn" ? " risk" : t.state ? ` ${t.state}` : ""}`} data-target={t.key}>
      <TileHead mark={<BlockMark b={b} />} name={blockTitle(b)} to={t.state === "gone" ? undefined : to(b.id)} sub={sub}>
        {t.state && <Tag state={t.state} />}
        {!ask && t.state !== "gone" && <BlockFaces b={b} max={3} />}
      </TileHead>
      {ask}
      {t.state === "new" && b.description && <p className="map-about">{b.description}</p>}
    </div>
  );
}

/** A block on its own: it comes, it goes, or it becomes something else. */
function AloneTile({ a, to }: { a: Alone; to: To }) {
  const b = a.block;
  const was = a.before && (b.kind !== a.before.kind_before ? KIND[a.before.kind_before][0] : a.before.role_before ? ROLE[a.before.role_before] : "");
  return (
    <div className={`map-tile${a.state ? ` ${a.state}` : ""}`}>
      <TileHead mark={<BlockMark b={b} />} name={blockTitle(b)} to={a.state === "gone" ? undefined : to(b.id)} sub={a.renamed ? `Was called ${a.renamed}` : was ? `${kindAndRole(b)}, was ${was}` : kindAndRole(b)}>
        {a.state && <Tag state={a.state} />}
        {a.state !== "gone" && <BlockFaces b={b} max={3} />}
      </TileHead>
      {a.state === "new" && b.description && <p className="map-about">{b.description}</p>}
    </div>
  );
}

/** How much changes in a file shown folded, and what opens it. */
function Counts({ p, open, toggle }: { p: Part; open: boolean; toggle: () => void }) {
  const [del, mod, add] = tally(p);
  return (
    <button type="button" className="map-counts" aria-expanded={open} aria-label={`What changes in ${p.path}`} onClick={toggle}>
      {del > 0 && <b className="del">−{del}</b>}
      {mod > 0 && <b className="mod">~{mod}</b>}
      {add > 0 && <b className="add">+{add}</b>}
      {p.contract && p.contract.how !== "changed" && <span>{p.contract.how === "added" ? "new file" : "file removed"}</span>}
      <ChevronDown size={14} aria-hidden />
    </button>
  );
}

/** A file it changes that reaches nobody else, its lines folded unless one needs care. */
function RestTile({ r, to }: { r: Rest; to: To }) {
  const care = rewrites(r.part.database);
  const [open, setOpen] = useState(care);
  const b = r.block;
  return (
    <div className="map-tile">
      <TileHead mark={b ? <BlockMark b={b} /> : <FileBraces className="smart-mark map-file" aria-hidden />} name={b ? blockTitle(b) : base(r.part.path)} to={b && to(b.id)} sub={<Path path={r.part.path} />}>
        {r.isNew && <Tag state="new" />}
        {!care && <Counts p={r.part} open={open} toggle={() => setOpen(!open)} />}
      </TileHead>
      {open && <PartBody p={r.part} to={to} />}
    </div>
  );
}

// ---------------------------------------------------------------- the drawing

/** This many of a side, or of a list, are shown; past one more, the others on asking. */
const SHOWN = 3;
const cut = <T,>(list: T[], all: boolean) => (all || list.length <= SHOWN + 1 ? list : list.slice(0, SHOWN));

function More({ n, what, marks, tone, onClick, ...data }: { n: number; what: string; marks?: S["MapBlock"][]; tone?: string; onClick: () => void; "data-target"?: string }) {
  return (
    <button type="button" className={`map-tile map-others${tone ? ` ${tone}` : ""}`} onClick={onClick} {...data}>
      {marks && marks.length > 0 && (
        <span className="map-marks" aria-hidden>
          {marks.slice(0, 5).map((b) => (
            <BlockMark key={b.id} b={b} />
          ))}
        </span>
      )}
      <b>{plural(n, `more ${what}`)}</b>
      <ChevronDown size={14} aria-hidden />
    </button>
  );
}

function GroupRow({ g, to, ask }: { g: Group; to: To; ask: (t: Target) => ReactNode }) {
  const [all, setAll] = useState(false);
  const sources = cut(g.sources, all);
  const targets = cut(g.targets, all);
  const hidden = g.targets.slice(targets.length);
  const files = g.sources.reduce((n, x) => n + x.parts.length, 0);
  return (
    <div className={`map-row${targets.length > 1 ? " fork" : ""}${targets.some((t) => t.verb.length > 12) ? " far" : ""}`}>
      <div className="map-side">
        {sources.map((x) => (
          <SourceTile key={x.key} from={x} to={to} />
        ))}
        {g.sources.length > sources.length && <More n={g.sources.length - sources.length} what="block" onClick={() => setAll(true)} />}
      </div>
      <div className="map-side">
        {targets.map((t, i) => (
          <div className="map-end" key={t.key}>
            {/* every wire has its word, said once by those that fork from the same place */}
            {t.verb && (
              <span className={t.verb === targets[i - 1]?.verb ? "visually-hidden" : `map-verb ${t.tone}`}>
                <span>{t.verb}</span>
              </span>
            )}
            <TargetTile t={t} files={files} to={to} ask={ask(t)} />
          </div>
        ))}
        {hidden.length > 0 && (
          <div className="map-end">
            <More
              n={hidden.length}
              what={hidden.every((t) => t.block) ? "block" : "more"}
              marks={hidden.flatMap((t) => (t.block ? [t.block] : []))}
              tone={hidden.some((t) => t.tone === "warn") ? "risk" : ""}
              onClick={() => setAll(true)}
              data-target="more"
            />
          </div>
        )}
      </div>
      <Wires g={g} />
    </div>
  );
}

type Path2 = { d: string; tone: WireTone; head?: string };

/** The wires, from what changes to what it reaches: measured on what is laid out, again whenever a
 *  block changes size (a line opened, a font that comes, a window made narrower). */
function Wires({ g }: { g: Group }) {
  const svg = useRef<SVGSVGElement>(null);
  const [paths, setPaths] = useState<Path2[]>([]);
  useLayoutEffect(() => {
    const row = svg.current?.parentElement;
    if (!row) return;
    const seen = new Set<Element>([row]);
    const draw = () => {
      const box = row.getBoundingClientRect();
      const part = new Map([...row.querySelectorAll<HTMLElement>("[data-part]")].map((x) => [x.dataset.part!, x]));
      const target = new Map([...row.querySelectorAll<HTMLElement>("[data-target]")].map((x) => [x.dataset.target!, x]));
      for (const x of [...part.values(), ...target.values()])
        if (!seen.has(x)) {
          seen.add(x);
          watch.observe(x);
        }
      const next = new Map<string, Path2>();
      if (getComputedStyle(row).display === "flex") {
        // one column (a narrow card): from what changes straight down to the block it reaches; to
        // several, a trunk beside them and a branch into each
        const tones = new Map(g.targets.map((t) => [t.key, t.tone]));
        const ends = [...target].map(([key, x]) => ({ tone: tones.get(key) ?? "none", at: x.getBoundingClientRect() }));
        const from = row.children[0].lastElementChild?.getBoundingClientRect();
        if (from && ends.length === 1) {
          const [{ tone, at }] = ends;
          const [x, y] = [at.left - box.left + 22, at.top - box.top - (tone === "warn" ? 2 : 0)];
          next.set("", { tone, d: `M${x},${from.bottom - box.top} V${y}`, head: tone === "warn" ? `M${x - 4.5},${y - 8} L${x},${y} L${x + 4.5},${y - 8} z` : undefined });
        } else if (from) {
          const x = from.left - box.left + 12;
          const ys = ends.map(({ at }) => at.top - box.top + Math.min(at.height / 2, 26));
          const one = ends.every((e) => e.tone === ends[0].tone);
          next.set("trunk", { tone: one ? ends[0].tone : "none", d: `M${x},${from.bottom - box.top} V${ys[ys.length - 1] - 8}` });
          ends.forEach(({ tone, at }, i) => {
            const x2 = at.left - box.left - (tone === "warn" ? 2 : 0);
            next.set(`${i}`, { tone, d: `M${x},${ys[i] - 8} Q${x},${ys[i]} ${x + 8},${ys[i]} H${x2}`, head: tone === "warn" ? `M${x2 - 8},${ys[i] - 4.5} L${x2},${ys[i]} L${x2 - 8},${ys[i] + 4.5} z` : undefined });
          });
        }
      } else {
        for (const w of g.wires) {
          const [a, b] = [part.get(w.part), target.get(w.target) ?? target.get("more")];
          if (!a || !b) continue;
          const [from, to] = [a.getBoundingClientRect(), b.getBoundingClientRect()];
          const [x1, y1] = [from.right - box.left, from.top - box.top + (a.classList.contains("map-tile") ? 26 : 13)];
          const [x2, y2] = [to.left - box.left - (w.tone === "warn" ? 2 : 0), to.top - box.top + Math.min(to.height / 2, 26)];
          // it leaves and arrives level, its bend near what it leaves: its word sits on the rest
          const bend = (x2 - x1) * 0.32;
          const d = Math.abs(y2 - y1) < 1 ? `M${x1},${y1} H${x2}` : `M${x1},${y1} C${x1 + bend * 0.7},${y1} ${x1 + bend * 0.3},${y2} ${x1 + bend},${y2} H${x2}`;
          next.set(`${w.tone} ${d}`, { tone: w.tone, d, head: w.tone === "warn" ? `M${x2 - 8},${y2 - 4.5} L${x2},${y2} L${x2 - 8},${y2 + 4.5} z` : undefined });
        }
      }
      const now = [...next.values()];
      setPaths((was) => (JSON.stringify(was) === JSON.stringify(now) ? was : now));
    };
    const watch = new ResizeObserver(draw);
    watch.observe(row);
    draw();
    return () => watch.disconnect();
  }, [g]);
  return (
    <svg ref={svg} className="map-wires" aria-hidden>
      {/* what needs care over the others, where they share their start */}
      {[...paths].sort((a, b) => Number(a.tone === "warn") - Number(b.tone === "warn")).map((p) => (
        <g key={p.d} className={p.tone}>
          <path className="map-wire" d={p.d} />
          {p.head && <path className="map-wire-head" d={p.head} />}
        </g>
      ))}
    </svg>
  );
}

/** What it changes that reaches nobody else: a quiet line under the drawing, each file a click away. */
function RestLine({ rest, drawn, to }: { rest: Rest[]; drawn: Set<string>; to: To }) {
  const [all, setAll] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  const shown = cut(rest, all);
  const at = shown.find((r) => r.part.key === open);
  // a block named once: by its file, when the drawing has it or when several of its files are here
  const byFile = (r: Rest) => !r.block || drawn.has(r.block.id) || rest.filter((x) => x.block?.id === r.block!.id).length > 1;
  return (
    <footer className="map-rest">
      <div className="map-rest-line">
        <span className="muted">Also changes</span>
        {shown.map((r) => (
          <span key={r.part.key} className="map-also">
            {byFile(r) ? (
              <span className="block-name" title={r.part.path}>
                {r.block ? <BlockMark b={r.block} /> : <FileBraces className="smart-mark map-file" aria-hidden />}
                <span className="mono">{base(r.part.path)}</span>
              </span>
            ) : (
              <BlockName b={r.block!} to={to(r.block!.id)} />
            )}
            <Counts p={r.part} open={open === r.part.key} toggle={() => setOpen(open === r.part.key ? null : r.part.key)} />
          </span>
        ))}
        {rest.length > shown.length && (
          <button type="button" className="map-counts" onClick={() => setAll(true)}>
            {rest.length - shown.length} more
            <ChevronDown size={14} aria-hidden />
          </button>
        )}
      </div>
      {at && (
        <div className="map-tile">
          <div className="map-part-path">
            <Path path={at.part.path} />
          </div>
          <PartBody p={at.part} to={to} />
        </div>
      )}
    </footer>
  );
}

/** Who to ask about a block it may break, and the button that asks them; once one of those who know
 *  it is asked, who it waits for. */
export function Ask({ who, waited, onAsk }: { who: S["UserBrief"][]; waited: Expert[]; onAsk: () => void }) {
  return (
    <div className="map-do">
      <Faces people={waited.length ? waited : who} />
      {waited.length ? (
        <span className="map-wait">
          <Clock3 size={13} aria-hidden />
          Waiting for {waited.map((p) => `@${p.username}`).join(" or ")}
        </span>
      ) : (
        <button type="button" className="btn small" onClick={onAsk}>
          <UserRoundPlus size={13} aria-hidden />
          Ask {who.map((u) => `@${u.username}`).join(", ")} to review
        </button>
      )}
    </div>
  );
}

/** What a merge request does to the blocks of the Smart View, on its page. `said`: the merge box,
 *  right above, says its alerts already. Nothing when its architecture stays as it is. */
export function SmartCard({ ctx, m, said }: { ctx: Ctx; m: S["MrDetail"]; said?: boolean }) {
  const s = useMrSmart(ctx, m);
  const blocks = useMrBlocks(ctx, m.iid).data;
  const co = useMrCodeOwners(ctx, m.iid);
  const act = useMrAct(ctx, m.iid);
  const d = useMemo(() => s && drawing(s), [s]);
  if (!s || !d) return null;
  const asks = asksFor(s, d, offered(blocks, co.data).people.map((u) => u.id));
  return (
    <MapCard
      s={s}
      d={d}
      to={smartTo(ctx, m)}
      said={said}
      ask={(t) => {
        const who = m.can_edit ? (asks.get(t.key) ?? []) : [];
        const waited = waitedFor(s, t.block!);
        if (!who.length && !waited.length) return null;
        return <Ask who={who} waited={waited} onAsk={() => act(() => api.put(`/projects/${ctx.p.id}/merge_requests/${m.iid}`, { reviewer_ids: [...m.reviewers.map((r) => r.id), ...who.map((u) => u.id)] }), "Asked to review")} />;
      }}
    />
  );
}

/** Its blocks in words, then drawn; `ask`, what goes under one it may break (none: who knows it). */
export function MapCard({ s, d, to, said, ask }: { s: MrSmart; d: Drawing; to: To; said?: boolean; ask: (t: Target) => ReactNode }) {
  const all = facts(s);
  if (!all.length) return null;
  const words = said ? all.filter((f) => f.kind !== "break" && f.kind !== "data") : all;
  const link = (
    <Link to={to()} className="map-open">
      <Boxes size={15} aria-hidden />
      Smart View
    </Link>
  );
  return (
    <section className="card map-card" aria-label="Smart View">
      <header className="map-head">
        <h2>
          {words.length
            ? words.map((f) => {
                const { tone, icon: Icon } = FACT[f.kind];
                return (
                  <span key={f.kind} className={`map-fact ${tone}`}>
                    {Icon && <Icon size={17} aria-hidden />}
                    <span>
                      <FactWords f={f} to={to} />
                    </span>
                  </span>
                );
              })
            : link}
        </h2>
        {words.length > 0 && link}
      </header>
      <Body s={s} d={d} to={to} ask={(t) => (s.open && t.block && t.reads?.risk && !t.ok ? ask(t) : null)} />
    </section>
  );
}

function Body({ s, d, to, ask }: { s: MrSmart; d: Drawing; to: To; ask: (t: Target) => ReactNode }) {
  const [all, setAll] = useState(false);
  if (s.error)
    return (
      <p className="map-error">
        Nothing is mapped until it is fixed: <code>{s.error.replace(/^assay\.toml: /, "")}</code>
      </p>
    );
  // what reaches nobody else goes under what does, in a line; by itself, it is the drawing
  const main = d.groups.length + d.alone.length > 0;
  const tiles = d.rest.filter((r) => !main || rewrites(r.part.database));
  const quiet = d.rest.filter((r) => !tiles.includes(r));
  const rows = [
    ...d.groups.map((g) => <GroupRow key={g.key} g={g} to={to} ask={ask} />),
    ...d.alone.map((a) => <AloneTile key={a.key} a={a} to={to} />),
    ...tiles.map((r) => <RestTile key={r.part.key} r={r} to={to} />),
  ];
  const shown = cut(rows, all);
  const drawn = new Set([...d.groups.flatMap((g) => [...g.sources.map((x) => x.key), ...g.targets.flatMap((t) => (t.block ? [t.block.id] : []))]), ...d.alone.map((a) => a.block.id), ...tiles.flatMap((r) => (r.block ? [r.block.id] : []))]);
  return (
    <>
      <div className="map-body">
        {shown}
        {rows.length > shown.length && <More n={rows.length - shown.length} what="change" onClick={() => setAll(true)} />}
      </div>
      {quiet.length > 0 && <RestLine rest={quiet} drawn={drawn} to={to} />}
    </>
  );
}
