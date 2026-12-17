import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { ChevronDown, CircleAlert, CirclePlus, PencilLine, X } from "lucide-react";
import { nameOf, plural, type S } from "../../api/client";
import { StateMark, mrLook } from "../../components/states";
import { BlockName, ChipName, kindBefore } from "./blockMark";
import { andList, andSome } from "./mapWords";
import { useAskToReview } from "./mrQueries";
import { Approved, Ask, FACT, Lines, Note, PartBody, Path, contractLines, cut, smartTo } from "./MrSmartCard";
import { askable, mayBreak, toBlock, waitedFor, type Alone, type MrSmart, type Said, type Target } from "./mrSmart";
import type { Ctx } from "./Project";

// A merge request over the Smart View's map: the sentence on top of it (what it changes, what it may
// break), and what it does to the block chosen, first in its details. What is said is worked out in
// mrSmart.ts, as on the merge request's page.

type Block = S["MapBlock"];

/** Each part of the sentence, and the edge of its blocks' chips; `alone`, when it names none. */
const SAYS: Record<Said["kind"], { verb: string; chip: string; alone?: string }> = {
  changes: { verb: "Changes", chip: "" },
  adds: { verb: "Adds", chip: " new" },
  removes: { verb: "Removes", chip: " gone" },
  break: { verb: "May break", chip: " risk" },
  data: { verb: "Deletes data in", chip: " risk", alone: "Deletes data" },
  map: { verb: "Breaks the Smart View", chip: "" },
};
/** This many blocks of a kind are named; past one more, the others on asking. */
const NAMED = 4;

type SaysProps = {
  m: Pick<S["MrDetail"], "iid" | "title" | "state" | "draft">;
  /** Its page. */
  to: string;
  said: Said[];
  /** Whether the map shows a block (not one it removes). */
  has: (id: string) => boolean;
  chosen: string | null;
  select: (id: string) => void;
  close: () => void;
};

/** What a merge request does to the map, in a sentence whose blocks are chosen by a click. */
export function MrSays({ m, to, said, has, chosen, select, close }: SaysProps) {
  return (
    <section className="smart-says" aria-label={`What !${m.iid} does`}>
      <Link className="smart-says-mr" to={to} title={m.title}>
        <StateMark look={mrLook(m.state, m.draft)} size={17} />
        <span className="smart-says-iid">!{m.iid}</span>
        <strong>{m.title}</strong>
      </Link>
      {said.map((x) => (
        <Says key={x.kind} x={x} has={has} chosen={chosen} select={select} />
      ))}
      {!said.length && <span className="muted">Changes no block</span>}
      <button type="button" className="icon-btn" aria-label="Show the whole map" title="Show the whole map" onClick={close}>
        <X size={16} />
      </button>
    </section>
  );
}

function Says({ x, has, chosen, select }: { x: Said } & Pick<SaysProps, "has" | "chosen" | "select">) {
  const [all, setAll] = useState(false);
  const { verb, chip, alone = verb } = SAYS[x.kind];
  const { tone, icon: Icon } = FACT[x.kind];
  const shown = cut(x.blocks, all, NAMED);
  return (
    <span className="smart-says-set">
      <span className={`smart-says-verb ${tone}`}>
        {Icon && <Icon size={17} aria-hidden />}
        {x.blocks.length ? verb : alone}
      </span>
      {shown.map((b) =>
        has(b.id) ? (
          <button key={b.id} type="button" className={`block-chip${chip}`} aria-pressed={chosen === b.id} onClick={() => select(b.id)}>
            <ChipName b={b} />
          </button>
        ) : (
          <span key={b.id} className={`block-chip${chip}`}>
            <ChipName b={b} />
          </span>
        ),
      )}
      {x.blocks.length > shown.length && (
        <button type="button" className="smart-says-more" onClick={() => setAll(true)}>
          and {x.blocks.length - shown.length} more
          <ChevronDown size={14} aria-hidden />
        </button>
      )}
    </span>
  );
}

/** What a merge request does to a block, first in its details: what it changes there and who reads
 *  it; or, of a block it does not change, what it takes from it and who to ask. Nothing when it has
 *  nothing to do with it. */
export function MrDoes({ ctx, m, s, b }: { ctx: Ctx; m: S["MrDetail"]; s: MrSmart; b: Block }) {
  const askToReview = useAskToReview(ctx, m);
  const to = smartTo(ctx, m);
  const x = toBlock(s, b.id);
  const isNew = !!s.changes?.blocks_added.some((a) => a.id === b.id);
  // a file of its own, or one that says what it is or needs
  const own = x.files > 0 || isNew || x.parts.length > 0 || (!!x.alone && !x.alone.state);
  if (!own && !x.reached.length) return null;
  const risk = x.reached.some(({ t }) => mayBreak(t));
  const ok = x.reached.find(({ t }) => t.ok)?.t.ok;
  const iid = `!${m.iid}`;
  // what its card on the map says: the strongest first
  const { title, tone, icon: Icon } = risk
    ? { title: `${iid} may break it`, tone: "warn", icon: CircleAlert }
    : isNew
      ? { title: `Added by ${iid}`, tone: "ok", icon: CirclePlus }
      : { title: own ? `Changed by ${iid}` : `What ${iid} changes for it`, tone: "", icon: PencilLine };
  const name = (y: Block) => <BlockName key={y.id} b={y} to={to(y.id)} />;
  const who = risk && m.can_edit ? askable(s, b) : [];
  const waited = risk ? waitedFor(s, b) : [];
  return (
    <section className="smart-does">
      <div className="smart-part-head">
        <h3 className={tone}>
          <Icon size={15} aria-hidden />
          {title}
        </h3>
        {x.files > 0 && (
          <Link className="small" to={`${ctx.web}/-/merge_requests/${m.iid}/diffs`}>
            {plural(x.files, "file")}
          </Link>
        )}
      </div>
      {x.alone && <Became a={x.alone} />}
      {x.parts.map(
        (p) =>
          // a link is told by what it leads to, below
          !p.links && (
            <div key={p.key}>
              <Path path={p.path} />
              <PartBody p={p} to={to} />
            </div>
          ),
      )}
      <Hits hits={x.hits} name={name} />
      {x.reached.map(({ t, from }) =>
        t.reads ? (
          from.map((y) =>
            y.parts.map(
              (p) =>
                p.contract &&
                t.reads!.paths.includes(p.path) && (
                  <div key={p.key}>
                    <p>
                      It uses <code>{nameOf(p.path)}</code>
                      {y.block && <> of {name(y.block)}</>}
                      {p.contract.how === "removed" ? `, which ${iid} removes.` : t.reads!.risk ? `. ${iid} removes from it:` : `, which ${iid} changes.`}
                    </p>
                    {/* what it may miss, not what comes */}
                    {p.contract.how !== "removed" && t.reads!.risk && <Lines lines={contractLines({ ...p.contract, added: [], more_added: 0 })} />}
                  </div>
                ),
            ),
          )
        ) : (
          <p key={t.key}>
            {t.tone === "gone" ? "No longer" : "Now"} used by {andList(from.flatMap((y) => (y.block ? [name(y.block)] : [])))}
          </p>
        ),
      )}
      {x.along.map(({ part, of }) => (
        <p key={part.key} className="muted">
          Uses <code>{nameOf(part.path)}</code>
          {of.length > 0 && <> of {andList(of.map(name))}</>}, also changed here
        </p>
      ))}
      {ok && <Approved by={ok} />}
      {who.length + waited.length > 0 && <Ask who={who} waited={waited} onAsk={() => askToReview(who)} />}
    </section>
  );
}

/** Who a change to a block reaches: what it may break, the data that goes, what it needs now. */
function Hits({ hits, name }: { hits: Target[]; name: (b: Block) => ReactNode }) {
  const blocks = (of: Target[]) => andSome(of.map((t) => name(t.block!)), 3);
  const risky = hits.filter(mayBreak);
  const fine = hits.filter((t) => t.reads && !mayBreak(t));
  return (
    <>
      {risky.length > 0 && <Note care>May break {blocks(risky)}</Note>}
      {fine.length > 0 && <Note>Used by {blocks(fine)}</Note>}
      {hits.map(
        (t) =>
          t.data &&
          (t.ok ? (
            <Approved key={t.key} by={t.ok} />
          ) : (
            <Note key={t.key} care>
              Deletes data: a revert does not bring it back
            </Note>
          )),
      )}
      {hits.map(
        (t) =>
          !t.reads &&
          t.block && (
            <p key={t.key}>
              {t.verb[0].toUpperCase() + t.verb.slice(1)} {name(t.block)}
            </p>
          ),
      )}
    </>
  );
}

/** A block renamed, or of another kind or role. */
function Became({ a }: { a: Alone }) {
  if (a.renamed) return <p>It was called {a.renamed}</p>;
  const was = a.before && kindBefore(a.before);
  return was ? <p>It was: {was}</p> : null;
}
