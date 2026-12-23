import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { Boxes, ChevronDown, CircleAlert, CircleCheck, CircleMinus, CirclePlus, Clock3, Database, FileBraces, PencilLine, UserRoundPlus, type LucideIcon } from "lucide-react";
import { nameOf, refLink, type S } from "../../api/client";
import { PathCode } from "../../components/ui";
import { BlockFaces, BlockMark, BlockName, Faces, kindAndRole, kindBefore } from "./blockMark";
import { blockTitle, blockTo, type Expert } from "./blocks";
import { NoMap, TYPES_WORD, andList, andSome } from "./mapWords";
import { useAskToReview, useMrBlocks, useMrCodeOwners, useMrSmart } from "./mrQueries";
import { asksFor, facts, mayBreak, offered, rewrites, tied, waitedFor, type Alone, type AtRisk, type Fact, type Group, type MrSmart, type Part, type Rest, type Source, type Target, type WireTone } from "./mrSmart";
import type { Ctx } from "./Project";

// The Smart View on a merge request's page: what it changes on one side, who it reaches on the
// other, drawn as the Smart View draws its blocks, its answer in words on top; and the same words
// for the merge box. What is said is worked out in mrSmart.ts.

/** For what is worked out outside a component: called as one renders, which `useTranslation` renders again. */
const say = i18next.getFixedT(null, "mergeRequests");

/** Where a block is in the Smart View of the merge request; without one, the map it changes. */
export type To = (block?: string) => string;
export const smartTo =
  (ctx: Ctx, m: { iid: number }): To =>
  (block) =>
    blockTo(ctx.web, block, m.iid);

/** This many of a side, or of a list, are shown; past one more, the others on asking. */
const SHOWN = 3;
export const cut = <T,>(list: T[], all: boolean, max = SHOWN) => (all || list.length <= max + 1 ? list : list.slice(0, max));

// ---------------------------------------------------------------- in words

/** How each is told apart, wherever it is said. */
export const FACT: Record<Fact["kind"], { tone: "warn" | "danger" | "ok" | ""; icon?: LucideIcon }> = {
  break: { tone: "warn", icon: CircleAlert },
  data: { tone: "warn", icon: CircleAlert },
  map: { tone: "warn", icon: CircleAlert },
  removes: { tone: "danger", icon: CircleMinus },
  adds: { tone: "ok", icon: CirclePlus },
  renames: { tone: "" },
  becomes: { tone: "" },
  link: { tone: "" },
  changes: { tone: "" },
};

/** A fact in a few words, its blocks named up to `max`, else counted; leading to them (`to`). */
export function FactWords({ f, max = 2, to }: { f: Fact; max?: number; to?: To }) {
  const { t } = useTranslation("mergeRequests");
  const list = (blocks: S["MapBlock"][]) => (
    <>{blocks.length > max ? <span className="map-fact-count">{t("fact.blocks", { count: blocks.length })}</span> : andList(blocks.map((b) => <BlockName key={b.id} b={b} to={to?.(b.id)} />))}</>
  );
  switch (f.kind) {
    case "break":
      return <Trans t={t} i18nKey="fact.break" components={{ w: <span />, blocks: list(f.blocks) }} />;
    case "data":
      return <>{t("fact.data")}</>;
    case "map":
      return <>{t("fact.map")}</>;
    case "removes":
      return <Trans t={t} i18nKey="fact.removes" components={{ w: <span />, blocks: list(f.blocks) }} />;
    case "adds":
      return <Trans t={t} i18nKey="fact.adds" components={{ w: <span />, blocks: list(f.blocks) }} />;
    case "renames":
      return <Trans t={t} i18nKey="fact.renames" components={{ w: <span />, blocks: list(f.blocks) }} />;
    case "becomes":
      return <Trans t={t} i18nKey="fact.becomes" components={{ w: <span />, blocks: list(f.blocks) }} />;
    case "link":
      return <>{list([f.from])} <span>{f.verb}</span> {list([f.to])}</>;
    case "changes":
      return <>{f.words}</>;
  }
}

// ---------------------------------------------------------------- a small diff

type Sign = "del" | "mod" | "add" | "more" | "unread";
/** A line of it; or several of a kind, counted, which open in place (`lines`). */
type Line = { sign: Sign; text: ReactNode; lines?: Line[] };
const SIGN = { del: ["−", "map.removed"], mod: ["~", "map.changed"], add: ["+", "map.added"], more: ["…"], unread: ["?"] } as const satisfies Record<Sign, readonly [mark: string, said?: string]>;

export function Lines({ lines }: { lines: Line[] }) {
  return (
    <ul className="map-diff">
      {lines.map((l, i) => (
        <LineRow key={i} l={l} />
      ))}
    </ul>
  );
}

function LineRow({ l }: { l: Line }) {
  const { t } = useTranslation("mergeRequests");
  const [open, setOpen] = useState(false);
  const [mark, said] = SIGN[l.sign];
  return (
    <>
      <li className={l.sign}>
        <b aria-hidden>{mark}</b>
        <span>
          <span className="visually-hidden">{said && `${t(said)} `}</span>
          {l.lines ? (
            <button type="button" className="map-more" aria-expanded={open} onClick={() => setOpen(!open)}>
              {l.text}
              <ChevronDown size={13} aria-hidden />
            </button>
          ) : (
            l.text
          )}
        </span>
      </li>
      {open && l.lines?.map((x, i) => <LineRow key={i} l={x} />)}
    </>
  );
}

const ELEMENTS = [["field", "fields"], ["value", "values"], ["schema", "schemas"]] as const;

/** What a contract loses or gains: its operations named, three at most; the rest named when there
 *  is little of it, else counted. */
function elements(k: S["MapContractChange"], list: S["MapContractElement"][], more: number, sign: Sign): Line[] {
  const line = (e: S["MapContractElement"]): Line => ({
    sign,
    text: (
      <>
        {e.kind === "schema" && <i>{say(`map.${TYPES_WORD[k.kind]}`)} </i>}
        {/* a nested name breaks after its dots, never inside a field's number; a route after its slashes */}
        {e.kind === "operation" ? <PathCode text={e.name} /> : <PathCode text={(e.schema ? `${e.schema}.${e.name}` : e.name).replace(" = ", "\u00a0=\u00a0")} at="." />}
      </>
    ),
  });
  const ops = list.filter((e) => e.kind === "operation");
  const named = cut(ops, false);
  const others = ops.slice(named.length);
  const out = named.map(line);
  if (others.length) out.push({ sign, text: say("map.operations", { count: others.length }), lines: others.map(line) });
  for (const [kind, many] of ELEMENTS) {
    const of = list.filter((e) => e.kind === kind);
    if (of.length === 1 || (of.length === 2 && !ops.length)) out.push(...of.map(line));
    else if (of.length) out.push({ sign, text: say(`map.${many === "schemas" ? `${TYPES_WORD[k.kind]}s` as const : many}`, { count: of.length }), lines: of.map(line) });
  }
  // more than the server lists
  if (more) out.push({ sign, text: say("map.more", { count: more }) });
  return out;
}

export function contractLines(k: S["MapContractChange"]): Line[] {
  if (k.how !== "changed") return [{ sign: k.how === "removed" ? "del" : "add", text: say("map.whole_file") }];
  return [...elements(k, k.removed, k.more_removed, "del"), ...elements(k, k.added, k.more_added, "add")];
}

/** What a migration does (`db`, `db_many` in the catalog): in the order shown, what goes first. */
const DB: [what: S["MapDbWhat"], sign: Sign][] = [
  ["drop_table", "del"],
  ["delete_rows", "del"],
  ["drop_column", "del"],
  ["drop_view", "del"],
  ["recreate_table", "mod"],
  ["rename_table", "mod"],
  ["rename_column", "mod"],
  ["rename_value", "mod"],
  ["change_column", "mod"],
  ["require_column", "mod"],
  ["change_view", "mod"],
  ["update_rows", "mod"],
  ["create_table", "add"],
  ["create_view", "add"],
  ["add_column", "add"],
  ["add_value", "add"],
  ["insert_rows", "add"],
];

function databaseLines(g: S["MapMigrationsChange"]): Line[] {
  const out: Line[] = [];
  for (const [what, sign] of DB) {
    const of = g.done.filter((d) => d.what === what);
    const lines = of.map((d): Line => ({
      sign,
      text: (
        <Trans
          t={say}
          i18nKey={`db.${what === "change_column" && d.to ? "change_column_to" : what}`}
          values={{ column: d.column }}
          components={{ i: <i />, n: <PathCode text={d.name} at="." />, c: <PathCode text={`${d.name}.${d.column ?? ""}`} at="." />, to: <PathCode text={d.to ?? ""} at="." /> }}
        />
      ),
    }));
    if (of.length <= 2) out.push(...lines);
    else out.push({ sign, text: say(`db_many.${what}`, { count: of.length }), lines });
  }
  if (g.how === "added" && !out.length) out.push({ sign: "add", text: say("map.whole_folder") });
  if (g.more) out.push({ sign: "more", text: say("map.more_changes", { count: g.more }) });
  if (g.unread) out.push({ sign: "unread", text: say("map.unread", { count: g.unread }) });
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
  const { t } = useTranslation("mergeRequests");
  const which = (paths: string[], more: number) => ({
    components: { names: <>{andSome(paths.map((p) => <PathCode key={p} text={p.startsWith(`${g.path}/`) ? p.slice(g.path.length + 1) : p} />), 2, more)}</> },
    count: paths.length + more,
  });
  const edited = which(g.edited, g.more_edited);
  const removed = which(g.removed, g.more_removed);
  return (
    <>
      {g.edited.length > 0 && (
        <Note care>
          <Trans t={t} i18nKey="map.edited" {...edited} />
        </Note>
      )}
      {g.removed.length > 0 && (
        <Note care>
          <Trans t={t} i18nKey="map.dropped" {...removed} />
        </Note>
      )}
    </>
  );
}

export function Note({ care, children }: { care?: boolean; children: ReactNode }) {
  const { t } = useTranslation("mergeRequests");
  return (
    <p className={`map-note${care ? " care" : ""}`}>
      {care ? <CircleAlert size={13} role="img" aria-label={t("map.care")} /> : <PencilLine size={13} aria-hidden />}
      <span>{children}</span>
    </p>
  );
}

/** What changes in a file, and what else is to be known of it. */
export function PartBody({ p, to }: { p: Part; to: To }) {
  const { t } = useTranslation("mergeRequests");
  return (
    <>
      <Lines lines={partLines(p)} />
      {p.along.length > 0 && (
        <Note>
          <Trans t={t} i18nKey="map.along" count={p.along.length} components={{ names: <>{andSome(p.along.map((b) => <BlockName key={b.id} b={b} to={to(b.id)} />), 3)}</> }} />
        </Note>
      )}
      {p.database && <Rewrites g={p.database} />}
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

/** What a tile stands for: a block, or a file of none. */
const Mark = ({ b }: { b?: S["MapBlock"] }) => (b ? <BlockMark b={b} /> : <FileBraces className="smart-mark map-file" aria-hidden />);
function Tag({ state }: { state: "new" | "gone" }) {
  const { t } = useTranslation("mergeRequests");
  return <span className={`smart-mark-tag tone-${state === "new" ? "ok" : "danger"}`}>{t(`map.${state}`)}</span>;
}
export const Path = ({ path }: { path: string }) => (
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
        mark={<Mark b={b} />}
        name={b ? blockTitle(b) : nameOf(parts[0].path)}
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

export function Approved({ by }: { by: string }) {
  const { t } = useTranslation("mergeRequests");
  return (
    <span className="map-fine">
      <CircleCheck size={13} aria-hidden />
      {t("approved_by", { who: `@${by}` })}
    </span>
  );
}

/** A block it reaches: what it has to do with the change, who knows it, and asking them. */
function TargetTile({ x, files, to, ask }: { x: Target; files: number; to: To; ask: ReactNode }) {
  const { t } = useTranslation("mergeRequests");
  if (x.data) {
    const tables = x.data.length > 2 ? t("map.tables", { count: x.data.length }) : andList(x.data.map((n) => <PathCode key={n} text={n} at="." />));
    return (
      <div className={`map-tile${x.ok ? "" : " risk"}`} data-target={x.key}>
        <TileHead mark={<Database className="smart-mark map-data" aria-hidden />} name={<Trans t={t} i18nKey="map.data_in" components={{ tables: <>{tables}</> }} />} sub={x.ok ? <Approved by={x.ok} /> : <span className="map-why">{t("map.no_revert")}</span>} />
      </div>
    );
  }
  const b = x.block!;
  let sub: ReactNode = kindAndRole(b);
  if (x.ok) sub = <Approved by={x.ok} />;
  else if (x.reads) {
    // this file, when there is one; which of them, when there are others beside it
    const n = x.reads.paths.length;
    const how = x.reads.risk ? "still" : "uses";
    const words = n > 1 ? t(`map.${how}_files`, { count: n }) : files > 1 ? t(`map.${how}_file`, { file: nameOf(x.reads.paths[0]) }) : t(`map.${how}_this`);
    sub = x.reads.risk ? <span className="map-why">{words}</span> : words;
  }
  return (
    <div className={`map-tile${x.tone === "warn" ? " risk" : x.state ? ` ${x.state}` : ""}`} data-target={x.key}>
      <TileHead mark={<BlockMark b={b} />} name={blockTitle(b)} to={x.state === "gone" ? undefined : to(b.id)} sub={sub}>
        {x.state && <Tag state={x.state} />}
        {!ask && x.state !== "gone" && <BlockFaces b={b} max={3} />}
      </TileHead>
      {ask}
      {x.state === "new" && b.description && <p className="map-about">{b.description}</p>}
    </div>
  );
}

/** A block on its own: it comes, it goes, or it becomes something else. */
function AloneTile({ a, to }: { a: Alone; to: To }) {
  const { t } = useTranslation("mergeRequests");
  const b = a.block;
  const was = a.before && kindBefore(a.before);
  return (
    <div className={`map-tile${a.state ? ` ${a.state}` : ""}`}>
      <TileHead mark={<BlockMark b={b} />} name={blockTitle(b)} to={a.state === "gone" ? undefined : to(b.id)} sub={a.renamed ? t("map.was_called", { name: a.renamed }) : was ? t("map.was", { now: kindAndRole(b), was }) : kindAndRole(b)}>
        {a.state && <Tag state={a.state} />}
        {a.state !== "gone" && <BlockFaces b={b} max={3} />}
      </TileHead>
      {a.state === "new" && b.description && <p className="map-about">{b.description}</p>}
    </div>
  );
}

/** How much changes in a file shown folded, and what opens it. */
function Counts({ p, open, toggle }: { p: Part; open: boolean; toggle: () => void }) {
  const { t } = useTranslation("mergeRequests");
  const [del, mod, add] = tally(p);
  return (
    <button type="button" className="map-counts" aria-expanded={open} aria-label={t("map.what_changes", { path: p.path })} onClick={toggle}>
      {del > 0 && <b className="del">−{del}</b>}
      {mod > 0 && <b className="mod">~{mod}</b>}
      {add > 0 && <b className="add">+{add}</b>}
      {p.contract && p.contract.how !== "changed" && <span>{p.contract.how === "added" ? t("map.new_file") : t("map.file_removed")}</span>}
      <ChevronDown size={14} aria-hidden />
    </button>
  );
}

/** A file it changes that reaches nobody else, its lines folded unless one needs care. */
function RestTile({ r, to }: { r: Rest; to: To }) {
  const care = rewrites(r.part.database);
  const [open, setOpen] = useState(false);
  const b = r.block;
  return (
    <div className="map-tile">
      <TileHead mark={<Mark b={b} />} name={b ? blockTitle(b) : nameOf(r.part.path)} to={b && to(b.id)} sub={<Path path={r.part.path} />}>
        {r.isNew && <Tag state="new" />}
        {!care && <Counts p={r.part} open={open} toggle={() => setOpen(!open)} />}
      </TileHead>
      {(care || open) && <PartBody p={r.part} to={to} />}
    </div>
  );
}

// ---------------------------------------------------------------- the drawing

function More({ n, what, marks, tone, onClick, ...data }: { n: number; what?: "blocks" | "changes"; marks?: S["MapBlock"][]; tone?: string; onClick: () => void; "data-target"?: string }) {
  const { t } = useTranslation("mergeRequests");
  return (
    <button type="button" className={`map-tile map-others${tone ? ` ${tone}` : ""}`} onClick={onClick} {...data}>
      {marks && marks.length > 0 && (
        <span className="map-marks" aria-hidden>
          {marks.slice(0, 5).map((b) => (
            <BlockMark key={b.id} b={b} />
          ))}
        </span>
      )}
      <b>{t(what ? `map.more_${what}` : "map.more", { count: n })}</b>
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
        {g.sources.length > sources.length && <More n={g.sources.length - sources.length} what="blocks" onClick={() => setAll(true)} />}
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
            <TargetTile x={t} files={files} to={to} ask={ask(t)} />
          </div>
        ))}
        {hidden.length > 0 && (
          <div className="map-end">
            <More
              n={hidden.length}
              what={hidden.every((t) => t.block) ? "blocks" : undefined}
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

/** From a tile's top to the middle of its head, and from a file's to its path's: where wires end. */
const TILE_MID = 26;
const FILE_MID = 13;
/** The head of an arrow that ends there, going right. */
const headRight = (x: number, y: number) => `M${x - 8},${y - 4.5} L${x},${y} L${x - 8},${y + 4.5} z`;
type Drawn = { d: string; tone: WireTone; head?: string };

/** The wires, from what changes to what it reaches: measured on what is laid out, again whenever a
 *  block changes size (a line opened, a font that comes, a window made narrower). */
function Wires({ g }: { g: Group }) {
  const svg = useRef<SVGSVGElement>(null);
  const [paths, setPaths] = useState<Drawn[]>([]);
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
      const next = new Map<string, Drawn>();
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
          const ys = ends.map(({ at }) => at.top - box.top + Math.min(at.height / 2, TILE_MID));
          const one = ends.every((e) => e.tone === ends[0].tone);
          next.set("trunk", { tone: one ? ends[0].tone : "none", d: `M${x},${from.bottom - box.top} V${ys[ys.length - 1] - 8}` });
          ends.forEach(({ tone, at }, i) => {
            const x2 = at.left - box.left - (tone === "warn" ? 2 : 0);
            next.set(`${i}`, { tone, d: `M${x},${ys[i] - 8} Q${x},${ys[i]} ${x + 8},${ys[i]} H${x2}`, head: tone === "warn" ? headRight(x2, ys[i]) : undefined });
          });
        }
      } else {
        for (const w of g.wires) {
          const [a, b] = [part.get(w.part.key), target.get(w.target.key) ?? target.get("more")];
          if (!a || !b) continue;
          const [from, to] = [a.getBoundingClientRect(), b.getBoundingClientRect()];
          const [x1, y1] = [from.right - box.left, from.top - box.top + (a.classList.contains("map-tile") ? TILE_MID : FILE_MID)];
          const [x2, y2] = [to.left - box.left - (w.tone === "warn" ? 2 : 0), to.top - box.top + Math.min(to.height / 2, TILE_MID)];
          // it leaves and arrives level, its bend near what it leaves: its word sits on the rest
          const bend = (x2 - x1) * 0.32;
          const d = Math.abs(y2 - y1) < 1 ? `M${x1},${y1} H${x2}` : `M${x1},${y1} C${x1 + bend * 0.7},${y1} ${x1 + bend * 0.3},${y2} ${x1 + bend},${y2} H${x2}`;
          next.set(`${w.tone} ${d}`, { tone: w.tone, d, head: w.tone === "warn" ? headRight(x2, y2) : undefined });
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
        <g key={`${p.tone} ${p.d}`} className={p.tone}>
          <path className="map-wire" d={p.d} />
          {p.head && <path className="map-wire-head" d={p.head} />}
        </g>
      ))}
    </svg>
  );
}

/** What it changes that reaches nobody else: a quiet line under the drawing, each file a click away. */
function RestLine({ rest, drawn, to }: { rest: Rest[]; drawn: Set<string>; to: To }) {
  const { t } = useTranslation("mergeRequests");
  const [all, setAll] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  const shown = cut(rest, all);
  const at = shown.find((r) => r.part.key === open);
  // a block named once: by its file, when the drawing has it or when several of its files are here
  const byFile = (r: Rest) => !r.block || drawn.has(r.block.id) || rest.filter((x) => x.block?.id === r.block!.id).length > 1;
  return (
    <footer className="map-rest">
      <div className="map-rest-line">
        <span className="muted">{t("map.also")}</span>
        {shown.map((r) => (
          <span key={r.part.key} className="map-also">
            {byFile(r) ? (
              <span className="block-name" title={r.part.path}>
                <Mark b={r.block} />
                <span className="mono">{nameOf(r.part.path)}</span>
              </span>
            ) : (
              <BlockName b={r.block!} to={to(r.block!.id)} />
            )}
            <Counts p={r.part} open={open === r.part.key} toggle={() => setOpen(open === r.part.key ? null : r.part.key)} />
          </span>
        ))}
        {rest.length > shown.length && (
          <button type="button" className="map-counts" onClick={() => setAll(true)}>
            {t("map.more", { count: rest.length - shown.length })}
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

/** What a button that asks people to review says, in the language chosen. */
export const askWords = (who: S["UserBrief"][]) => say("ask", { who: who.map((u) => `@${u.username}`).join(", ") });

/** Who to ask about a block it may break, and the button that asks them; once one of those who know
 *  it is asked, who it waits for. */
export function Ask({ who, waited, onAsk }: { who: S["UserBrief"][]; waited: Expert[]; onAsk: () => void }) {
  const { t } = useTranslation("mergeRequests");
  return (
    <div className="map-do">
      <Faces people={waited.length ? waited : who} />
      {waited.length ? (
        <span className="map-wait">
          <Clock3 size={13} aria-hidden />
          {t("map.waiting", { who: waited.map((p) => `@${p.username}`).join(` ${t("map.or")} `) })}
        </span>
      ) : (
        <button type="button" className="btn small wrap" onClick={onAsk}>
          <UserRoundPlus size={13} aria-hidden />
          {askWords(who)}
        </button>
      )}
    </div>
  );
}

/** What a merge request does to the blocks of the Smart View, on its page. `said`: the merge box,
 *  right above, says its alerts already; `aside`: the details panel shows, with its own way to ask
 *  people. Nothing when its architecture stays as it is. */
export function SmartCard({ ctx, m, said, aside }: { ctx: Ctx; m: S["MrDetail"]; said: boolean; aside: boolean }) {
  const s = useMrSmart(ctx, m);
  const mb = useMrBlocks(ctx, m.iid).data;
  const co = useMrCodeOwners(ctx, m.iid).data;
  const askToReview = useAskToReview(ctx, m);
  if (!s) return null;
  const asks = asksFor(s, aside ? offered(mb, co).people.map((u) => u.id) : []);
  return (
    <MapCard
      s={s}
      to={smartTo(ctx, m)}
      file={refLink(ctx.web, "blob", m.source_branch, "assay.toml")}
      said={said}
      ask={(t) => {
        const who = m.can_edit ? (asks.get(t.key) ?? []) : [];
        const waited = waitedFor(s, t.block);
        return who.length + waited.length > 0 && <Ask who={who} waited={waited} onAsk={() => askToReview(who)} />;
      }}
    />
  );
}

/** Its blocks in words, then drawn; `file`, its assay.toml; `ask`, what goes under one it may break
 *  (none: who knows it). */
export function MapCard({ s, to, file, said, ask }: { s: MrSmart; to: To; file: string; said?: boolean; ask: (t: AtRisk) => ReactNode }) {
  const { t } = useTranslation("mergeRequests");
  const all = facts(s);
  if (!all.length) return null;
  // its alerts come first
  const words = said ? all.slice(s.alerts.length) : all;
  const link = (
    <Link to={to()} className="map-open">
      <Boxes size={15} aria-hidden />
      {t("map.title")}
    </Link>
  );
  return (
    <section className="card map-card" aria-label={t("map.title")}>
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
      {s.error ? (
        <p className="map-error">
          <NoMap why={s.error} file={file} />
        </p>
      ) : (
        <Body s={s} to={to} ask={(t) => mayBreak(t) && ask(t)} />
      )}
    </section>
  );
}

function Body({ s, to, ask }: { s: MrSmart; to: To; ask: (t: Target) => ReactNode }) {
  const [all, setAll] = useState(false);
  // what reaches nobody else goes under what does, in a line; by itself, it is the drawing
  const main = s.groups.length + s.alone.length > 0;
  const tiles = s.rest.filter((r) => !main || rewrites(r.part.database));
  const quiet = s.rest.filter((r) => !tiles.includes(r));
  const rows = [
    ...s.groups.map((g) => <GroupRow key={g.key} g={g} to={to} ask={ask} />),
    ...s.alone.map((a) => <AloneTile key={a.key} a={a} to={to} />),
    ...tiles.map((r) => <RestTile key={r.part.key} r={r} to={to} />),
  ];
  const shown = cut(rows, all);
  const drawn = new Set([...tied(s.groups), ...s.alone.map((a) => a.block.id), ...tiles.flatMap((r) => (r.block ? [r.block.id] : []))]);
  return (
    <>
      <div className="map-body">
        {shown}
        {rows.length > shown.length && <More n={rows.length - shown.length} what="changes" onClick={() => setAll(true)} />}
      </div>
      {quiet.length > 0 && <RestLine rest={quiet} drawn={drawn} to={to} />}
    </>
  );
}
