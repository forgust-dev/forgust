import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { Pencil, Trash2 } from "lucide-react";

/** The pencil or the trash of a head: what it does said on hover (`title`) and to assistive tech
 *  (`label`, which may name the thing: "Delete release Shop 1.0"); a link or a button. */
export type HeadIcon = { label: string; title?: string; to?: string; onClick?: () => void };

function IconAction({ a, children }: { a: HeadIcon; children: ReactNode }) {
  const props = { className: "icon-btn bordered", title: a.title ?? a.label, "aria-label": a.label };
  return a.to ? (
    <Link {...props} to={a.to}>
      {children}
    </Link>
  ) : (
    <button type="button" {...props} onClick={a.onClick}>
      {children}
    </button>
  );
}

/**
 * The head of a page about one thing (an issue, a merge request, a milestone, a release, an
 * environment, a pipeline and its jobs, a runner), the same on each: its state line (the state's
 * pill, its number, who, when), its title at one size, and its actions at the title's right, always
 * in one order: the words, those that change its state first (Close, Stop, Pause, Retry), then the
 * pencil, then the trash. Under them what it adds (a merge request's branches); its facts follow it.
 */
export function DetailHead({
  state,
  title,
  words,
  edit,
  remove,
  children,
}: {
  state: ReactNode;
  title: ReactNode;
  words?: ReactNode;
  edit?: HeadIcon | false;
  remove?: HeadIcon | false;
  children?: ReactNode;
}) {
  const actions = words || edit || remove;
  return (
    <header className="mr-head detail-head">
      <div className="mr-status">{state}</div>
      <div className="detail-title">
        <h1 className="mr-title">{title}</h1>
        {actions && (
          <div className="detail-actions">
            {words}
            {edit && (
              <IconAction a={edit}>
                <Pencil size={15} />
              </IconAction>
            )}
            {remove && (
              <IconAction a={remove}>
                <Trash2 size={15} />
              </IconAction>
            )}
          </div>
        )}
      </div>
      {children}
    </header>
  );
}
