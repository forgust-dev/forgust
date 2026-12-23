import { Fragment, forwardRef, useLayoutEffect, useRef, useState, type ComponentPropsWithoutRef, type CSSProperties, type ReactElement } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { useQuery } from "../api/query";
import { Check, Milestone, Settings2, Tag } from "lucide-react";
import { api, type S } from "../api/client";
import { listed } from "../words";
import { Popover } from "./controls";
import { noteWords } from "./noteWords";

/** A milestone: its icon and title, linking to its page when its id is known. */
export function MilestoneChip({ web, id, title }: { web: string; id?: number | null; title: string }) {
  const { t } = useTranslation();
  const inner = (
    <>
      <Milestone size={12} aria-hidden />
      {title}
    </>
  );
  return id != null ? (
    <Link className="milestone-chip" to={`${web}/-/milestones/${id}`} title={t("labels.milestone", { title })}>
      {inner}
    </Link>
  ) : (
    <span className="milestone-chip" title={t("labels.milestone", { title })}>
      {inner}
    </span>
  );
}

export function useLabels(projectId: number) {
  return useQuery({
    queryKey: ["labels", projectId],
    queryFn: () => api.get<S["LabelWithCounts"][]>(`/projects/${projectId}/labels`),
    staleTime: 30_000,
  });
}

/** A label: tinted with its color, a dot of it, its name; links to the filtered list when `to` is set.
 *  A scoped one (`priority::high`) shows its scope, then its value. */
export function LabelChip({ label, to }: { label: Pick<S["Label"], "name" | "color" | "description">; to?: string }) {
  const cut = label.name.lastIndexOf("::");
  const scoped = cut > 0 && cut < label.name.length - 2;
  const dot = <span className="label-dot" style={{ background: label.color }} />;
  const inner = scoped ? (
    <>
      <span className="label-scope">{label.name.slice(0, cut)}</span>
      {/* read out (and matched) as the whole name */}
      <span className="label-sep">::</span>
      <span className="label-value">
        {dot}
        <span className="label-text">{label.name.slice(cut + 2)}</span>
      </span>
    </>
  ) : (
    <>
      {dot}
      <span className="label-text">{label.name}</span>
    </>
  );
  const className = scoped ? "label-chip scoped" : "label-chip";
  // the chip's tint and text color mix from it (styles.css)
  const style = { "--lc": label.color } as CSSProperties;
  return to ? (
    <Link className={className} style={style} to={to} title={label.description || label.name}>
      {inner}
    </Link>
  ) : (
    <span className={className} style={style} title={label.description || label.name}>
      {inner}
    </span>
  );
}

export function LabelList({ labels, to }: { labels: S["Label"][]; to?: (l: S["Label"]) => string }) {
  if (labels.length === 0) return null;
  return (
    <span className="label-list">
      {labels.map((l) => (
        <LabelChip key={l.id} label={l} to={to?.(l)} />
      ))}
    </span>
  );
}

/** Between two labels of a line (`.label-list`'s gap), and the room their counter takes ("+12"). */
const LABEL_GAP = 4;
const LABEL_MORE = 28;

/** How many labels fit in `room`, by their widths: all of them, or the first ones with the counter after them. */
function fitting(widths: number[], room: number): number {
  const whole = widths.reduce((sum, w) => sum + w, 0) + LABEL_GAP * (widths.length - 1);
  if (whole <= room) return widths.length;
  let used = LABEL_MORE;
  const over = widths.findIndex((w) => (used += w + LABEL_GAP) > room);
  // one at least: without room it ends in "…"
  return Math.max(1, over);
}

/** The labels of a list's row, on one line: those that fit, then how many more ("+3", their names on hover). */
export function LabelLine({ labels, to }: { labels: S["Label"][]; to?: (l: S["Label"]) => string }) {
  const { t } = useTranslation();
  const ref = useRef<HTMLSpanElement>(null);
  const names = labels.map((l) => l.name).join("\n");
  // drawn whole first, to measure them; what shows is only what fits
  const [fit, setFit] = useState({ names: "", count: 0 });
  const measured = fit.names === names;
  useLayoutEffect(() => {
    const row = ref.current?.parentElement;
    if (!row) return;
    let widths: number[] | null = null;
    const place = () => {
      if (!row.clientWidth || !ref.current) return;
      widths ??= [...ref.current.children].map((c) => c.getBoundingClientRect().width);
      const count = fitting(widths, row.clientWidth);
      setFit((was) => (was.names === names && was.count === count ? was : { names, count }));
    };
    place();
    const watch = new ResizeObserver(place);
    watch.observe(row);
    return () => watch.disconnect();
  }, [names]);
  if (labels.length === 0) return null;
  const shown = measured ? labels.slice(0, fit.count) : labels;
  const rest = labels.slice(shown.length).map((l) => l.name);
  return (
    <span className={`label-list${rest.length ? " cut" : ""}`} ref={ref}>
      {shown.map((l) => (
        <LabelChip key={l.id} label={l} to={to?.(l)} />
      ))}
      {rest.length > 0 && (
        <span className="more-count" title={rest.join("\n")}>
          <span aria-hidden>+{rest.length}</span>
          <span className="visually-hidden">{t("labels.more", { count: rest.length, names: listed(rest) })}</span>
        </span>
      )}
    </span>
  );
}

/**
 * Checkboxes over the project's labels; `onChange` gets the new set of names.
 * Changes apply as they are clicked, like GitLab's sidebar.
 */
export function LabelPicker({ projectId, manage, value, onChange, trigger }: { projectId: number; manage: string; value: string[]; onChange: (names: string[]) => void; trigger: ReactElement }) {
  const { t } = useTranslation();
  const labels = useLabels(projectId);
  const [filter, setFilter] = useState("");
  const list = (labels.data ?? []).filter((l) => l.name.toLowerCase().includes(filter.toLowerCase()));
  const toggle = (name: string) => onChange(value.includes(name) ? value.filter((n) => n !== name) : [...value, name]);
  return (
    <Popover trigger={trigger} label={t("labels.title")} align="end">
      <div className="label-picker">
        <input autoFocus placeholder={t("labels.filter")} aria-label={t("labels.filter")} value={filter} onChange={(e) => setFilter(e.target.value)} />
        <div className="label-picker-list" role="listbox" aria-multiselectable>
          {list.length === 0 && <p className="muted small">{labels.data?.length ? t("labels.no_match") : t("labels.none_yet")}</p>}
          {list.map((l) => {
            const on = value.includes(l.name);
            return (
              <button key={l.id} type="button" role="option" aria-selected={on} className={on ? "on" : ""} onClick={() => toggle(l.name)}>
                <span className="check">{on && <Check size={13} />}</span>
                <span className="label-dot" style={{ background: l.color }} />
                <span className="grow ellipsis">{l.name}</span>
              </button>
            );
          })}
        </div>
        <Link to={manage} className="label-picker-manage">
          <Settings2 size={13} /> {t("labels.manage")}
        </Link>
      </div>
    </Popover>
  );
}

/** A trigger for LabelPicker in a side panel (forwards the popover's props and ref). */
export const EditLabelsButton = forwardRef<HTMLButtonElement, ComponentPropsWithoutRef<"button">>(function EditLabelsButton({ children, ...props }, ref) {
  const { t } = useTranslation();
  return (
    <button ref={ref} className="link-btn small" type="button" {...props}>
      <Tag size={13} /> {children ?? t("actions.edit")}
    </button>
  );
});

/** A sentence of the server's, what it quotes (`main`) in a grey chip. */
export function Ticked({ text }: { text: string }) {
  return (
    <>
      {text.split(/(`[^`]+`)/g).map((part, i) =>
        /^`[^`]+`$/.test(part) ? (
          <code key={i} className="ref-chip">
            {part.slice(1, -1)}
          </code>
        ) : (
          <Fragment key={i}>{part}</Fragment>
        ),
      )}
    </>
  );
}

/**
 * A system note's text: `~"label"` and `%"milestone"` references as chips
 * (colors and links from the project's when known), `!12`, `#3` and `@user`
 * as links, what it quotes in a grey chip and the commit it made a link.
 */
export function SystemText({ body, web, labels, milestones }: { body: string; web: string; labels?: S["LabelWithCounts"][]; milestones?: S["Milestone"][] }) {
  useTranslation();
  // and what Forgust quotes (`main`), and the commit it made ("merged into `main` (d59fbc62)")
  const parts = noteWords(body).split(/(~"[^"]+"|%"[^"]*"|(?<![\w&/])[!#]\d+\b|(?<![\w/])@[\w.-]*\w|`[^`]+`|(?<=\()[0-9a-f]{8}(?=\)))/g);
  return (
    <span className="system-text">
      {parts.map((part, i) => {
        let m = part.match(/^~"([^"]+)"$/);
        if (m) {
          const l = labels?.find((x) => x.name === m![1]);
          return <LabelChip key={i} label={{ name: m[1], color: l?.color ?? "var(--text-faint)", description: l?.description ?? "" }} />;
        }
        if ((m = part.match(/^%"([^"]*)"$/))) {
          const ms = milestones?.find((x) => x.title === m![1]);
          return <MilestoneChip key={i} web={web} id={ms?.id} title={m[1]} />;
        }
        if ((m = part.match(/^([!#])(\d+)$/))) {
          return (
            <Link key={i} to={`${web}/-/${m[1] === "!" ? "merge_requests" : "issues"}/${m[2]}`}>
              {part}
            </Link>
          );
        }
        if (part.startsWith("@") && part.length > 1) {
          return (
            <Link key={i} to={`/${part.slice(1)}`} className="user-link">
              {part}
            </Link>
          );
        }
        if ((m = part.match(/^`([^`]+)`$/))) {
          return (
            <code key={i} className="ref-chip">
              {m[1]}
            </code>
          );
        }
        if (/^[0-9a-f]{8}$/.test(part)) {
          return (
            <Link key={i} to={`${web}/-/commit/${part}`} className="sha">
              {part}
            </Link>
          );
        }
        return <Fragment key={i}>{part}</Fragment>;
      })}
    </span>
  );
}
