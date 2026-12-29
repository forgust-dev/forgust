import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { ChevronDown } from "lucide-react";
import { Ring } from "../../../components/decide";
import { daysUntil, localIso } from "../../../dates";
import { day } from "../../../words";
import type { Ctx } from "../Project";
import { canClose, datesOf, doneOf, Items, leftOf, nextMilestone, opening, Parts, progressOf, When, type M } from "./stands";

/** The rows a stop unfolds, at most: the others are on its page. */
const SHOWN = 6;

/** The milestones one after the other down a line, as time goes: what is closed, what is late, today, then
 *  what comes. The one due first with work left shows what that is; the others at a click.
 *  `earlier`: how many closed ones are not shown, and where they are; `brief`: a closed one is only where
 *  the path comes from. */
export function Road({
  ctx,
  closed,
  open,
  earlier,
  brief,
  onClose,
}: {
  ctx: Ctx;
  closed: M[];
  open: M[];
  earlier?: { count: number; to: string } | { count: number; show: () => void };
  brief: boolean;
  onClose: (m: M) => void;
}) {
  const { t } = useTranslation("milestones");
  const next = nextMilestone(open);
  // the one due first may be all done, and another, without a date, still have work
  const first = next && leftOf(next) > 0 ? next : open.find((m) => leftOf(m) > 0);
  const [folds, setFolds] = useState<Record<number, boolean>>({});
  const late = open.filter((m) => m.due_date && daysUntil(m.due_date) < 0);
  const coming = open.filter((m) => !late.includes(m));
  const dated = closed.length > 0 || open.some((m) => m.due_date);
  const stop = (m: M) => (
    <Stop key={m.id} ctx={ctx} m={m} brief={brief} unfolded={folds[m.id] ?? m.id === first?.id} onFold={(v) => setFolds({ ...folds, [m.id]: v })} onClose={onClose}>
      {earlier && "to" in earlier && m === closed.at(-1) && (
        <Link to={earlier.to} className="small">
          {t("all_closed", { count: earlier.count })}
        </Link>
      )}
    </Stop>
  );
  return (
    <div className="road-box">
      <ol className="road">
        {earlier && "show" in earlier && (
          <li className="road-earlier">
            <button type="button" className="btn small flow-fold" onClick={earlier.show}>
              {t("earlier", { count: earlier.count })} <ChevronDown size={14} />
            </button>
          </li>
        )}
        {closed.map(stop)}
        {late.map(stop)}
        {dated && open.length > 0 && (
          <li className="road-today">
            <strong>{t("today")}</strong> <time dateTime={localIso()}>{day(localIso())}</time>
          </li>
        )}
        {coming.map(stop)}
      </ol>
    </div>
  );
}

function Stop({ ctx, m, brief, unfolded, onFold, onClose, children }: { ctx: Ctx; m: M; brief: boolean; unfolded: boolean; onFold: (v: boolean) => void; onClose: (m: M) => void; children?: ReactNode }) {
  const { t } = useTranslation("milestones");
  const closed = m.state === "closed";
  const left = leftOf(m);
  const says = opening(m.description);
  const dates = m.due_date ? (closed ? datesOf({ ...m, start_date: null }) : day(m.due_date)) : datesOf(m);
  const p = progressOf(m);
  return (
    <li className={`stop${closed ? " past" : ""}${!closed && !m.due_date ? " undated" : ""}`}>
      <span className="stop-node">
        <Ring mini done={closed && p.total === 0 ? 1 : doneOf(m)} total={closed && p.total === 0 ? 1 : p.total} title={p.title} />
      </span>
      <div className="stop-head">
        <h2 className="stop-name">
          <Link to={`${ctx.web}/-/milestones/${m.id}`}>{m.title}</Link>
        </h2>
        <When m={m} />
        {dates && <span className="muted small nowrap">{dates}</span>}
        {says && !(closed && brief) && <p className="stop-says">{says}</p>}
      </div>
      {!(closed && brief) && <Parts m={m} />}
      <div className="stop-end">
        {children}
        {!closed && left > 0 && (
          <button type="button" className="btn small flow-fold" aria-expanded={unfolded} aria-label={t("left_in", { count: left, title: m.title })} onClick={() => onFold(!unfolded)}>
            {t("n_left", { count: left })} <ChevronDown size={14} />
          </button>
        )}
        {canClose(m) && ctx.p.can_push && (
          <button type="button" className="btn small" aria-label={t("close_named", { title: m.title })} onClick={() => onClose(m)}>
            {t("close_it")}
          </button>
        )}
      </div>
      {!closed && left > 0 && unfolded && (
        <div className="stop-items">
          <Items ctx={ctx} m={m} of="left" max={SHOWN} foot={(more) => more > 0 && <Link to={`${ctx.web}/-/milestones/${m.id}`}>{t("more", { count: more })}</Link>} />
        </div>
      )}
    </li>
  );
}
