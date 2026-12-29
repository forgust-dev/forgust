import { useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { CircleDot, GitMerge, Pencil, Plus, Trash2 } from "lucide-react";
import { api, type S } from "../../api/client";
import { useQueryClient } from "../../api/query";
import { LabelChip, useLabels } from "../../components/labels";
import { useListAddress } from "../../components/listAddress";
import { FormDialog, useJustAdded } from "../../components/FormDialog";
import { Card, Empty, ErrorBox, Field, FieldGroup, ListHead, Q, SearchField, useNamed } from "../../components/ui";
import { useConfirm } from "../../shell/dialog";
import { useToast } from "../../shell/toast";
import type { Ctx } from "./Project";

type L = S["LabelWithCounts"];

/** What a label's name says it is about: what is before its last `::` (`priority::high`, as its chip draws
 *  it), else before its first `/` or `:` (`area/cart`, `type: bug`, as those imported often are). */
function subjectOf(name: string): string | null {
  const cut = name.lastIndexOf("::");
  const at = cut > 0 ? cut : name.search(/[/:]/);
  return at > 0 && /[^\s/:]/.test(name.slice(at)) ? name.slice(0, at).trim() : null;
}

/** The labels by what they are about, each subject that two or more share, then the others. */
function bySubject(all: L[]): { subject: string | null; labels: L[] }[] {
  const subjects = [...new Set(all.map((l) => subjectOf(l.name)))].filter((s) => s !== null).sort((a, b) => a.localeCompare(b));
  const shared = subjects.map((subject) => ({ subject, labels: all.filter((l) => subjectOf(l.name) === subject) })).filter((g) => g.labels.length > 1);
  const others = all.filter((l) => !shared.some((g) => g.labels.includes(l)));
  return others.length > 0 ? [...shared, { subject: null, labels: others }] : shared;
}

export function LabelsPage({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["issues", "common"]);
  const qc = useQueryClient();
  const labels = useLabels(ctx.p.id);
  const { typed, setTyped } = useListAddress();
  const [editing, setEditing] = useState<number | "new" | null>(null);
  const fresh = useJustAdded();
  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["issues", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["issue", ctx.p.id] });
    return qc.invalidateQueries({ queryKey: ["labels", ctx.p.id] });
  };
  const target = typeof editing === "number" ? labels.data?.find((l) => l.id === editing) : undefined;
  const close = () => setEditing(null);
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed(t("labels.title"));
  const addLabel = ctx.p.can_push && (
    <button className="btn primary" onClick={() => setEditing("new")}>
      <Plus size={14} /> {t("labels.add_a")}
    </button>
  );
  return (
    <div className="stack list-page">
      <ListHead title={t("labels.title")} sub={t("labels.sub")}>
        {!named && addLabel}
      </ListHead>
      <FormDialog open={editing != null} onClose={close} title={t(editing === "new" ? "labels.add_a" : "labels.edit_title")}>
        {(editing === "new" || target) && (
          <LabelForm
            key={String(editing)}
            ctx={ctx}
            label={target}
            onCancel={close}
            onSaved={(name) => {
              fresh.mark(name);
              close();
              refresh();
            }}
          />
        )}
      </FormDialog>
      <div className="list-toolbar plain">
        <SearchField value={typed} onChange={setTyped} placeholder={t("labels.filter")} />
        {named && addLabel && <div className="toolbar-end">{addLabel}</div>}
      </div>
      <Q q={labels}>
        {(all) => {
          if (all.length === 0) return ctx.p.can_push ? <UsualLabels ctx={ctx} onAdded={refresh} /> : <Empty>{t("labels.none")}</Empty>;
          const term = typed.trim().toLowerCase();
          const matches = (l: L) => l.name.toLowerCase().includes(term) || l.description.toLowerCase().includes(term);
          const groups = bySubject(all);
          const shown = groups.map((g) => ({ ...g, labels: g.labels.filter(matches) })).filter((g) => g.labels.length > 0);
          if (shown.length === 0) return <Empty>{t("labels.no_match")}</Empty>;
          return shown.map(({ subject, labels }) => (
            <section key={subject ?? ""} className="stack label-group" aria-label={subject ?? t("labels.others")}>
              {groups.length > 1 && <h2 className="section-title">{subject ?? t("labels.others")}</h2>}
              <div className="list rows">
                {labels.map((l) => (
                  <LabelRow key={l.id} ctx={ctx} l={l} fresh={fresh.fresh(l.name)} onEdit={() => setEditing(l.id)} onDeleted={refresh} />
                ))}
              </div>
            </section>
          ));
        }}
      </Q>
    </div>
  );
}

function LabelRow({ ctx, l, fresh, onEdit, onDeleted }: { ctx: Ctx; l: L; fresh: string; onEdit: () => void; onDeleted: () => void }) {
  const { t } = useTranslation(["issues", "common"]);
  const toast = useToast();
  const confirm = useConfirm();
  const on = `label=${encodeURIComponent(l.name)}`;
  const issues = t("labels.open_issues", { count: l.open_issues });
  const mrs = t("labels.open_mrs", { count: l.open_merge_requests });
  const remove = async () => {
    const ok = await confirm({
      title: t("labels.delete_title", { name: l.name }),
      body: t("labels.delete_body"),
      action: t("labels.delete_action"),
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(`/projects/${ctx.p.id}/labels/${l.id}`);
      onDeleted();
    } catch (e) {
      toast.error(e);
    }
  };
  return (
    <div className={`item label-row${fresh}`}>
      <div className="label-row-name">
        <LabelChip label={l} />
      </div>
      <span className="grow muted small label-row-says">{l.description}</span>
      {/* what is open with it, a click away */}
      <span className="label-row-counts">
        {l.open_issues > 0 && (
          <Link className="label-row-count" to={`${ctx.web}/-/issues?${on}`} title={issues} aria-label={issues}>
            <CircleDot size={14} aria-hidden /> {l.open_issues}
          </Link>
        )}
        {l.open_merge_requests > 0 &&
          (ctx.p.can_read_code ? (
            <Link className="label-row-count mrs" to={`${ctx.web}/-/merge_requests?${on}`} title={mrs} aria-label={mrs}>
              <GitMerge size={14} aria-hidden /> {l.open_merge_requests}
            </Link>
          ) : (
            <span className="label-row-count mrs" title={mrs}>
              <GitMerge size={14} role="img" aria-label={mrs} /> {l.open_merge_requests}
            </span>
          ))}
        {l.open_issues + l.open_merge_requests === 0 && <span className="label-row-unused">{t("labels.nothing_open")}</span>}
      </span>
      {ctx.p.can_push && (
        <>
          <button className="icon-btn" aria-label={t("labels.edit", { name: l.name })} title={t("common:actions.edit")} onClick={onEdit}>
            <Pencil size={15} />
          </button>
          <button className="icon-btn" aria-label={t("labels.delete", { name: l.name })} title={t("common:actions.delete")} onClick={remove}>
            <Trash2 size={15} />
          </button>
        </>
      )}
    </div>
  );
}

/** What most projects sort by: named as they are everywhere, said in the reader's language. */
const USUAL = [
  { name: "bug", color: "#ef4444", says: "labels.usual.bug" },
  { name: "feature", color: "#22c55e", says: "labels.usual.feature" },
  { name: "documentation", color: "#0ea5e9", says: "labels.usual.documentation" },
  { name: "good first issue", color: "#a855f7", says: "labels.usual.first" }, // not words: a label's name
  { name: "priority::high", color: "#f97316", says: "labels.usual.high" },
  { name: "priority::low", color: "#64748b", says: "labels.usual.low" },
] as const;

/** A project without labels is offered the usual ones, to take as they are or without some. */
function UsualLabels({ ctx, onAdded }: { ctx: Ctx; onAdded: () => Promise<unknown> }) {
  const { t } = useTranslation("issues");
  const toast = useToast();
  const [left, setLeft] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const taken = USUAL.filter((u) => !left.includes(u.name));
  const add = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      for (const { name, color, says } of taken) await api.post(`/projects/${ctx.p.id}/labels`, { name, color, description: t(says) });
    } catch (err) {
      toast.error(err);
    }
    // those that went through, if not all: the list takes this one's place, the button never waits for a second press
    await onAdded();
    setBusy(false);
  };
  return (
    <Card>
      <form className="stack usual-labels" onSubmit={add}>
        <div>
          <h2>{t("labels.usual.title")}</h2>
          <p className="muted small">{t("labels.usual.sub")}</p>
        </div>
        <div className="usual-labels-list">
          {USUAL.map(({ name, color, says }) => (
            <label key={name} className="check">
              <input type="checkbox" checked={!left.includes(name)} onChange={(e) => setLeft(e.target.checked ? left.filter((n) => n !== name) : [...left, name])} />
              <LabelChip label={{ name, color, description: "" }} />
              <span className="muted">{t(says)}</span>
            </label>
          ))}
        </div>
        <button className="btn primary" disabled={busy || taken.length === 0} aria-busy={busy}>
          {t("labels.usual.add", { count: taken.length })}
        </button>
      </form>
    </Card>
  );
}

const SWATCHES = ["#6366f1", "#0ea5e9", "#14b8a6", "#22c55e", "#eab308", "#f97316", "#ef4444", "#ec4899", "#a855f7", "#64748b"];

/** A label to add or change, in its window: its chip shows as it is typed. */
function LabelForm({ ctx, label, onSaved, onCancel }: { ctx: Ctx; label?: L; onSaved: (name: string) => void; onCancel: () => void }) {
  const { t } = useTranslation(["issues", "common"]);
  const [name, setName] = useState(label?.name ?? "");
  const [color, setColor] = useState(label?.color ?? SWATCHES[Math.floor(Math.random() * SWATCHES.length)]);
  const [description, setDescription] = useState(label?.description ?? "");
  const [error, setError] = useState<unknown>(null);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    try {
      if (label) await api.put(`/projects/${ctx.p.id}/labels/${label.id}`, { name, color, description });
      else await api.post(`/projects/${ctx.p.id}/labels`, { name, color, description });
      onSaved(name.trim());
    } catch (err) {
      setError(err);
    }
  };
  return (
    <form className="stack" onSubmit={submit}>
      <ErrorBox error={error} />
      <Field label={t("labels.name")} hint={t("labels.name_hint")}>
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder={t("labels.name_example")} />
      </Field>
      <Field label={t("labels.description")}>
        <input value={description} onChange={(e) => setDescription(e.target.value)} placeholder={t("labels.description_example")} />
      </Field>
      <FieldGroup label={t("labels.color")}>
        <div className="swatches">
          {SWATCHES.map((s) => (
            <button key={s} type="button" className={`swatch ${s === color ? "on" : ""}`} style={{ background: s }} aria-label={s} aria-pressed={s === color} onClick={() => setColor(s)} />
          ))}
          <input className="swatch-hex" value={color} onChange={(e) => setColor(e.target.value)} aria-label={t("labels.hex")} />
        </div>
      </FieldGroup>
      <div className="modal-actions">
        <span className="grow">{name.trim() && <LabelChip label={{ name: name.trim(), color: /^#[0-9a-f]{6}$/i.test(color) ? color : "var(--text-faint)", description }} />}</span>
        <button type="button" className="btn" onClick={onCancel}>
          {t("common:actions.cancel")}
        </button>
        <button className="btn primary" disabled={!name.trim()}>
          {label ? t("common:actions.save") : t("labels.add")}
        </button>
      </div>
    </form>
  );
}
