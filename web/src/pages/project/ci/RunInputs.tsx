import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Plus, X } from "lucide-react";
import { useQuery } from "../../../api/query";
import { api, qs, type S } from "../../../api/client";
import { ErrorBox, Field, FieldGroup } from "../../../components/ui";
import { AS_TYPED, Select } from "../../../components/controls";
import type { Ctx } from "../Project";

type ManualInput = S["ManualInput"];

/** Whether a value is one the input takes: what was typed for another branch's version may not be. */
const fits = (i: ManualInput, v: string) =>
  i.kind === "boolean" ? v === "true" || v === "false" : i.kind === "choice" ? i.options.includes(v) : i.kind === "number" ? Number.isFinite(Number(v)) : true;

/** An input's value in the form: what was typed, else its default; undefined, a choice not made. */
function valueOf(i: ManualInput, typed?: string): string | undefined {
  if (typed !== undefined && fits(i, typed)) return typed;
  return i.default ?? { boolean: "false", choice: undefined, number: "", string: "" }[i.kind];
}

/** The inputs to send: not one left at its default, which the server fills in (sent, it would be
 *  a variable too, over the project's of that name), nor one left empty that may be. */
const sentInputs = (inputs: { input: ManualInput; value?: string }[]) =>
  inputs.flatMap(({ input: i, value }) => {
    const always = i.required && i.default == null;
    return value === undefined || (!always && value === valueOf(i)) ? [] : [{ key: i.name, value }];
  });

/** A workflow's input: a box to check, a list to choose from, or a field; its description under it.
 *  `refused`: the value it was saved with, which the workflow no longer takes. */
function InputField({ input: i, value, refused, onChange }: { input: ManualInput; value: string | undefined; refused?: string; onChange: (v: string | undefined) => void }) {
  const { t } = useTranslation("ci");
  const hint = refused !== undefined ? t("run.refused", { value: refused }) : i.description;
  if (i.kind === "boolean") {
    return (
      <div className="field">
        <label className="check">
          <input type="checkbox" checked={value === "true"} onChange={(e) => onChange(String(e.target.checked))} /> {i.name}
        </label>
        {hint && <span className="hint">{hint}</span>}
      </div>
    );
  }
  // a number emptied of its default would be its default again
  const needed = i.required || (i.kind === "number" && i.default != null);
  return (
    <Field label={needed ? i.name : t("run.optional", { name: i.name })} hint={hint}>
      {i.kind === "choice" ? (
        // by its place in the list: "" is an option like another, none chosen is not one
        <Select
          value={value === undefined ? "" : String(i.options.indexOf(value))}
          onChange={(at) => onChange(at === "" ? undefined : i.options[Number(at)])}
          options={[
            ...(i.default != null && value !== undefined ? [] : [{ value: "", label: t(needed || refused !== undefined ? "run.choose" : "run.none") }]),
            ...i.options.map((o, at) => ({ value: String(at), label: o || '""' })),
          ]}
        />
      ) : (
        <input {...AS_TYPED} type={i.kind === "number" ? "number" : "text"} step="any" required={needed} value={value ?? ""} onChange={(e) => onChange(e.target.value)} />
      )}
    </Field>
  );
}

/** Rows of key/value inputs (pipeline and schedule variables). */
function VariableRows({ rows, setRows }: { rows: { key: string; value: string }[]; setRows: (r: { key: string; value: string }[]) => void }) {
  const { t } = useTranslation("ci");
  return (
    <div className="stack" style={{ gap: 6 }}>
      {rows.map((r, i) => (
        <div className="row" key={i}>
          <input className="grow" placeholder={t("variables.key")} value={r.key} aria-label={t("variables.name_label")} onChange={(e) => setRows(rows.map((x, j) => (j === i ? { ...x, key: e.target.value } : x)))} style={{ fontFamily: "var(--mono)", maxWidth: 220 }} />
          <input className="grow" placeholder={t("variables.value")} value={r.value} aria-label={t("variables.value_label")} onChange={(e) => setRows(rows.map((x, j) => (j === i ? { ...x, value: e.target.value } : x)))} />
          <button type="button" className="icon-btn" aria-label={t("variables.remove")} onClick={() => setRows(rows.filter((_, j) => j !== i))}>
            <X size={15} />
          </button>
        </div>
      ))}
      <div>
        <button type="button" className="btn small" onClick={() => setRows([...rows, { key: "", value: "" }])}>
          <Plus size={14} /> {t("variables.add")}
        </button>
      </div>
    </div>
  );
}

/** `saved`: it came with the schedule, edited here or not. */
type Row = { key: string; value: string; saved?: true };

/** Every workflow that runs by hand, in the list of them. */
const ALL = "";

/** The workflows of a branch or a tag that run by hand. */
export const manualQuery = (pid: number, gitRef: string) => ({
  queryKey: ["manual-workflows", pid, gitRef],
  queryFn: () => api.get<S["ManualWorkflow"][]>(`/projects/${pid}/manual_workflows${qs({ ref: gitRef })}`),
});

/** What a run by hand asks for, of the workflows of `gitRef`: which one, its inputs, and variables.
 *  `saved`: what a schedule has; `several`: it may run them all, as a schedule does (`workflow` null). */
export function useRunInputs(ctx: Ctx, gitRef: string, saved?: { workflow?: string | null; variables: Row[] }, several = false) {
  // read again each time the form opens: a push may have changed them
  const q = useQuery({ ...manualQuery(ctx.p.id, gitRef), staleTime: 0 });
  const [file, setFile] = useState(saved && (saved.workflow ?? ALL));
  // by workflow and input: choosing another one or another branch, then back, loses nothing
  const [typed, setTyped] = useState<Record<string, string | undefined>>({});
  const [rows, setRows] = useState<Row[]>((saved?.variables ?? []).map((r) => ({ ...r, saved: true })));
  const list = q.data ?? [];
  const all = file === ALL;
  // the one a schedule runs, not there: said, never another in its place
  const gone = q.data && several && file && !list.some((w) => w.file === file) ? file : undefined;
  const workflow = all || gone ? undefined : (list.find((w) => w.file === file) ?? list.find((w) => !w.error) ?? list[0]);
  // the saved variables that are inputs of this workflow are its fields' values, not rows
  const isInput = (r: Row) => !!r.saved && !!workflow?.inputs.some((i) => i.name === r.key);
  const inputs = (workflow?.inputs ?? []).map((i) => {
    const key = `${workflow?.file} ${i.name}`;
    // of two rows of a name, the server takes the last
    const was = key in typed ? undefined : rows.filter((r) => isInput(r) && r.key === i.name).at(-1)?.value;
    // a saved value the workflow no longer takes: to choose again, its default is not what was saved
    const refused = was !== undefined && !fits(i, was) ? was : undefined;
    const value = refused !== undefined ? undefined : valueOf(i, was ?? typed[key]);
    return { key, input: i, value, refused, set: (v?: string) => setTyped({ ...typed, [key]: v }) };
  });
  // a list, unlike a field, does not say by itself that it must be filled
  const unchosen = inputs.some((f) => f.refused !== undefined || (f.input.required && f.value === undefined));
  return {
    q,
    list,
    all,
    gone,
    workflow,
    several,
    setFile,
    inputs,
    rows: rows.filter((r) => !isInput(r)),
    setRows: (shown: Row[]) => setRows([...rows.filter(isInput), ...shown]),
    /** There is something to run, and what it needs is chosen. */
    ready: !unchosen && (all ? list.length > 0 : !!workflow && !workflow.error),
    unchosen,
    /** The request's part. */
    sent: () => ({
      workflow: all ? null : (workflow?.file ?? file),
      variables: [...rows.filter((r) => r.key && !isInput(r)).map(({ key, value }) => ({ key, value })), ...sentInputs(inputs)],
    }),
  };
}

/** The fields of [`useRunInputs`]; `hint`: what the variables are for. */
export function RunInputs({ run, hint }: { run: ReturnType<typeof useRunInputs>; hint: string }) {
  const { t } = useTranslation("ci");
  const { list, workflow, gone } = run;
  const options = [
    ...(run.several ? [{ value: ALL, label: t("run.all") }] : []),
    ...(gone ? [{ value: gone, label: gone }] : []),
    ...list.map((w) => ({ value: w.file, label: w.name })),
  ];
  return (
    <>
      <ErrorBox error={run.q.error} />
      {run.q.data && list.length === 0 && <div className="alert warn">{t("run.no_workflow")}</div>}
      {list.length > 0 && options.length > 1 && (
        <Field label={t("header.workflow")}>
          <Select value={run.all ? ALL : (gone ?? workflow?.file ?? ALL)} onChange={run.setFile} options={options} />
        </Field>
      )}
      {gone && list.length > 0 && <div className="alert warn">{t("run.gone", { file: gone })}</div>}
      <ErrorBox error={workflow?.error} />
      {run.inputs.map((i) => (
        <InputField key={i.key} input={i.input} value={i.value} refused={i.refused} onChange={i.set} />
      ))}
      <FieldGroup label={t("variables.title")} hint={hint}>
        <VariableRows rows={run.rows} setRows={run.setRows} />
      </FieldGroup>
    </>
  );
}
