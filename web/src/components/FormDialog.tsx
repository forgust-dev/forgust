// Adding a row to a list, or changing one, in a window: .claude/rules/web.md, "Adding things", says when.
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Trans, useTranslation } from "react-i18next";
import { Dialog } from "@base-ui/react/dialog";
import { Check } from "lucide-react";
import { InWindow } from "./controls";

/** The field a window starts on: its first one that can be typed in or chosen. */
const FIRST = 'input:not([type="hidden"]):not([disabled]), textarea:not([disabled]), select:not([disabled]), [role="combobox"]:not([disabled])';
/** Among choices, the one chosen: its ring on another would show two. Among boxes, the one that came ticked. */
const first = (popup: HTMLElement | null) => {
  const field = popup?.querySelector<HTMLElement>(FIRST);
  return field?.closest('[role="radiogroup"], .boxes')?.querySelector<HTMLElement>('[role="radio"][data-checked], input[type="checkbox"]:checked:enabled') ?? field;
};

/**
 * A window that adds a row to a list or changes one: its title, then its form (the fields, then
 * FormActions). Once the row is added, `result` replaces the form when there is something to
 * copy from it (a token shown once), with Done, and `aside` before it. Esc, Cancel and a click
 * outside close it through `onClose`; a click outside does nothing once something was typed. A
 * result, which cannot be shown again, closes only with Done. One that takes several `steps` names
 * them under its title, the caller drawing the one it is at with its own buttons; `keep`: only those
 * close it. `wide`: for what holds three cards to a line (Boxes).
 * The confirmation's look and entry, wider; its buttons stay in view while a long form scrolls.
 */
export function FormDialog({ open, onClose, title, result, aside, steps, keep, wide, children }: FormDialogProps) {
  const { t } = useTranslation();
  const popup = useRef<HTMLDivElement>(null);
  const done = useRef<HTMLButtonElement>(null);
  const [typed, setTyped] = useState(false);
  useEffect(() => {
    if (open) setTyped(false);
  }, [open]);
  // what it showed stays while it fades out: closing does not flash the emptied form
  const shown = useRef({ title, result, aside, steps, children });
  if (open) shown.current = { title, result, aside, steps, children };
  const view = shown.current;
  // a result replaces the form, and its button with it: Done takes the focus, once, and what it shows is read
  // from its top, however far down the form was
  const ended = !!result;
  useEffect(() => {
    if (!open || !ended) return;
    done.current?.focus();
    popup.current?.scrollTo(0, 0);
  }, [open, ended]);
  // another step, its buttons too: the keyboard on its first field, else on what it has to press
  const at = view.steps?.at;
  const was = useRef(at);
  useEffect(() => {
    if (open && was.current !== at) (first(popup.current) ?? popup.current?.querySelector<HTMLElement>("button:not([disabled])"))?.focus();
    was.current = at;
  }, [open, at]);
  return (
    <Dialog.Root
      open={open}
      onOpenChange={(o, details) => {
        if (o) return;
        if ((shown.current.result || keep) && details.reason === "escape-key") return details.cancel();
        onClose();
      }}
      disablePointerDismissal={typed || !!view.result || keep}
    >
      <Dialog.Portal>
        <Dialog.Backdrop className="modal-backdrop" />
        <Dialog.Popup ref={popup} className={`modal form-modal${wide ? " wide" : ""}`} initialFocus={() => first(popup.current) ?? true} onInput={() => setTyped(true)}>
          <InWindow.Provider value>
            <Dialog.Title className="modal-title">{view.title}</Dialog.Title>
            {view.steps && <Steps {...view.steps} />}
            {view.result ? (
              <div className="stack">
                {view.result}
                <div className="modal-actions">
                  {view.aside && <span className="modal-aside">{view.aside}</span>}
                  <button ref={done} type="button" className="btn primary" onClick={onClose}>
                    {t("form_dialog.done")}
                  </button>
                </div>
              </div>
            ) : (
              view.children
            )}
          </InWindow.Provider>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

type FormDialogProps = {
  open: boolean;
  onClose: () => void;
  title: ReactNode;
  result?: ReactNode;
  aside?: ReactNode;
  steps?: { names: string[]; at: number };
  keep?: boolean;
  wide?: boolean;
  children: ReactNode;
};

/** A window's steps, all named from the first: those done, the one it is at, those to come. */
export function Steps({ names, at }: { names: string[]; at: number }) {
  const { t } = useTranslation();
  return (
    <ol className="steps">
      {names.map((name, i) => (
        <li key={name} className={i < at ? "done" : undefined} aria-current={i === at ? "step" : undefined}>
          <i aria-hidden>{i < at ? <Check size={12} /> : i + 1}</i>
          <span>
            {i < at ? <Trans t={t} i18nKey="form_dialog.step_done" values={{ name }} components={{ more: <span className="visually-hidden" /> }} /> : name}
          </span>
        </li>
      ))}
    </ol>
  );
}

/** A window's buttons, at the bottom of its form: Cancel, then what it does. `keep`: its answer holds what is
 *  shown once, so Cancel waits for it, as its window does (`keep={busy}` there). */
export function FormActions({ label, disabled, busy, keep, onCancel }: { label: string; disabled?: boolean; busy?: boolean; keep?: boolean; onCancel: () => void }) {
  const { t } = useTranslation();
  return (
    <div className="modal-actions">
      <button type="button" className="btn" disabled={keep && busy} onClick={onCancel}>
        {t("actions.cancel")}
      </button>
      <button className="btn primary" aria-busy={busy} disabled={disabled || busy}>
        {label}
      </button>
    </div>
  );
}

/**
 * The row just added, highlighted as it comes into its list, then fading back: `mark` its key
 * once added, and give each row's class `fresh(itsKey)`.
 */
export function useJustAdded() {
  const [key, setKey] = useState<string | null>(null);
  useEffect(() => {
    if (key == null) return;
    // the list refetches first; the highlight's own fade is shorter than this
    const t = setTimeout(() => setKey(null), 4000);
    return () => clearTimeout(t);
  }, [key]);
  return {
    mark: (k: string | number) => setKey(String(k)),
    fresh: (k: string | number) => (key != null && String(k) === key ? " just-added" : ""),
  };
}
