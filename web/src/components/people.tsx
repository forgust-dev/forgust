import { forwardRef, useState, type ComponentPropsWithoutRef, type ReactElement } from "react";
import { useTranslation } from "react-i18next";
import { useQuery } from "../api/query";
import { Check, UserPlus } from "lucide-react";
import { api, qs, type S } from "../api/client";
import { Popover } from "./controls";
import { Avatar, UserLink } from "./ui";

type Person = S["UserBrief"];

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

/**
 * Pick people of a project; changes apply as they are clicked, like the label
 * picker. `selected` are shown first so they can be removed without searching.
 * `onChange` gets their ids, and who they are. `leaveOut` are never offered (the
 * author of a merge request, as its reviewer: they never approve it). `onOpen` hears it open and close.
 */
export function PeoplePicker({
  projectId,
  label,
  selected,
  onChange,
  trigger,
  leaveOut = [],
  onOpen,
}: {
  projectId: number;
  label: string;
  selected: Person[];
  onChange: (ids: number[], people: Person[]) => void;
  trigger: ReactElement;
  leaveOut?: number[];
  onOpen?: (open: boolean) => void;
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
      <Popover trigger={trigger} label={label} align="end" onOpenChange={onOpen}>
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
