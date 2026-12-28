import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import { flushSync } from "react-dom";
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { ArrowUp, Boxes, ChevronDown, CircleX, GitBranch, GitCommitHorizontal, Globe, Plus, Tag } from "lucide-react";
import { filesLink, qs, refName, type S } from "../../../api/client";
import { Ring } from "../../../components/decide";
import { span } from "../../../components/numbers";
import { isReady, readinessChecks, readinessScore } from "../../../components/readiness";
import { Avatar, MoreFailed, ShaCopy, UserLink } from "../../../components/ui";
import { ago, clock, dayName, dayTime, listed, moment } from "../../../words";
import { BlockMark, BlockName, madeIn, markOf } from "../blockMark";
import { blockTitle, blockTo, isWhole } from "../blocks";
import { StackChip } from "../MrStack";
import { FileNames, changeLines } from "../mapWords";
import { SignatureBadge } from "../Signatures";
import { StatusIcon, isActive, statusWord } from "../ci/Status";
import { clashAt, geometryOf, isRelease, laneAt, linesOf, type Drawn, type Geometry } from "./lines";
import {
  breaks,
  clashesOf,
  findIn,
  foldsOf,
  healthOf,
  inOrder,
  landings,
  laneOfBranch,
  laneOfMr,
  placesOf,
  rowsOf,
  stackOf,
  subjectOf,
  type Coming,
  type Commit,
  type Health,
  type Lane,
  type Landed,
  type Line,
  type Place,
  type Row,
  type RowOf,
} from "./rows";

type BlockFiles = S["MrBlock"];
/** What the Smart View says of a commit: the blocks it changes, and what it changed to their map, the
 *  last first (a merge may have brought several). */
export type OnMap = { blocks: BlockFiles[]; changes: S["GraphMapChange"][] };

/** One that went in a moment ago, on its way from what is coming to what came. */
export type Landing = {
  /** Their numbers, while their line fills up to the branch. */
  pouring: ReadonlySet<number>;
  /** Then as they were, their rows folding away, while their commits' come in. */
  leaving: Coming[];
};

export type FlowProps = {
  /** The project's address. */
  web: string;
  /** Or a tag, or a commit. */
  branch: string;
  tree: boolean;
  now: number;
  line: Line;
  /** What is coming, in the tree. */
  open?: S["GraphOpen"];
  conflicts?: S["GraphConflict"][];
  landing?: Landing;
  /** What was looked for. */
  search?: string;
  /** The block chosen, by its id and by its name. */
  block?: { id: string; name: string };
  /** What came after the rows: each commit's pipeline, signature and blocks, each open one's blocks. */
  statuses?: ReadonlyMap<string, S["CommitStatus"]>;
  signatures?: ReadonlyMap<string, S["Verification"]>;
  blocks?: ReadonlyMap<string, OnMap>;
  mrBlocks?: ReadonlyMap<number, BlockFiles[]>;
  /** Its blocks would all have the same logo (`sameLogos`): the rows name them. */
  byName?: boolean;
  /** When it was looked at last: the commits say which came since. */
  seen?: { at: number };
  unfolded: ReadonlySet<string>;
  onFold: (row: RowOf<"came">) => void;
  brought?: ReadonlyMap<string, S["CommitInfo"][]>;
  /** What an open merge request opens on in its place (a `Fold`). */
  card?: (m: Coming, closing: boolean) => ReactNode;
  /** Asked for as soon as it may be opened. */
  onAsk?: (iid: number) => void;
  /** Goes on with what is older. */
  older?: ReactNode;
  /** A comparison (`line.against`): the one it goes down to, and the same the other way round. */
  compared?: { name: string; swap: string };
};

const NOTHING = new Map<string, never>();
const NONE: Lane[] = [];
const STILL: Landing = { pouring: new Set(), leaving: [] };

/** A branch's commits, a row each merge request, and in the tree what is coming into it over them: rows
 *  of text, and one drawing behind them (lines.ts). */
export function Flow(props: FlowProps) {
  const { web, branch, tree, now, line, open, conflicts, landing = STILL, search = "", block, statuses = NOTHING, blocks, mrBlocks, seen, unfolded, brought = NOTHING, older } = props;
  const { commits, head, ahead } = line;
  const { t, i18n } = useTranslation("commits");
  const box = useRef<HTMLDivElement>(null);
  const room = useRoom(box);
  const small = room === "small";
  const tight = room !== "wide";
  const looked = !!search || !!block;

  // ---- what is coming
  const [card, setCard] = useState<{ iid: number; closing?: boolean } | null>(null);
  const order = useRef<number[]>([]);
  const lanes = useMemo(() => {
    if (!tree || !open) return NONE;
    const gone = landing.leaving;
    let mrs = inOrder([...open.merge_requests, ...gone]);
    // while one is read, the others keep their places
    if (card) mrs = [...mrs].sort((a, b) => placeIn(order.current, a.iid) - placeIn(order.current, b.iid));
    const all = [...mrs.map((m) => ({ ...laneOfMr(m, mrs), gone: gone.includes(m) })), ...open.branches.map(laneOfBranch)];
    return all.flatMap((l) => {
      // what its blocks are may be still asked: it stays until then
      const its = l.mr ? mrBlocks?.get(l.mr.iid) : blocks?.has(l.commits[0].id) ? l.commits.flatMap((c) => blocks.get(c.id)?.blocks ?? []) : undefined;
      if (block && its && !its.some((b) => b.block.id === block.id)) return [];
      return (search ? findIn(l, search) : l) ?? [];
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps -- its order alone, not what is said in it
  }, [tree, open, landing.leaving, card !== null, search, block?.id, block && mrBlocks, block && blocks]);
  const mrs = lanes.flatMap((l) => (l.mr && !l.gone ? [l.mr] : []));
  useEffect(() => {
    order.current = lanes.flatMap((l) => l.mr?.iid ?? []);
  }, [lanes]);
  const had = useRef<ReadonlyMap<string, Place>>(new Map());
  const places = useMemo(() => (had.current = placesOf(lanes, had.current)), [lanes]);
  const clashes = useMemo(() => clashesOf(conflicts ?? [], lanes.flatMap((l) => (l.mr && !l.gone ? l.mr.iid : [])).reverse()), [conflicts, lanes]);

  // ---- what came
  const seenAt = seen && !search ? commits.findIndex((c) => c.unseen === false) : -1;
  const liveAt = first(commits, (c) => !!c.in_production) ?? (ahead?.environment && line.whole && looked ? commits.length : -1);
  const landed = useMemo(() => landings(line, [commits[seenAt]?.id, commits[liveAt]?.id], now), [line, commits, seenAt, liveAt, now]);
  const health = useMemo(() => healthOf(landed, statuses, line.whole, looked), [landed, statuses, line.whole, looked]);
  const rows = useMemo(
    () =>
      rowsOf({
        tree,
        landed,
        whole: line.whole,
        lanes,
        clashes,
        more: tree && open ? open.total - open.merge_requests.length : 0,
        seen: seenAt > 0 ? commits[seenAt].id : undefined,
        live: liveAt > 0 ? (commits[liveAt]?.id ?? "under") : undefined,
        unfolded,
        brought,
        now,
        foot: line.foot,
      }),
    [tree, landed, line.whole, line.foot, lanes, clashes, open, commits, seenAt, liveAt, unfolded, brought, now],
  );
  const extras = useExtras(useMemo(() => extrasOf(rows, props, health), [rows, health, statuses, props.signatures, blocks, mrBlocks, block?.id, line]));

  // ---- what is pointed at
  const [over, setOver] = useState<string>();
  const lit = card ? `!${card.iid}` : landing.pouring.size ? undefined : lanes.some((l) => l.id === over && !l.gone) ? over : undefined;
  const point = (e: { target: EventTarget }) => setOver((e.target as Element).closest<HTMLElement>("[data-lane]")?.dataset.lane);
  const toggle = useCallback((iid: number) => setCard((c) => (c?.iid === iid && !c.closing ? { iid, closing: true } : { iid })), []);
  useEffect(() => {
    if (!card?.closing) return;
    const timer = window.setTimeout(() => setCard(null), FOLD_MS);
    return () => window.clearTimeout(timer);
  }, [card]);
  // the one that was open went in, or out
  const gone = !!card && !card.closing && (!mrs.some((m) => m.iid === card.iid) || landing.pouring.has(card.iid));
  useEffect(() => {
    if (gone) setCard((c) => c && { ...c, closing: true });
  }, [gone]);

  const geometry = useMemo(() => geometryOf(tree, small, Math.max(0, ...[...places.values()].map((p) => p.at + 1))), [tree, small, places]);
  const against = props.compared && line.against;
  const common = { web, branch: shortName(branch), tree, small, tight, now, compared: !!against, byName: props.byName };
  const chip = <Chip web={web} name={branch} branch={line.branch} commit={head} />;
  const holds = rows.some((r) => r.kind === "came" && foldsOf(r) > 0);
  const at = (r: Row) => {
    const extra = extras.get(r.key);
    switch (r.kind) {
      case "more":
        return <More key={r.key} to={`${web}/-/merge_requests${qs({ search })}`} count={r.count} />;
      case "next": {
        const opened = card?.iid === r.mr.iid && !r.lane.gone;
        const place = places.get(r.key);
        return (
          <Next
            key={r.key}
            {...common}
            row={r}
            tone={place?.tone ?? 1}
            extra={extra}
            stack={stackOf(r.mr, open!.merge_requests)}
            shown={opened && !card?.closing}
            onToggle={toggle}
            onAsk={props.onAsk}
          >
            {opened && (props.card?.(r.mr, !!card?.closing) ?? <></>)}
          </Next>
        );
      }
      case "clash":
        return <ClashRow key={r.key} row={r} geometry={geometry} />;
      case "none":
        return (
          <div key={r.key} className="flow-row flow-none" data-row={r.key}>
            {!search ? (block ? t("coming.none_in", { block: block.name }) : t("coming.none")) : rows[0].kind === "more" ? t("coming.none_of", { search, count: open!.merge_requests.length }) : t("coming.none_found", { search })}
          </div>
        );
      case "now": {
        const here = <Environments web={web} of={line.environments.filter((e) => e.commit === head && e.id !== ahead?.environment?.id)} most={small ? 3 : 2} />;
        return (
          <div key={r.key} className={`flow-row flow-now${small && against ? " under" : ""}`} data-row={r.key}>
            {tree ? <span className="flow-clock">{clock(now)}</span> : chip}
            <Says {...props}>{tight && here}</Says>
            {!tight && <span className="flow-envs">{here}</span>}
          </div>
        );
      }
      case "day":
        return (
          <h3 key={r.key} className="flow-row flow-day" data-row={r.key}>
            <span className="flow-at">{capital(dayName(r.day, now))}</span>
          </h3>
        );
      case "seen":
        return (
          <div key={r.key} className="flow-row flow-mark seen" data-row={r.key}>
            <span className="flow-says">
              <Trans t={t} i18nKey={small ? "mark.new" : "mark.seen"} count={seenAt} values={{ branch: block?.name ?? branch, when: dayTime(seen!.at, now) }} components={{ b: <strong /> }} />
            </span>
          </div>
        );
      case "live": {
        const e = ahead?.environment;
        return (
          e && (
            <div key={r.key} className="flow-row flow-mark" data-row={r.key}>
              <span className="flow-says">
                <Trans t={t} i18nKey="mark.live" values={{ when: dayTime(Date.parse(e.deployed_at), now) }} components={{ b: <strong /> }} />
              </span>
              {!small && (
                <span className="flow-envs">
                  <Environments web={web} of={[e]} />
                </span>
              )}
            </div>
          )
        );
      }
      case "push":
        return <Pushed key={r.key} {...common} row={r} at={laneAt(places.get(r.push.lane.id), geometry)} tone={places.get(r.push.lane.id)?.tone ?? 1} own={lit === r.push.lane.id} />;
      case "came":
        return <Came key={r.key} {...common} row={r} extra={extra} fresh={landing.leaving.some((m) => m.iid === r.its[0].mr?.iid)} onFold={props.onFold} />;
      case "sub":
        return <Sub key={r.key} {...common} row={r} extra={extra} />;
      case "base":
        return (
          against && (
            <div key={r.key} className="flow-row flow-now" data-row={r.key}>
              <Chip web={web} name={props.compared!.name} branch={against.branch} commit={against.commit} />
              <span className="flow-says">{ago(against.base_at!)}</span>
            </div>
          )
        );
      case "split":
        return (
          against && (
            <div key={r.key} className="flow-row flow-split" data-row={r.key}>
              <span className="flow-text">{t("against.split", { one: shortName(branch), other: shortName(props.compared!.name) })}</span>
              {!small && (
                <span className="flow-sha">
                  <ShaCopy sha={against.base!} to={commitLink(web, against.base!)} />
                </span>
              )}
            </div>
          )
        );
    }
  };
  return (
    <div
      className={["flow", tree ? "tree" : "flat", room, holds && "holds", older && "more", card ? "focus" : lit && "hot"].filter(Boolean).join(" ")}
      style={{ "--x0": `${geometry.x0}px`, "--tx": `${geometry.text}px` } as CSSProperties}
    >
      <div className="flow-rows" ref={box} onPointerOver={tree ? point : undefined} onPointerLeave={() => setOver(undefined)} onFocus={tree ? point : undefined} onBlur={() => setOver(undefined)}>
        <Lines rows={rows} lanes={lanes} places={places} geometry={geometry} health={health} tree={tree} whole={line.whole} looked={looked} compared={!!against} pouring={landing.pouring} lit={lit} />
        {tree && (
          <div className="flow-head">
            {chip}
            <h2>
              {t("coming.title")} {open && <span className="section-count">{((looked ? mrs.length : open.total) || "").toLocaleString(i18n.language)}</span>}
            </h2>
          </div>
        )}
        {rows.map(at)}
      </div>
      {older && <div className="flow-older">{older}</div>}
    </div>
  );
}

/** Under the last of its commits, those before. */
export function Older({ q }: { q: Parameters<typeof MoreFailed>[0]["q"] & { isFetchingNextPage: boolean; fetchNextPage: () => unknown } }) {
  const { t } = useTranslation(["commits", "common"]);
  return (
    <>
      <MoreFailed q={q} />
      <button type="button" className="btn small" disabled={q.isFetchingNextPage} onClick={() => void q.fetchNextPage()}>
        {q.isFetchingNextPage ? t("common:loading") : t("older")}
      </button>
    </>
  );
}

const first = <T,>(list: T[], is: (x: T) => boolean) => {
  const i = list.findIndex(is);
  return i < 0 ? undefined : i;
};
const placeIn = (order: number[], iid: number) => (order.includes(iid) ? order.indexOf(iid) : order.length);
/** The page says it whole: in a row, what matters is what it did. */
const shortName = (ref: string) => {
  const name = refName(ref);
  return name.length > 24 ? `${name.slice(0, 23)}…` : name;
};
const capital = (s: string) => s[0].toUpperCase() + s.slice(1);
/** The end of `fold` in styles.css. */
const FOLD_MS = 165;

/** How much room the rows have: little, and a row takes several lines, the branch close to the edge; not
 *  enough for all that may stand beside a title, and what matters least leaves it whole. */
const roomOf = (width: number) => (width < 700 ? "small" : width < 900 ? "tight" : "wide");

/** The one measure the styles and the drawing go by. */
function useRoom(box: RefObject<HTMLElement | null>) {
  const [room, setRoom] = useState(() => roomOf(window.innerWidth));
  useLayoutEffect(() => {
    const el = box.current!;
    const measure = () => setRoom(roomOf(el.clientWidth));
    measure();
    const eye = new ResizeObserver(measure);
    eye.observe(el);
    return () => eye.disconnect();
  }, [box]);
  return room;
}

/** A branch, a tag or a commit on its line: to its files. */
function Chip({ web, name, branch, commit }: { web: string; name: string; branch: boolean; commit: string }) {
  const Kind = branch ? GitBranch : commit.startsWith(name) ? GitCommitHorizontal : Tag;
  return (
    <span className="flow-chip">
      <Link className="ref-chip" to={filesLink(web, name)} title={name}>
        <Kind size={12} aria-hidden /> <span className="ellipsis">{refName(name)}</span>
      </Link>
    </span>
  );
}

// ------------------------------------------------------------------ the drawing

type Where = { tops: ReadonlyMap<string, number>; height: number };

/** The branch and those coming into it, behind the rows: where each one is, is measured, again as any of
 *  them changes height. Alone in doing so: the rows are not drawn again for it. */
const Lines = memo(function Lines({
  lit,
  ...drawn
}: {
  rows: Row[];
  lanes: Lane[];
  places: ReadonlyMap<string, Place>;
  geometry: Geometry;
  health: Health;
  tree: boolean;
  whole: boolean;
  looked: boolean;
  compared: boolean;
  pouring: ReadonlySet<number>;
  lit?: string;
}) {
  const svg = useRef<SVGSVGElement>(null);
  const [where, setWhere] = useState<Where>();
  const { rows, geometry, places, pouring } = drawn;
  useLayoutEffect(() => {
    const box = svg.current!.parentElement!;
    let last = "";
    const measure = (set: (w: Where) => void) => {
      const all = [...box.querySelectorAll<HTMLElement>("[data-row]")];
      const tops = new Map(all.map((el) => [el.dataset.row!, el.offsetTop]));
      const is = `${box.offsetHeight} ${[...tops.values()].join()}`;
      if (is !== last) set({ tops, height: box.offsetHeight });
      last = is;
    };
    measure(setWhere);
    // in the frame the rows move in, not in the next one
    const eye = new ResizeObserver(() => measure((w) => flushSync(() => setWhere(w))));
    eye.observe(box);
    for (const el of box.querySelectorAll("[data-row]")) eye.observe(el);
    return () => eye.disconnect();
  }, [rows, geometry.small]);
  const ids = useMemo(() => new Set([...pouring].map((iid) => `!${iid}`)), [pouring]);
  // a row that has just come has no place yet: the drawing waits for it, a moment before it shows
  if (!where || rows.some((r) => !where.tops.has(r.key))) return <svg ref={svg} className="flow-lines" aria-hidden="true" />;
  const d: Drawn = linesOf({ ...drawn, ...where, pouring: ids });
  const cls = (id: string) => `flow-lane branch-${places.get(id)?.tone ?? 1}${id === lit ? " lit" : ""}${ids.has(id) ? " go" : ""}`;
  return (
    <svg ref={svg} className="flow-lines" aria-hidden="true">
      <path className="soon" d={d.soon} />
      {d.lanes.map((l) => (
        <g key={l.id} className={cls(l.id)}>
          <path className="link" d={l.link} />
        </g>
      ))}
      {d.lanes.map((l) => (
        <g key={l.id} className={cls(l.id)}>
          <path className="cut" d={l.cut} />
          <path className="dash" d={l.dash} />
          <path className="live" d={l.live} />
        </g>
      ))}
      <path className="old" d={d.old} />
      <path className="trunk" d={d.trunk} />
      <path className="red" d={d.red} />
      <path className="twig" d={d.twig} />
      <path className="twig apart" d={d.apart} />
      <path className="buds" d={d.buds} />
      <path className="dots was" d={d.was} />
      <path className="dots" d={d.dots} />
      <path className="dots sick" d={d.sick} />
      {d.turning.map((c) => (
        <circle key={c.y} className="turning spin" cx={c.x} cy={c.y} r={c.r + 3} pathLength={1} />
      ))}
      <path className="clash" d={d.clash} />
      {d.lanes.map((l) => (
        <g key={l.id} className={cls(l.id)}>
          <path className="pour" pathLength={1} d={l.pour} />
          <path className="node" d={l.node} />
          <path className="end" d={l.end} />
        </g>
      ))}
    </svg>
  );
});

// ------------------------------------------------------------------ what a row says besides

/** What a row says that came after it, or that only some have. */
type Extra = {
  /** Its pipeline, when it runs or failed. */
  ci?: S["RefStatus"];
  /** It broke the branch, and for how long (`undefined`: it still is). */
  broke?: { secs?: number; by: S["RefStatus"] };
  /** Whose signature does not hold. */
  unsure?: S["Verification"];
  blocks?: BlockFiles[];
  /** What it changed to the map itself, the last first. */
  map?: OnMap["changes"];
  environments?: S["GraphEnvironment"][];
};

function extrasOf(rows: Row[], { statuses, signatures, blocks, mrBlocks, block, line }: FlowProps, health: Health): ReadonlyMap<string, Extra> {
  // where the branch is at, and what production has, are said by the rows of their own
  const elsewhere = line.environments.filter((e) => e.commit !== line.head && e.id !== line.ahead?.environment?.id);
  const of = (commits: { id: string }[], alone: boolean): Extra => {
    const by = commits.find((c) => health.broke.has(c.id));
    const broken = by && statuses?.get(by.id)?.on_ref;
    const secs = by && health.broke.get(by.id);
    // the branch's own; where a push to it started none, whatever ran for that commit
    const status = alone ? statuses?.get(commits[0].id) : undefined;
    const ci = status?.on_ref ?? status;
    return {
      broke: broken ? { secs: secs === undefined ? undefined : secs / 1000, by: broken } : undefined,
      ci: ci && ci !== broken && (ci.status === "failed" || isActive(ci.status)) ? ci : undefined,
      unsure: commits.map((c) => signatures?.get(c.id)).find((v) => v && v.verification_status !== "verified"),
      map: commits.flatMap((c) => blocks?.get(c.id)?.changes ?? []),
      environments: elsewhere.filter((e) => commits.some((c) => c.id === e.commit)),
    };
  };
  // the whole repository is no news: every change is in it; one chosen, every row would name it
  const named = (its: BlockFiles[] | undefined) => (block ? undefined : its?.filter((b) => !isWhole(b.block)));
  return new Map(
    rows.map((r): [string, Extra] => {
      if (r.kind === "next") return [r.key, { blocks: named(mrBlocks?.get(r.mr.iid)) }];
      if (r.kind === "came") {
        const commits = r.its.flatMap((l) => l.commits);
        // unfolded, each of its rows says its own
        const own = of(commits, r.as === "one");
        const theirs = r.open && commits.length > 1 && { broke: undefined, ci: undefined };
        return [r.key, { ...own, ...theirs, blocks: named(together(commits.flatMap((c) => blocks?.get(c.id)?.blocks ?? []))) }];
      }
      if (r.kind === "sub" && !r.beside) return [r.key, of(r.landed ? r.landed.commits : r.commit ? [r.commit] : [], true)];
      return [r.key, {}];
    }),
  );
}

/** The same as before for a row that has nothing new: it is not drawn again for what comes to the others. */
function useExtras(now: ReadonlyMap<string, Extra>): ReadonlyMap<string, Extra> {
  const had = useRef(now);
  return useMemo(() => {
    const kept = [...now].map(([key, is]): [string, Extra] => {
      const was = had.current.get(key);
      return [key, was && isSame(was, is) ? was : is];
    });
    return (had.current = new Map(kept));
  }, [now]);
}
function isSame(a: Extra, b: Extra) {
  const list = <T,>(x: T[] = [], y: T[] = [], is: (x: T, y: T) => boolean = Object.is) => x.length === y.length && x.every((v, i) => is(v, y[i]));
  return a.ci === b.ci && a.unsure === b.unsure && a.broke?.by === b.broke?.by && a.broke?.secs === b.broke?.secs && list(a.environments, b.environments) && list(a.map, b.map) && list(a.blocks, b.blocks, (x, y) => x.block === y.block && x.files === y.files);
}

/** The blocks several commits change, the most changed first. */
function together(all: BlockFiles[]): BlockFiles[] {
  const sum = new Map<string, BlockFiles>();
  for (const b of all) sum.set(b.block.id, { block: b.block, files: b.files + (sum.get(b.block.id)?.files ?? 0) });
  return [...sum.values()].sort((a, b) => b.files - a.files);
}

/** The environments a commit is on: the first ones, and how many more. */
function Environments({ web, of = [], most = 1 }: { web: string; of?: S["GraphEnvironment"][]; most?: number }) {
  return (
    <>
      {of.slice(0, most).map((e) => (
        <Link key={e.id} className="pill flow-env" to={`${web}/-/environments/${e.id}`} title={`${e.name} · ${moment(e.deployed_at)}`}>
          <Globe size={12} aria-hidden /> <span className="ellipsis">{e.name}</span>
        </Link>
      ))}
      <Others of={of.slice(most).map((e) => e.name)} />
    </>
  );
}

/** A commit's releases: the last one made, and how many more. */
function Releases({ web, of }: { web: string; of: S["GraphRelease"][] }) {
  const [last, ...others] = [...of].sort((a, b) => b.released_at.localeCompare(a.released_at));
  if (!last) return null;
  return (
    <>
      <Link className="ref-chip" to={`${web}/-/releases/${encodeURIComponent(last.tag)}`} title={last.name}>
        <span className="ellipsis">{last.tag}</span>
      </Link>
      <Others of={others.map((r) => r.tag)} />
    </>
  );
}

/** How many more there are, their names in its tip. */
const Others = ({ of }: { of: string[] }) =>
  of.length > 0 && (
    <span className="more-count" title={listed(of)}>
      +{of.length}
    </span>
  );

/** What it changes, at a glance: the logo of each technology its blocks are made with, the most changed
 *  first, those blocks in its tip. */
function Touches({ of, byName, to }: { of: BlockFiles[]; byName?: boolean; to?: (id: string) => string }) {
  const { t } = useTranslation(["commits", "blocks"]);
  if (byName) return <Block of={of} to={to} />;
  const by = new Map<string, BlockFiles[]>();
  for (const b of of) by.set(markOf(b.block), [...(by.get(markOf(b.block)) ?? []), b]);
  const files = (its: BlockFiles[]) => its.reduce((n, b) => n + b.files, 0);
  const marks = [...by].sort(([, a], [, b]) => files(b) - files(a));
  return (
    <span className="flow-logos">
      {marks.slice(0, LOGOS).map(([key, its]) => {
        const says = t("blocks.in", { what: madeIn(its[0].block), blocks: listed(its.map((b) => blockTitle(b.block))) });
        return (
          <span key={key} role="img" aria-label={says} title={says}>
            <BlockMark b={its[0].block} />
          </span>
        );
      })}
      <Others of={marks.slice(LOGOS).flatMap(([, its]) => its.map((b) => blockTitle(b.block)))} />
    </span>
  );
}
/** More than this many say no more at a glance. */
const LOGOS = 4;

/** The one block a row names, the most changed; the others in its tip. It chooses it, as a label does in a
 *  list; from a comparison, which has no such choice, it leads `to` it. */
function Block({ of, to = withBlock }: { of: BlockFiles[]; to?: (id: string) => string }) {
  const { t } = useTranslation("commits");
  const [top, ...others] = of;
  return (
    <Link className="flow-block" to={to(top.block.id)} title={others.length ? t("blocks.tip", { blocks: listed(of.map((b) => blockTitle(b.block))) }) : undefined}>
      <BlockName b={top.block} />
      {others.length > 0 && <span className="more-count">+{others.length}</span>}
    </Link>
  );
}
/** The page as it is, on this block. */
const withBlock = (id: string) => {
  const params = new URLSearchParams(window.location.search);
  params.set("block", id);
  return `?${params}`;
};

/** The lines of a tip, at most. */
const TOLD = 6;

/** It changed the map itself, not only what is in its blocks: its tip says what came, went or was renamed,
 *  and it leads to the map as it was then, after the last of its changes when it has several. A finger has
 *  no tip: `said`, the page it leads to is named beside it, where the facts' line has the room. */
function OnTheMap({ web, of, said }: { web: string; of: OnMap["changes"]; said?: boolean }) {
  const { t } = useTranslation(["commits", "smartView"]);
  const lines = of.flatMap((c) => changeLines(c.changes, (id) => c.names[id] ?? id));
  const more = lines.length > TOLD ? [t("smartView:history.more", { count: lines.length - TOLD + 1 })] : [];
  const tip = [t("row.map"), ...lines.slice(0, TOLD - more.length), ...more].join("\n");
  const link = (
    <Link className="flow-map" to={`${web}/-/smart_view${qs({ history: of[0].chapter })}`} title={tip}>
      <Boxes size={14} aria-hidden />
      {said && <span>{t("smartView:title")}</span>}
    </Link>
  );
  return said ? <span className="flow-spare">{link}</span> : link;
}

/** Breaking, broken, unsure: what makes a row stand out, after its title. */
function Marks({ row, web, branch, breaking, extra }: { row?: RowOf<"came">; web: string; branch: string; breaking: number; extra?: Extra }) {
  const { t } = useTranslation(["commits", "common"]);
  const { broke, ci, unsure } = extra ?? {};
  return (
    <>
      {breaking > 0 && (
        <span className="pill" title={t("common:changes.breaking_tip")}>
          {row && row.as !== "one" ? t("common:changes.breaking_n", { count: breaking }) : t("common:changes.breaking")}
        </span>
      )}
      {broke && (
        <Link className="pill ill" to={`${web}/-/pipelines/${broke.by.pipeline_iid}`} title={t("pipeline", { iid: broke.by.pipeline_iid, status: statusWord("failed") })}>
          <CircleX size={12} aria-hidden /> {broke.secs === undefined ? t("row.broke", { branch }) : t("row.broke_for", { branch, time: span(broke.secs) })}
        </Link>
      )}
      {ci && (
        <Link className="flow-ci" to={`${web}/-/pipelines/${ci.pipeline_iid}`} title={t("pipeline", { iid: ci.pipeline_iid, status: statusWord(ci.status) })}>
          <StatusIcon status={ci.status} size={15} />
        </Link>
      )}
      <SignatureBadge v={unsure} />
    </>
  );
}

type Person = { name: string; username?: string | null };
const personOf = (l: Landed): Person => (l.mr ? { name: l.mr.author_name ?? l.mr.author_username ?? "ghost", username: l.mr.author_username } : gitPerson(l.commits[0]));
const gitPerson = (c: Commit): Person => ({ name: c.author.name || (c.author.username ?? ""), username: c.author.username });
const Who = ({ p }: { p: Person }) => (p.username ? <UserLink username={p.username}>{p.name}</UserLink> : <span className="user-link">{p.name}</span>);
/** Who made what a row stands for: the first three by name. */
const People = ({ all }: { all: Person[] }) => (
  <span className="user-link" title={all.length > 3 ? listed(all.map((p) => p.name)) : undefined}>
    <bdi>{all.slice(0, 3).map((p) => p.name).join(", ")}</bdi>
    {all.length > 3 && ` +${all.length - 3}`}
  </span>
);
const Face = ({ p, className }: { p: Person; className?: string }) => <Avatar name={p.name} username={p.username} title={p.name} className={className} />;

const commitLink = (web: string, sha: string) => `${web}/-/commit/${sha}`;
const mrLink = (web: string, iid: number) => `${web}/-/merge_requests/${iid}`;
const landedLink = (web: string, l: Landed) => (l.mr ? mrLink(web, l.mr.iid) : commitLink(web, l.commits[0].id));

// ------------------------------------------------------------------ the rows

type Common = { web: string; branch: string; tree: boolean; small: boolean; tight: boolean; now: number; compared: boolean; byName?: boolean };

/** When it was, left of the branch. */
function At({ when }: { when?: number }) {
  useTranslation();
  if (when === undefined) return null;
  return (
    <time className="flow-at" dateTime={new Date(when).toISOString()} title={moment(new Date(when).toISOString())}>
      {clock(when)}
    </time>
  );
}

/** The same among its facts, where there is no room left of the branch. */
function Moment({ at }: { at: number }) {
  useTranslation();
  return <span title={moment(new Date(at).toISOString())}>{clock(at)}</span>;
}

/** What a row holds, and the button that unfolds it: its commits, on the branch or beside it, or the
 *  updates it stands for. */
function Folder({ row, onFold }: { row: RowOf<"came">; onFold: (row: RowOf<"came">) => void }) {
  const { t } = useTranslation("commits");
  return (
    <button type="button" className="btn small flow-fold" aria-expanded={row.open} onClick={() => onFold(row)}>
      {t(row.as === "updates" ? "row.updates" : row.its[0].mr?.commits_count ? "row.squashed" : "row.commits", { count: foldsOf(row) })}
      <ChevronDown size={12} aria-hidden />
    </button>
  );
}

/** "!301"; of several, "!315 !310 !312 +4". */
const numbersOf = (its: Landed[]) => its.slice(0, its.length > 5 ? 3 : 5).flatMap((l) => (l.mr ? `!${l.mr.iid}` : [])).join(" ") + (its.length > 5 ? ` +${its.length - 3}` : "");

/** What came to the branch: a merge request, a commit pushed to it, or several updates on one row. What it
 *  is, then who, then what it touches; what it holds is unfolded from the same place on every row. */
const Came = memo(function Came({ web, branch, tree, small, tight, compared, byName, row, extra, fresh, onFold }: Common & { row: RowOf<"came">; extra?: Extra; fresh: boolean; onFold: (row: RowOf<"came">) => void }) {
  const { t } = useTranslation(["commits", "common"]);
  const [one] = row.its;
  const alone = row.as === "one";
  const people = [...new Map(row.its.map(personOf).map((p) => [p.username ?? p.name, p])).values()];
  const breaking = row.its.filter(breaks).length;
  const title = alone ? (one.mr?.title ?? subjectOf(one.commits[0])) : t("row.dependencies");
  const marks = <Marks row={row} web={web} branch={branch} breaking={breaking} extra={extra} />;
  const facts = tree || small;
  const sha = one.commits[0].id;
  const numbers = numbersOf(row.its);
  // none of these is mounted while it has nothing to show: most rows of a long page have nothing
  const touches = !!extra?.blocks?.length && <Touches of={extra.blocks} byName={byName} to={compared ? (id: string) => blockTo(web, id) : undefined} />;
  const onTheMap = !!extra?.map?.length && <OnTheMap web={web} of={extra.map} said={small} />;
  const holds = <span className="flow-holds">{foldsOf(row) > 0 && <Folder row={row} onFold={onFold} />}</span>;
  return (
    <div className={`flow-row flow-came${alone ? " leads" : ""}${fresh && alone ? " fresh" : ""}`} data-row={row.key}>
      {!small && <At when={row.when} />}
      {isRelease(row) && (
        <span className="flow-tag" aria-hidden="true">
          <Tag size={13} />
        </span>
      )}
      {!facts && (
        <>
          <span className="flow-face" aria-hidden="true">
            <Face p={people[0]} />
          </span>
          <span className="visually-hidden">{listed(people.map((p) => p.name))}</span>
        </>
      )}
      <div className="flow-text">
        <div className="flow-title">
          <Releases web={web} of={one.releases} />
          {alone ? (
            <Link className="flow-name" to={landedLink(web, one)}>
              <span>{title}</span>
            </Link>
          ) : (
            <span className="flow-name">{title}</span>
          )}
          {!facts && numbers && <span className="flow-num">{numbers}</span>}
          {!small && marks}
          {!small && <Environments web={web} of={extra?.environments} />}
          {!small && onTheMap}
        </div>
        {facts && (
          <div className="flow-foot">
            <div className="row-meta">
              {numbers && <span>{numbers}</span>}
              {people.length === 1 ? <Who p={people[0]} /> : <People all={people} />}
              {!small && touches && <span>{touches}</span>}
              {small && <Moment at={row.at} />}
              {small && marks}
              {small && <Environments web={web} of={extra?.environments} />}
              {small && onTheMap}
            </div>
            {small && holds}
          </div>
        )}
      </div>
      {!facts && !tight && <span className={`flow-where${byName ? " named" : ""}`}>{touches}</span>}
      {!small && holds}
      {!facts && <span className="flow-sha">{alone && <ShaCopy sha={sha} to={commitLink(web, sha)} />}</span>}
    </div>
  );
});

/** One of those a row stands for. */
const Sub = memo(function Sub({ web, branch, small, row, extra }: Common & { row: RowOf<"sub">; extra?: Extra }) {
  const { t } = useTranslation("commits");
  const { landed, commit, rest, squashed } = row;
  const id = landed?.commits[0].id ?? commit?.id;
  return (
    <div className="flow-row flow-sub" data-row={row.key}>
      {!small && landed && <At when={landed.at} />}
      <div className="flow-text">
        <div className="flow-title">
          {landed?.mr && <span className="flow-num">!{landed.mr.iid}</span>}
          {rest && squashed ? (
            <Link to={`${mrLink(web, squashed)}/commits`}>{t("row.rest", { count: rest })}</Link>
          ) : rest ? (
            <span>{t("row.rest", { count: rest })}</span>
          ) : (
            <Link className="flow-name" to={landed ? landedLink(web, landed) : commitLink(web, commit!.id)}>
              {landed ? (landed.mr?.title ?? subjectOf(landed.commits[0])) : subjectOf(commit!)}
            </Link>
          )}
          <Marks web={web} branch={branch} breaking={Number(landed ? breaks(landed) : !!commit?.breaking)} extra={extra} />
          {!small && !!extra?.map?.length && <OnTheMap web={web} of={extra.map} />}
        </div>
      </div>
      {!small && id && (
        <Link className="sha" to={commitLink(web, id)}>
          {id.slice(0, 8)}
        </Link>
      )}
    </div>
  );
});

/** What was pushed to an open branch: whoever did it stands on its line. */
const Pushed = memo(function Pushed({ web, small, tight, row, at, tone, own }: Common & { row: RowOf<"push">; at: number; tone: number; own: boolean }) {
  const { t } = useTranslation("commits");
  const { lane, commits, opened } = row.push;
  const p = gitPerson(commits[0]);
  const verb = opened ? t("row.opened") : t("row.pushed_to");
  const Verb = opened ? Plus : ArrowUp;
  return (
    <div className={`flow-row flow-push leads branch-${tone}${own ? " own" : ""}${lane.gone ? " gone" : ""}`} data-row={row.key} data-lane={lane.id}>
      {!small && <At when={row.when} />}
      <span className="flow-spot" style={{ left: at }} aria-hidden="true">
        <Face p={p} />
      </span>
      <div className="flow-text">
        <div className="flow-title">
          <Link className="flow-name" to={commitLink(web, commits[0].id)}>
            <span>{subjectOf(commits[0])}</span>
          </Link>
        </div>
        <div className="row-meta">
          <Branch lane={lane} short={tight} />
          <Who p={p} />
          <span>{t("row.commits", { count: commits.length })}</span>
          {small && <Moment at={row.push.at} />}
        </div>
      </div>
      {!small && (
        <span className="flow-verb">
          <Verb size={14} aria-hidden /> {verb}
        </span>
      )}
    </div>
  );
});

/** An open branch, in its tone: its name, or its merge request's number where there is no room for it. */
const Branch = ({ lane, short }: { lane: Lane; short: boolean }) => (
  <span className="flow-branch" title={lane.name}>
    {short && lane.mr ? `!${lane.mr.iid}` : lane.name}
  </span>
);

const More = ({ to, count }: { to: string; count: number }) => {
  const { t } = useTranslation("commits");
  return (
    <div className="flow-row flow-rest" data-row="more">
      <Link to={to}>{t("coming.more", { count })}</Link>
    </div>
  );
};

/** A merge request that is coming: how far it is from getting in, and Review, which opens it in its place. */
const Next = memo(function Next({
  web,
  branch,
  small,
  tight,
  byName,
  row,
  tone,
  extra,
  stack,
  shown,
  onToggle,
  onAsk,
  children,
}: Common & { row: RowOf<"next">; tone: number; extra?: Extra; stack: ReturnType<typeof stackOf>; shown: boolean; onToggle: (iid: number) => void; onAsk?: (iid: number) => void; children?: ReactNode }) {
  const { t } = useTranslation("commits");
  const button = useRef<HTMLButtonElement>(null);
  const { mr, lane } = row;
  const p = { name: mr.author_name ?? mr.author_username ?? "ghost", username: mr.author_username };
  const says = shown ? t("coming.close_of", { iid: mr.iid }) : t("coming.review_of", { iid: mr.iid });
  const ask = () => onAsk?.(mr.iid);
  const press = { ref: button, type: "button", "aria-expanded": shown, "aria-label": says, onClick: () => onToggle(mr.iid), onPointerEnter: ask, onFocus: ask } as const;
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key !== "Escape" || !shown || e.defaultPrevented) return;
    e.stopPropagation();
    button.current?.focus();
    onToggle(mr.iid);
  };
  const stands = <Stands m={mr} branch={branch} />;
  return (
    <div className={`flow-row flow-next branch-${tone}${children ? " sel" : ""}${lane.gone ? " gone" : ""}`} data-row={row.key} data-lane={lane.id} onKeyDown={onKeyDown}>
      <div className="flow-card">
        <div className="flow-card-head">
          <Face p={p} />
          <div className="flow-text">
            <div className="flow-title">
              <Link className="flow-name" to={mrLink(web, mr.iid)}>
                {mr.title}
              </Link>
              {!small && <Marks web={web} branch={branch} breaking={Number(mr.breaking)} />}
            </div>
            <div className="row-meta">
              <Branch lane={lane} short={tight} />
              {!tight && <span>!{mr.iid}</span>}
              {tight && !small && stands}
              <StackChip stack={stack} />
              <Who p={p} />
              <span>{t("row.commits", { count: lane.commits.length })}</span>
              {small && <Marks web={web} branch={branch} breaking={Number(mr.breaking)} />}
              {!small && !!extra?.blocks?.length && (
                <span>
                  <Touches of={extra.blocks} byName={byName} />
                </span>
              )}
            </div>
            {small && stands}
          </div>
          {!tight && stands}
          {small ? (
            <button {...press} className="icon-btn" title={says}>
              <ChevronDown size={17} aria-hidden />
            </button>
          ) : (
            <button {...press} className="btn small">
              {shown ? t("coming.close") : t("coming.review")}
            </button>
          )}
        </div>
        {children}
      </div>
    </div>
  );
});

/** How an open one stands: a ring of its checks, and the one thing to know. */
function Stands({ m, branch }: { m: Coming; branch: string }) {
  const { t } = useTranslation("commits");
  const s = m.status;
  if (!s) return null;
  const { passed, total } = readinessScore(readinessChecks(s, undefined, m.approvals));
  const clash = s.conflicts.length > 0;
  const says = clash
    ? t("coming.conflicts", { branch })
    : s.train_position != null
      ? s.train_position === 1
        ? t("coming.next")
        : t("coming.train", { n: s.train_position })
      : m.draft
        ? t("coming.draft")
        : passed < total
          ? t("coming.checks", { count: passed, total })
          : isReady(s)
            ? t("coming.ready")
            : m.on != null
              ? t("coming.after", { iid: m.on })
              : t("coming.not_ready");
  return (
    <span className="flow-stands">
      <Ring mini done={passed} total={total} care={clash} title={t("card.pass", { count: passed, total })} />
      <span>{says}</span>
    </span>
  );
}

/** Opens and closes on what it holds. */
export const Fold = ({ closing, children }: { closing?: boolean; children: ReactNode }) => (
  <div className={`flow-unfold${closing ? " out" : ""}`}>
    <div>{children}</div>
  </div>
);

/** Which cannot all land, and over what. */
function ClashRow({ row, geometry }: { row: RowOf<"clash">; geometry: Geometry }) {
  const { t } = useTranslation("commits");
  const { iids, files } = row.clash;
  const [a, b] = iids.map((n) => `!${n}`);
  return (
    <div className="flow-row flow-clash" data-row={row.key}>
      <span className="flow-bang" style={{ left: clashAt(row.clash, geometry) }} aria-hidden="true" />
      <span title={files.join("\n")}>
        <Trans
          t={t}
          i18nKey={iids.length > 2 ? "clash.many" : row.apart ? "clash.apart" : "clash.two"}
          values={{ a, b, list: listed(iids.map((n) => `!${n}`)) }}
          components={{ files: <FileNames of={files} /> }}
        />
      </span>
    </div>
  );
}

// ------------------------------------------------------------------ now

/** Where the branch stands: what production, or the last release, has not; what was looked for; how far it
 *  and the one it is compared with are from each other. */
function Says({ web, branch, now, line, search, block, older, compared, children }: FlowProps & { children?: ReactNode }) {
  const { t } = useTranslation("commits");
  const b = <strong />;
  const { ahead, named, against } = line;
  const found = line.commits.length;
  const parts: ReactNode[] = [];
  if (compared && against) {
    const name = shortName(compared.name);
    parts.push(<Trans t={t} i18nKey={against.behind ? "against.lacks" : "against.since"} count={against.commits} values={{ name }} components={{ b }} />);
    if (against.breaking) parts.push(t("now.breaking", { count: against.breaking }));
    if (against.behind) parts.push(<OtherWay to={compared.swap} name={name} count={against.behind} />);
  } else if (search) {
    // of what was found, how much waits for production
    const waits = line.commits.filter((c) => c.in_production === false).length;
    const known = line.commits.some((c) => c.in_production != null);
    if (named) parts.push(<Trans t={t} i18nKey={`found.${named}`} values={{ what: search, branch: refName(branch), block: block?.name }} components={{ b }} />);
    else if (!found) parts.push(<Trans t={t} i18nKey={older ? "found.none_yet" : "found.none"} values={{ search }} components={{ b }} />);
    else parts.push(<Trans t={t} i18nKey={older ? "found.over" : "found.words"} count={found} values={{ search }} components={{ b }} />);
    if (found && known) parts.push(!waits ? t("found.live") : waits < found ? t("found.some_not_live", { count: waits }) : t("found.not_live"));
  } else if (block && !found && !older) parts.push(t("now.never", { block: block.name }));
  else if (ahead) {
    const { environment, release, commits: total, breaking } = ahead;
    const count = ahead.in_block ?? total;
    const values = { total, block: block?.name, release: release?.name || release?.tag };
    const components = { b, release: release ? <Link to={`${web}/-/releases/${encodeURIComponent(release.tag)}`} /> : <span /> };
    if (!total && environment) parts.push(<Trans t={t} i18nKey="now.live" values={{ when: dayTime(Date.parse(environment.deployed_at), now) }} components={{ b }} />);
    else if (!total) parts.push(<Trans t={t} i18nKey="now.released" values={values} components={components} />);
    else {
      const key = environment ? "waiting" : "since";
      // of a block chosen, its own; "1 of 1" says no more than "1"
      const which = !block || total === count ? (block && total > 1 ? "_in" : "") : count ? "_in" : "_out";
      parts.push(<Trans t={t} i18nKey={`now.${key}${which}`} count={which === "_out" ? total : count} values={values} components={components} />);
    }
    if (breaking) parts.push(t("now.breaking", { count: breaking }));
  } else if (found) parts.push(t("now.last", { when: ago(new Date(line.commits[0].committer.time * 1000).toISOString()) }));
  return (
    <span className="flow-says" role="status">
      <span className="row-meta">
        {parts.map((p, i) => (
          <span key={i}>{p}</span>
        ))}
        {children}
      </span>
    </span>
  );
}

/** What the other side of a comparison has besides: to the same one the other way round. */
export function OtherWay({ to, name, count }: { to: string; name: string; count: number }) {
  const { t } = useTranslation("commits");
  return (
    <Link className="compare-other" to={to}>
      {t("against.behind", { count, name })}
    </Link>
  );
}
