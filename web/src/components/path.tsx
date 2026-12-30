/* The steps something goes through, down a line: a merge request to its merge, an issue to production. What is done takes a
 * line; what comes next is open, with its buttons. Dark on a merge request (`.ready-card`), light on an issue. */
import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { CheckCircle2, ChevronDown, Circle, CircleDashed, CircleDot, Clock, XCircle } from "lucide-react";

/** Done; next, for the reader to do (`now`) or for somebody else (`run`); in the way (`bad`); later (`todo`); not asked
 *  for, its name says so (`free`). */
export type StepState = "done" | "now" | "run" | "bad" | "todo" | "free";

const ICON = {
  done: <CheckCircle2 size={16} className="check-icon ok" aria-hidden />,
  now: <CircleDot size={16} className="check-icon warn" aria-hidden />,
  run: <Clock size={16} className="check-icon none" aria-hidden />,
  bad: <XCircle size={16} className="check-icon bad" aria-hidden />,
  todo: <Circle size={16} className="check-icon none" aria-hidden />,
  free: <CircleDashed size={16} className="check-icon none" aria-hidden />,
};
export const StepIcon = ({ st }: { st: StepState }) => ICON[st];

/** What a click unfolds under a step that is not the next one: its button's words, and its name when they do not say it. */
type Fold = { says: ReactNode; name?: string; of: ReactNode };

/** One step: how it stands, its name, what ends its line, and what it holds while it is the next one. */
export function PathStep({ st, current, name, aside, fold, children }: { st: StepState; current?: boolean; name: ReactNode; aside?: ReactNode; fold?: Fold; children?: ReactNode }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const unfolded = fold && open && fold.of;
  return (
    <li className={`path-step ${st}`} aria-current={current ? "step" : undefined}>
      <span className="path-icon">
        <StepIcon st={st} />
      </span>
      <div className="path-line">
        <div className="grow">
          {st !== "free" && <span className="visually-hidden">{t(`step.${st}`)} </span>}
          {name}
        </div>
        {aside}
        {fold && (
          <button type="button" className="btn small flow-fold" aria-expanded={open} aria-label={fold.name} title={fold.name} onClick={() => setOpen(!open)}>
            {fold.says} <ChevronDown size={13} aria-hidden />
          </button>
        )}
      </div>
      {(unfolded || children) && (
        <div className="path-body">
          {unfolded}
          {children}
        </div>
      )}
    </li>
  );
}
