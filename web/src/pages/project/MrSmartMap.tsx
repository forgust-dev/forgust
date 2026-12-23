import { useState, type ReactNode } from "react";
import { Trans, useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { ChevronDown, CircleAlert, CirclePlus, PencilLine, X } from "lucide-react";
import { nameOf, type S } from "../../api/client";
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

/** Each part of the sentence (a key of the catalog), and the edge of its blocks' chips. */
const SAYS = {
  changes: { verb: "says.changes", chip: "" },
  adds: { verb: "says.adds", chip: " new" },
  removes: { verb: "says.removes", chip: " gone" },
  break: { verb: "says.break", chip: " risk" },
  data: { verb: "says.data", chip: " risk" },
  map: { verb: "fact.map", chip: "" },
} as const satisfies Record<Said["kind"], { verb: string; chip: string }>;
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
  const { t } = useTranslation("mergeRequests");
  return (
    <section className="smart-says" aria-label={t("says.label", { iid: m.iid })}>
      <Link className="smart-says-mr" to={to} title={m.title}>
        <StateMark look={mrLook(m.state, m.draft)} size={17} />
        <span className="smart-says-iid">!{m.iid}</span>
        <strong>{m.title}</strong>
      </Link>
      {said.map((x) => (
        <Says key={x.kind} x={x} has={has} chosen={chosen} select={select} />
      ))}
      {!said.length && <span className="muted">{t("says.nothing")}</span>}
      <button type="button" className="icon-btn" aria-label={t("says.whole_map")} title={t("says.whole_map")} onClick={close}>
        <X size={16} />
      </button>
    </section>
  );
}

function Says({ x, has, chosen, select }: { x: Said } & Pick<SaysProps, "has" | "chosen" | "select">) {
  const { t } = useTranslation("mergeRequests");
  const [all, setAll] = useState(false);
  const { verb, chip } = SAYS[x.kind];
  const { tone, icon: Icon } = FACT[x.kind];
  const shown = cut(x.blocks, all, NAMED);
  return (
    <span className="smart-says-set">
      <span className={`smart-says-verb ${tone}`}>
        {Icon && <Icon size={17} aria-hidden />}
        {t(x.kind === "data" && !x.blocks.length ? "fact.data" : verb)}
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
          {t("and_more", { count: x.blocks.length - shown.length })}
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
  const { t } = useTranslation("mergeRequests");
  const askToReview = useAskToReview(ctx, m);
  const to = smartTo(ctx, m);
  const x = toBlock(s, b.id);
  const isNew = !!s.changes?.blocks_added.some((a) => a.id === b.id);
  // a file of its own, or one that says what it is or needs
  const own = x.files > 0 || isNew || x.parts.length > 0 || (!!x.alone && !x.alone.state);
  if (!own && !x.reached.length) return null;
  const risk = x.reached.some(({ t: hit }) => mayBreak(hit));
  const ok = x.reached.find(({ t: hit }) => hit.ok)?.t.ok;
  const mr = `!${m.iid}`;
  // what its card on the map says: the strongest first
  const { title, tone, icon: Icon } = risk
    ? { title: t("does.break", { mr }), tone: "warn", icon: CircleAlert }
    : isNew
      ? { title: t("does.added", { mr }), tone: "ok", icon: CirclePlus }
      : { title: own ? t("does.changed", { mr }) : t("does.for_it", { mr }), tone: "", icon: PencilLine };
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
            {t("files", { count: x.files })}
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
      {x.reached.map(({ t: hit, from }) =>
        hit.reads ? (
          from.map((y) =>
            y.parts.map(
              (p) =>
                p.contract &&
                hit.reads!.paths.includes(p.path) && (
                  <div key={p.key}>
                    <p>
                      <Trans
                        t={t}
                        i18nKey={`does.uses_${p.contract.how === "removed" ? "removed" : hit.reads!.risk ? "loses" : "changed"}${y.block ? "_of" : ""}`}
                        values={{ file: nameOf(p.path), mr }}
                        components={{ code: <code />, block: <>{y.block && name(y.block)}</> }}
                      />
                    </p>
                    {/* what it may miss, not what comes */}
                    {p.contract.how !== "removed" && hit.reads!.risk && <Lines lines={contractLines({ ...p.contract, added: [], more_added: 0 })} />}
                  </div>
                ),
            ),
          )
        ) : (
          <p key={hit.key}>
            <Trans t={t} i18nKey={hit.tone === "gone" ? "does.no_longer_by" : "does.now_by"} components={{ blocks: <>{andList(from.flatMap((y) => (y.block ? [name(y.block)] : [])))}</> }} />
          </p>
        ),
      )}
      {x.along.map(({ part, of }) => (
        <p key={part.key} className="muted">
          <Trans t={t} i18nKey={of.length > 0 ? "does.along_of" : "does.along"} values={{ file: nameOf(part.path) }} components={{ code: <code />, blocks: <>{andList(of.map(name))}</> }} />
        </p>
      ))}
      {ok && <Approved by={ok} />}
      {who.length + waited.length > 0 && <Ask who={who} waited={waited} onAsk={() => askToReview(who)} />}
    </section>
  );
}

/** Who a change to a block reaches: what it may break, the data that goes, what it needs now. */
function Hits({ hits, name }: { hits: Target[]; name: (b: Block) => ReactNode }) {
  const { t } = useTranslation("mergeRequests");
  const blocks = (of: Target[]) => andSome(of.map((x) => name(x.block!)), 3);
  const risky = hits.filter(mayBreak);
  const fine = hits.filter((x) => x.reads && !mayBreak(x));
  return (
    <>
      {risky.length > 0 && <Note care><Trans t={t} i18nKey="does.may_break" components={{ blocks: <>{blocks(risky)}</> }} /></Note>}
      {fine.length > 0 && <Note><Trans t={t} i18nKey="does.used_by" components={{ blocks: <>{blocks(fine)}</> }} /></Note>}
      {hits.map(
        (x) =>
          x.data &&
          (x.ok ? (
            <Approved key={x.key} by={x.ok} />
          ) : (
            <Note key={x.key} care>
              {t("does.data")}
            </Note>
          )),
      )}
      {hits.map(
        (x) =>
          !x.reads &&
          x.block && (
            <p key={x.key}>
              {x.verb[0].toUpperCase() + x.verb.slice(1)} {name(x.block)}
            </p>
          ),
      )}
    </>
  );
}

/** A block renamed, or of another kind or role. */
function Became({ a }: { a: Alone }) {
  const { t } = useTranslation("mergeRequests");
  if (a.renamed) return <p>{t("does.was_called", { name: a.renamed })}</p>;
  const was = a.before && kindBefore(a.before);
  return was ? <p>{t("does.was", { was })}</p> : null;
}
