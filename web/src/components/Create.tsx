// The pages that make what gets a page of its own (an issue, a merge request, a milestone, a release,
// a project, an organization), and those that edit one: .claude/rules/web.md, "Adding things".
import { useEffect, useRef, useState, type FormEvent, type MouseEvent, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate } from "react-router-dom";
import type { S } from "../api/client";
import { ErrorBox, ListHead, VISIBILITY_OPTIONS, VisibilitySelect } from "./ui";
import { MarkdownEditor } from "./MarkdownEditor";
import { EditPeopleButton, PeopleList, PeoplePicker } from "./people";

/**
 * A creation page, the same for all of them. On the left, what is written (`children`: its name
 * first, an input in `.create-name`); on the right what is chosen (`side`: a `Choice` each), in
 * the card and the words of the page it makes; across the top, what comes from Git when there is
 * some (`lead`: the branches, the tag). Cancel and the action end what is written, what went wrong
 * just above them; in one column (a phone) they come last, after the choices. `after`: what the
 * choices lead to (a merge request's changes).
 */
export function CreatePage({ title, sub, after, ...form }: { title: string; sub?: ReactNode; after?: ReactNode } & CreateFormProps) {
  return (
    <div className="stack">
      <ListHead title={title} sub={sub} />
      <CreateForm {...form} />
      {after}
    </div>
  );
}

type CreateFormProps = {
  lead?: ReactNode;
  children: ReactNode;
  side: ReactNode;
  /** the button's words: "Create issue", "Save changes" */
  action: string;
  /** whether what it cannot do without is there */
  ready?: boolean;
  /** makes it, then goes to its page; what it throws is said over the buttons */
  submit: () => Promise<unknown>;
  /** where Cancel goes when nothing of the site was open before this page */
  back: string;
};
export function CreateForm({ lead, children, side, action, ready = true, submit, back }: CreateFormProps) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const end = useRef<HTMLDivElement>(null);
  // sent with Enter from its first field: what went wrong comes into view
  useEffect(() => {
    if (error) end.current?.scrollIntoView({ block: "nearest" });
  }, [error]);
  const send = async (e: FormEvent) => {
    e.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      // done, it stays busy until the next page is there: a second click would make a second one
      await submit();
    } catch (err) {
      setError(err);
      setBusy(false);
    }
  };
  return (
    <form className="stack create-form" onSubmit={send}>
      {lead && <div className="create-lead">{lead}</div>}
      <div className="create">
        <div className="create-main">{children}</div>
        <aside className="mr-facts create-side" aria-label={t("create.details")}>
          {side}
        </aside>
        <div className="create-end" ref={end}>
          <ErrorBox error={error} />
          <div className="form-actions">
            <Cancel to={back} />
            <button className="btn primary" aria-busy={busy} disabled={!ready || busy}>
              {action}
            </button>
          </div>
        </div>
      </div>
    </form>
  );
}

/** Back to the page it was opened from; opened on its own (a link, a new tab), to `to`. */
function Cancel({ to }: { to: string }) {
  const { t } = useTranslation();
  const nav = useNavigate();
  const leave = (e: MouseEvent) => {
    // the router numbers the pages it has shown: at 0, nothing of the site was open before
    if (e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || !(window.history.state?.idx > 0)) return;
    e.preventDefault();
    nav(-1);
  };
  return (
    <Link className="btn" to={to} onClick={leave}>
      {t("actions.cancel")}
    </Link>
  );
}

/** One thing to choose on the right of a creation page: its name, its control, and a few words
 *  under it when they help. */
export function Choice({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <div className="fact" role="group" aria-label={label}>
      <span className="fact-label">{label}</span>
      <div className="fact-value column">
        {children}
        {hint && <span className="muted small">{hint}</span>}
      </div>
    </div>
  );
}

/** People of the project to choose (assignees, reviewers); `leaveOut` are not offered. */
export function PeopleChoice({ projectId, label, people, onChange, leaveOut }: { projectId: number; label: string; people: S["UserBrief"][]; onChange: (people: S["UserBrief"][]) => void; leaveOut?: number[] }) {
  const { t } = useTranslation();
  return (
    <Choice label={label}>
      {people.length > 0 && <PeopleList people={people} links={false} />}
      <PeoplePicker
        projectId={projectId}
        label={label}
        selected={people}
        leaveOut={leaveOut}
        onChange={(_, chosen) => onChange(chosen)}
        trigger={<EditPeopleButton>{people.length > 0 ? t("actions.edit") : t("actions.choose")}</EditPeopleButton>}
      />
    </Choice>
  );
}

/** Who sees it: a project, an organization. */
export function VisibilityChoice({ value, onChange }: { value: string; onChange: (v: string) => void }) {
  const { t } = useTranslation();
  return (
    <Choice label={t("create.visibility")} hint={VISIBILITY_OPTIONS.find((o) => o.value === value)?.hint}>
      <VisibilitySelect label={t("create.visibility")} value={value} onChange={onChange} />
    </Choice>
  );
}

/** What is said about it, in Markdown; `template`, at the end of its label's line, what it starts from. */
export function MarkdownField({
  projectId,
  label: given,
  value,
  onChange,
  rows,
  template,
}: {
  projectId: number;
  label?: string;
  value: string;
  onChange: (v: string) => void;
  rows: number;
  template?: ReactNode;
}) {
  const { t } = useTranslation();
  const label = given ?? t("create.description");
  return (
    <div className="field">
      <div className="create-label">
        <span>{label}</span>
        {template}
      </div>
      <MarkdownEditor projectId={projectId} rows={rows} value={value} onChange={onChange} label={label} />
    </div>
  );
}
