import { forwardRef, useState, type ComponentPropsWithoutRef, type ReactElement, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { useQuery } from "@tanstack/react-query";
import { Check, CircleCheck, CircleDot, Clock, MessageSquare, RotateCcw, UserPlus } from "lucide-react";
import { api, qs, type S } from "../api/client";
import { glideTo } from "../shell/scroll";
import { Popover } from "./controls";
import { Avatar, UserLink } from "./ui";

type Person = S["UserBrief"];
type Reviewer = S["Reviewer"];

/** People who can be assigned in a project (Reporter+), filtered by `search`. */
export function useProjectUsers(projectId: number, search: string, enabled = true) {
  return useQuery({
    queryKey: ["project-users", projectId, search],
    queryFn: () => api.get<Person[]>(`/projects/${projectId}/users${qs({ search })}`),
    staleTime: 30_000,
    enabled,
  });
}

const display = (p: Person) => p.name || p.username;

/** Avatars with names, one per line, each leading to its profile; not in a form being filled
 *  (`links` off), which a click would leave. */
export function PeopleList({ people, empty, links = true }: { people: Person[]; empty?: string; links?: boolean }) {
  const { t } = useTranslation();
  if (people.length === 0) return <span className="muted">{empty ?? t("people.none")}</span>;
  return (
    <span className="people-list">
      {people.map((p) => (
        <span key={p.id} className="person" title={`@${p.username}`}>
          <Avatar name={display(p)} username={p.username} />
          {links ? (
            <UserLink username={p.username} className="ellipsis">
              {display(p)}
            </UserLink>
          ) : (
            <span className="ellipsis">{display(p)}</span>
          )}
        </span>
      ))}
    </span>
  );
}

/** Avatars only (list rows). */
export function PeopleAvatars({ people, label }: { people: Person[]; label: string }) {
  if (people.length === 0) return null;
  return (
    <span className="avatars" aria-label={`${label}: ${people.map((p) => p.username).join(", ")}`}>
      {people.slice(0, 3).map((p) => (
        <Avatar key={p.id} name={display(p)} username={p.username} title={`${label}: ${display(p)}`} />
      ))}
    </span>
  );
}

const REVIEW: Record<string, { icon: ReactNode; did: "review_requested" | "commented" | "approved" | "requested_changes"; cls: string }> = {
  unreviewed: { icon: <Clock size={13} />, did: "review_requested", cls: "faint" },
  reviewed: { icon: <MessageSquare size={13} />, did: "commented", cls: "muted" },
  approved: { icon: <CircleCheck size={13} />, did: "approved", cls: "ok-text" },
  requested_changes: { icon: <CircleDot size={13} />, did: "requested_changes", cls: "danger-text" },
};

/** Reviewers with what each did; `onRerequest` shows a re-request button. */
export function ReviewerList({ reviewers, onRerequest }: { reviewers: Reviewer[]; onRerequest?: (r: Reviewer) => void }) {
  const { t } = useTranslation();
  if (reviewers.length === 0) return <span className="muted">{t("people.none")}</span>;
  return (
    <span className="people-list">
      {reviewers.map((r) => {
        const s = REVIEW[r.state] ?? REVIEW.unreviewed;
        const did = t(`people.${s.did}`);
        return (
          <span key={r.id} className="person" title={`@${r.username}: ${did}`}>
            <Avatar name={display(r)} username={r.username} ok={r.state === "approved"} />
            <UserLink username={r.username} className="ellipsis grow">
              {display(r)}
            </UserLink>
            {r.review_note_id != null ? (
              <a
                href={`#note_${r.review_note_id}`}
                className={`review-state ${s.cls}`}
                title={t("people.changes_hint", { name: r.username })}
                aria-label={t("people.see_comment", { state: did })}
                onClick={(e) => {
                  e.preventDefault();
                  glideTo(document.getElementById(`note_${r.review_note_id}`), "center");
                }}
              >
                {s.icon}
              </a>
            ) : (
              <span className={`review-state ${s.cls}`} aria-label={did}>
                {s.icon}
              </span>
            )}
            {onRerequest && r.state !== "unreviewed" && (
              <button type="button" className="icon-btn" title={t("people.ask_again", { name: display(r) })} aria-label={t("people.rerequest", { name: r.username })} onClick={() => onRerequest(r)}>
                <RotateCcw size={13} />
              </button>
            )}
          </span>
        );
      })}
    </span>
  );
}

/**
 * Pick people of a project; changes apply as they are clicked, like the label
 * picker. `selected` are shown first so they can be removed without searching.
 * `onChange` gets their ids, and who they are. `leaveOut` are never offered (the
 * author of a merge request, as its reviewer: they never approve it).
 */
export function PeoplePicker({
  projectId,
  label,
  selected,
  onChange,
  trigger,
  leaveOut = [],
}: {
  projectId: number;
  label: string;
  selected: Person[];
  onChange: (ids: number[], people: Person[]) => void;
  trigger: ReactElement;
  leaveOut?: number[];
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const users = useProjectUsers(projectId, search.trim(), open);
  const ids = selected.map((p) => p.id);
  const rest = (users.data ?? []).filter((u) => !ids.includes(u.id) && !leaveOut.includes(u.id));
  const q = search.trim().toLowerCase();
  const shown = [...selected.filter((p) => !q || p.username.toLowerCase().includes(q) || p.name.toLowerCase().includes(q)), ...rest];
  const toggle = (u: Person) => {
    const people = ids.includes(u.id) ? selected.filter((p) => p.id !== u.id) : [...selected, u];
    onChange(
      people.map((p) => p.id),
      people,
    );
  };
  return (
    <span onFocusCapture={() => setOpen(true)} onPointerDownCapture={() => setOpen(true)}>
      <Popover trigger={trigger} label={label} align="end">
        <div className="label-picker">
          <input autoFocus placeholder={t("people.search")} aria-label={t("people.search_label", { list: label.toLowerCase() })} value={search} onChange={(e) => setSearch(e.target.value)} />
          <div className="label-picker-list" role="listbox" aria-multiselectable>
            {shown.length === 0 && <p className="muted small">{users.isLoading ? t("loading") : t("people.nobody")}</p>}
            {shown.map((u) => {
              const on = ids.includes(u.id);
              return (
                <button key={u.id} type="button" role="option" aria-selected={on} className={on ? "on" : ""} onClick={() => toggle(u)}>
                  <span className="check">{on && <Check size={13} />}</span>
                  <Avatar name={display(u)} username={u.username} />
                  <span className="grow ellipsis">
                    {display(u)} <span className="faint">@{u.username}</span>
                  </span>
                </button>
              );
            })}
          </div>
        </div>
      </Popover>
    </span>
  );
}

/** A trigger for PeoplePicker in a side panel (forwards the popover's props and ref). */
export const EditPeopleButton = forwardRef<HTMLButtonElement, ComponentPropsWithoutRef<"button">>(function EditPeopleButton({ children, ...props }, ref) {
  const { t } = useTranslation();
  return (
    <button ref={ref} className="link-btn small" type="button" {...props}>
      <UserPlus size={13} /> {children ?? t("actions.edit")}
    </button>
  );
});
