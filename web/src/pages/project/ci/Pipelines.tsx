import { useLayoutEffect, useState, type FormEvent } from "react";
import { Link, useLocation, useNavigate, useSearchParams } from "react-router-dom";
import type { TFunction } from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, queryOptions, useAhead, useQuery, useQueryClient } from "../../../api/query";
import { Clock3, GitBranch, Play, RotateCcw, Server, ServerOff, Square, Tag, Timer, Plus, X, Shield } from "lucide-react";
import { api, qs, refLink, type S } from "../../../api/client";
import { ago, moment } from "../../../words";
import { Empty, ErrorBox, Field, FieldGroup, FilterTabs, ListHead, Q, SearchField, useNamed, useWaiting, useDebounced, useListed, Tabs } from "../../../components/ui";
import { AS_TYPED, Select } from "../../../components/controls";
import { FormActions, FormDialog } from "../../../components/FormDialog";
import { useCiLive } from "../../../shell/live";
import { useMedia } from "../../../shell/media";
import { useAct } from "../../../shell/toast";
import { useConfirmRun } from "../decisions";
import { BrokenCard, brokenBy } from "../broken";
import type { Ctx } from "../Project";
import { PipelineTests, testsOf } from "./Tests";
import { PipeTimeline } from "./Timeline";
import { Lasted, MiniPipeline, RETRYABLE, StatusBadge, StatusIcon, isActive, sourceWord } from "./Status";
import { DecideCard } from "../../../components/decide";
import { useBranches, useTags } from "../Code";
import { usePageTitle } from "../../../shell/title";
import { StateMark, mrLook } from "../../../components/states";
import { DetailHead } from "../../../components/DetailHead";
import { share } from "./phases";

/** Forgust's own pipelines (the server's `is_system_source`): they run on a
 *  merge request's commit, but are not its CI. */
const SYSTEM_SOURCES = new Set(["renovate", "security", "ai_review", "sbom"]);
export const isSystemPipeline = (p: { source: string }) => SYSTEM_SOURCES.has(p.source);


/** A pipeline in the list. */
/** A pipeline in the list; `workflow`: its workflow's name too, where the list holds several. */
export function PipelineRow({ ctx, p, workflow }: { ctx: Ctx; p: S["PipelineSummary"]; workflow?: boolean }) {
  const { t } = useTranslation("ci");
  const to = `${ctx.web}/-/pipelines/${p.iid}`;
  return (
    <div className="item pipeline-row">
      <div className="pipeline-row-status">
        <StatusBadge status={p.status} to={to} />
        {p.duration != null && (
          <span className="row-meta">
            <Timer size={12} /> <Lasted of={p} />
          </span>
        )}
      </div>
      {/* on a phone its state is its icon, as an issue's, and its time one of its facts */}
      <Link to={to} className="row-icon narrow-only">
        <StatusIcon status={p.status} />
      </Link>
      <div className="grow" style={{ minWidth: 0 }}>
        <Link to={to} className="row-title">
          <span className="ellipsis">{p.commit_title || p.sha.slice(0, 8)}</span>
        </Link>
        <div className="row-meta">
          <span>#{p.iid}</span>
          <Link to={refLink(ctx.web, "tree", p.ref)} className="ref-chip small">
            {p.tag ? <Tag size={11} /> : <GitBranch size={11} />}
            {p.ref}
          </Link>
          <Link to={`${ctx.web}/-/commit/${p.sha}`} className="sha">
            {p.sha.slice(0, 8)}
          </Link>
          {p.duration != null && (
            <span className="narrow-only">
              <Lasted of={p} />
            </span>
          )}
          {/* two pipelines of one push differ by it */}
          {workflow && p.workflow && <span title={p.workflow_file || undefined}>{p.workflow}</span>}
          <span>{sourceWord(p.source)}</span>
          {p.username && <span>{t("by", { name: p.username })}</span>}
          <span>{ago(p.created_at)}</span>
        </div>
        {p.yaml_errors && <div className="small" style={{ color: "var(--danger)" }}>{p.yaml_errors}</div>}
      </div>
      <MiniPipeline columns={p.columns} to={to} />
    </div>
  );
}

/** Pipeline states that wait for runners to take their jobs. */
const WAITING = ["created", "pending", "running", "preparing", "waiting_for_resource"];

/** The CI/CD settings' request: the project's runners, its groups' and the instance's. */
const runnersOf = (ctx: Ctx) =>
  queryOptions({
    queryKey: ["runners", `/projects/${ctx.p.id}/runners`],
    queryFn: () => api.get<S["RunnerDto"][]>(`/projects/${ctx.p.id}/runners`),
    enabled: ctx.p.can_admin,
    retry: false,
  });

/**
 * The list's emphasized card, for maintainers: pipelines wait and no runner the
 * project may use is online, so nothing will run (a "running" one there only
 * waits). None when a runner is online, or nothing waits.
 */
function NoRunner({ ctx, list }: { ctx: Ctx; list: S["PipelineSummary"][] }) {
  const { t } = useTranslation("ci");
  const rs = useQuery(runnersOf(ctx)).data;
  if (!rs) return null;
  if (rs.some((r) => r.status === "online")) return null;
  const waiting = list.filter((p) => WAITING.includes(p.status)).length;
  if (waiting === 0) return null;
  return (
    <DecideCard
      label={t("no_runner.label")}
      late
      eyebrow={
        <>
          <ServerOff size={14} aria-hidden /> {t("no_runner.nothing_runs")}
        </>
      }
      title={t("no_runner.waiting", { count: waiting })}
      sub={rs.length === 0 ? t("no_runner.none") : t("no_runner.offline", { count: rs.length })}
      actions={
        <Link className="btn run" to={`${ctx.web}/-/settings/ci_cd`}>
          <Server size={14} /> {t("no_runner.set_up")}
        </Link>
      }
      rows={rs.slice(0, 4).map((r) => ({
        key: String(r.id),
        tone: "warn" as const,
        icon: <Server size={15} className="row-ic" />,
        text: r.description || t("runner.title", { id: r.id }),
        aside: r.status === "paused" ? t("no_runner.paused") : r.contacted_at ? t("seen", { when: ago(r.contacted_at) }) : t("no_runner.never"),
      }))}
    />
  );
}

/** The states a list of pipelines shows (`?status=`), and the word of each (`filter.<it>`). */
const STATES = [
  { value: "", word: "all" },
  { value: "running", word: "running" },
  { value: "pending", word: "pending" },
  { value: "success", word: "passed" },
  { value: "failed", word: "failed" },
  { value: "canceled", word: "canceled" },
  { value: "manual", word: "manual" },
] as const;

/** The history entry of the window opened from the list itself: closing it goes back to that one. */
const OVER_LIST = "over-list";

/** `run`: the list, and the window that runs one over it (`/-/pipelines/new`). */
export function PipelineList({ ctx, run: running }: { ctx: Ctx; run?: boolean }) {
  const { t } = useTranslation("ci");
  useCiLive(ctx.p.id);
  const nav = useNavigate();
  const { state: from, search: filters } = useLocation();
  const overList = from === OVER_LIST;
  // the state is in the address: a reload, Back or a link keeps it
  const [params, setParams] = useSearchParams();
  const status = STATES.find((s) => s.value === params.get("status"))?.value ?? "";
  const setStatus = (v: string) => setParams(v ? { status: v } : {}, { replace: true });
  const [search, setSearch] = useState("");
  // a request once typing pauses, not per key
  const gitRef = useDebounced(search.trim(), 250);
  const q = useQuery({
    queryKey: ["pipelines", ctx.p.id, status, gitRef],
    queryFn: () => api.get<S["PipelineSummary"][]>(`/projects/${ctx.p.id}/pipelines${qs({ status, ref: gitRef, per_page: 50 })}`),
    placeholderData: keepPreviousData,
  });
  const listed = useListed(q, !!(status || gitRef));
  useAhead(runnersOf(ctx));
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed(t("pipelines_title"));
  const run = ctx.p.can_push && (
    // the list behind the window stays filtered
    <Link className="btn primary" to={`${ctx.web}/-/pipelines/new${filters}`} state={OVER_LIST}>
      <Play size={15} /> {t("run_pipeline")}
    </Link>
  );
  // closed, the list is as it was: its own address again, not once more in the history
  const close = () => (overList ? nav(-1) : nav(`${ctx.web}/-/pipelines`, { replace: true }));
  return (
    <div className="stack list-page">
      {/* Schedules is beside Pipelines in its menu (shell/navItems.tsx) */}
      <ListHead title={t("pipelines_title")}>{!named && run}</ListHead>
      <FormDialog open={!!running && ctx.p.can_push} onClose={close} title={t("run_pipeline")}>
        <RunForm ctx={ctx} onCancel={close} />
      </FormDialog>
      <div className="list-toolbar">
        <FilterTabs
          label={t("status_title")}
          value={status}
          onChange={setStatus}
          options={STATES.map(({ value, word }) => ({ value, label: t(`filter.${word}`) }))}
        />
        {/* the search and the button keep together as the row wraps */}
        <div className="toolbar-end">
          <SearchField value={search} onChange={setSearch} placeholder={t("filter.ref")} />
          {named && run}
        </div>
      </div>
      <Q q={q}>
        {(list) =>
          list.length === 0 ? (
            <Empty>
              {listed ? (
                t("filter.no_match")
              ) : (
                // how to set it up, for who can: a workflow is pushed, a runner registered in the settings
                <>
                  {t("empty.none")}
                  {ctx.p.can_push && (
                    <>
                      {" "}
                      <Trans t={t} i18nKey={ctx.p.can_admin ? "empty.register" : "empty.push"} components={{ code: <code />, a: <Link to={`${ctx.web}/-/settings/ci_cd`} /> }} />
                    </>
                  )}
                </>
              )}
            </Empty>
          ) : (
            <>
              <NoRunner ctx={ctx} list={list} />
              <div className="list rows">
                {list.map((p) => (
                  <PipelineRow key={p.id} ctx={ctx} p={p} workflow={new Set(list.map((x) => x.workflow)).size > 1} />
                ))}
              </div>
            </>
          )
        }
      </Q>
    </div>
  );
}

/** Rows of key/value inputs (pipeline and schedule variables). */
export function VariableRows({ rows, setRows }: { rows: { key: string; value: string }[]; setRows: (r: { key: string; value: string }[]) => void }) {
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
const sentInputs = (inputs: ManualInput[], valueIn: (i: ManualInput) => string | undefined) =>
  inputs.flatMap((i) => {
    const value = valueIn(i);
    const always = i.required && i.default == null;
    return value === undefined || (!always && value === valueOf(i)) ? [] : [{ key: i.name, value }];
  });

/** A workflow's input: a box to check, a list to choose from, or a field; its description under it. */
function InputField({ input: i, value, onChange }: { input: ManualInput; value: string | undefined; onChange: (v: string | undefined) => void }) {
  const { t } = useTranslation("ci");
  if (i.kind === "boolean") {
    return (
      <div className="field">
        <label className="check">
          <input type="checkbox" checked={value === "true"} onChange={(e) => onChange(String(e.target.checked))} /> {i.name}
        </label>
        {i.description && <span className="hint">{i.description}</span>}
      </div>
    );
  }
  // a number emptied of its default would be its default again
  const needed = i.required || (i.kind === "number" && i.default != null);
  return (
    <Field label={needed ? i.name : t("run.optional", { name: i.name })} hint={i.description}>
      {i.kind === "choice" ? (
        // by its place in the list: "" is an option like another, none chosen is not one
        <Select
          value={value === undefined ? "" : String(i.options.indexOf(value))}
          onChange={(at) => onChange(at === "" ? undefined : i.options[Number(at)])}
          options={[
            ...(i.default != null ? [] : [{ value: "", label: t(i.required ? "run.choose" : "run.none") }]),
            ...i.options.map((o, at) => ({ value: String(at), label: o || '""' })),
          ]}
        />
      ) : (
        <input {...AS_TYPED} type={i.kind === "number" ? "number" : "text"} step="any" required={needed} value={value} onChange={(e) => onChange(e.target.value)} />
      )}
    </Field>
  );
}

/** Run a pipeline: the branch or the tag it is for (`?ref=` chooses it), the workflow when several
 *  can be run by hand, its inputs, and variables if any. */
function RunForm({ ctx, onCancel }: { ctx: Ctx; onCancel: () => void }) {
  const { t } = useTranslation("ci");
  const nav = useNavigate();
  const [params] = useSearchParams();
  const branches = useBranches(ctx);
  const tags = useTags(ctx);
  const [gitRef, setRef] = useState(params.get("ref") ?? ctx.p.default_branch ?? "main");
  const workflows = useQuery({
    queryKey: ["manual-workflows", ctx.p.id, gitRef],
    queryFn: () => api.get<S["ManualWorkflow"][]>(`/projects/${ctx.p.id}/manual_workflows${qs({ ref: gitRef })}`),
    // read again each time the form opens: a push may have changed them
    staleTime: 0,
  });
  const [file, setFile] = useState("");
  // by workflow and input: choosing another one or another branch, then back, loses nothing
  const [typed, setTyped] = useState<Record<string, string | undefined>>({});
  const [rows, setRows] = useState<{ key: string; value: string }[]>([]);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const list = workflows.data ?? [];
  const workflow = list.find((w) => w.file === file) ?? list.find((w) => !w.error) ?? list[0];
  const keyOf = (i: ManualInput) => `${workflow?.file} ${i.name}`;
  const valueIn = (i: ManualInput) => valueOf(i, typed[keyOf(i)]);
  // a list, unlike a field, does not say by itself that it must be filled
  const unchosen = workflow?.inputs.some((i) => i.required && valueIn(i) === undefined);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!workflow) return;
    setBusy(true);
    setError(null);
    try {
      const p = await api.post<S["PipelineDetail"]>(`/projects/${ctx.p.id}/pipelines`, {
        ref: gitRef,
        workflow: workflow.file,
        variables: [...rows.filter((r) => r.key), ...sentInputs(workflow.inputs, valueIn)],
      });
      // in place of the window's address: Back, from the pipeline, is the list
      nav(`${ctx.web}/-/pipelines/${p.iid}`, { replace: true });
    } catch (err) {
      setError(err);
      setBusy(false);
    }
  };
  return (
    <form className="stack" onSubmit={submit}>
      <ErrorBox error={error ?? workflows.error} />
      <Field label={t("run.ref")}>
        <Select
          value={gitRef}
          onChange={setRef}
          options={[
            ...(branches.data ?? []).map((b) => ({ value: b.name, label: b.name, group: t("run.branches") })),
            ...(tags.data ?? []).filter((x) => !(branches.data ?? []).some((b) => b.name === x.name)).map((x) => ({ value: x.name, label: x.name, group: t("tags") })),
          ]}
        />
      </Field>
      {workflows.data && !workflow && <div className="alert warn">{t("run.no_workflow")}</div>}
      {workflow && list.length > 1 && (
        <Field label={t("header.workflow")}>
          <Select value={workflow.file} onChange={setFile} options={list.map((w) => ({ value: w.file, label: w.name }))} />
        </Field>
      )}
      <ErrorBox error={workflow?.error} />
      {workflow?.inputs.map((i) => (
        <InputField key={keyOf(i)} input={i} value={valueIn(i)} onChange={(v) => setTyped({ ...typed, [keyOf(i)]: v })} />
      ))}
      <FieldGroup label={t("variables.title")} hint={t("run.variables_hint")}>
        <VariableRows rows={rows} setRows={setRows} />
      </FieldGroup>
      <FormActions label={t("run_pipeline")} busy={busy} disabled={!workflow || !!workflow.error || unchosen} onCancel={onCancel} />
    </form>
  );
}

/** The job the Jobs tab opens on: the first failure, else what runs, else the first job. */
export function pickJob(jobs: S["JobDto"][]): S["JobDto"] | undefined {
  const live = jobs.filter((j) => !j.retried);
  return (
    live.find((j) => j.status === "failed" && !j.allow_failure) ??
    live.find((j) => j.status === "running") ??
    live.find((j) => isActive(j.status)) ??
    live[0]
  );
}

/** Jobs `j` waits for: its `needs`. */
export function upstreamOf(j: S["JobDto"]): Set<string> {
  return new Set(j.needs);
}

/** The jobs that set how long a finished pipeline took, first to last: from the
 *  job that ended last, back through the job each one waited for that ended last.
 *  Empty while a job has not run (or for a pipeline without times). */
export function criticalPath(jobs: S["JobDto"][]): S["JobDto"][] {
  const live = jobs.filter((j) => !j.retried);
  const ran = live.filter((j) => j.started_at && j.finished_at);
  if (ran.length === 0 || live.some((j) => isActive(j.status))) return [];
  const end = (j: S["JobDto"]) => new Date(j.finished_at as string).getTime();
  let cur = ran.reduce((a, b) => (end(b) > end(a) ? b : a));
  const path = [cur];
  for (;;) {
    const up = upstreamOf(cur);
    const before = ran.filter((j) => up.has(j.name) && !path.includes(j));
    if (before.length === 0) break;
    cur = before.reduce((a, b) => (end(b) > end(a) ? b : a));
    path.push(cur);
  }
  return path.reverse();
}

/** The room between two columns, where the lines turn (styles.css: .column-link). */
const COLUMN_GAP = 48;

type Edge = { from: string; to: string; d: string };

/** The lines from each job to the jobs that wait for it, drawn behind the cards:
 *  quiet, until a hovered job lights its own and dims the rest. */
function GraphEdges({ graph, jobs, focus }: { graph: HTMLDivElement | null; jobs: S["JobDto"][]; focus?: string }) {
  const [lines, setLines] = useState<Edge[]>();
  // the lines move only when the jobs or what they wait for do, not with a status
  const shape = jobs.map((j) => `${j.name}:${j.depth}:${j.needs.join(",")}`).join("|");
  // the graph comes as state, not a ref: a child's effects run before its parent's ref is set
  useLayoutEffect(() => {
    const el = graph;
    if (!el) return;
    const measure = () => {
      // stacked on a phone: the cards follow each other, a line would only cross them
      if (getComputedStyle(el).flexDirection === "column") return setLines(undefined);
      const box = el.getBoundingClientRect();
      const ox = el.scrollLeft - box.left - el.clientLeft;
      const oy = el.scrollTop - box.top - el.clientTop;
      const at = new Map<string, DOMRect>();
      el.querySelectorAll<HTMLElement>("[data-job]").forEach((c) => at.set(c.dataset.job!, c.getBoundingClientRect()));
      const edges: Edge[] = [];
      for (const j of jobs) {
        const b = at.get(j.name);
        if (!b) continue;
        for (const u of upstreamOf(j)) {
          const a = at.get(u);
          if (!a) continue;
          const y1 = a.top + a.height / 2 + oy;
          const y2 = b.top + b.height / 2 + oy;
          let d: string;
          if (b.left > a.right) {
            // out of the earlier card, turn in the gap after its column, then straight on
            const x1 = a.right + ox;
            const x2 = b.left + ox;
            const g = Math.min(COLUMN_GAP, x2 - x1);
            d = `M${x1} ${y1}C${x1 + g * 0.6} ${y1} ${x1 + g * 0.4} ${y2} ${x1 + g} ${y2}H${x2}`;
          } else {
            // a need inside one column: a loop along the column's left side
            const x = Math.min(a.left, b.left) + ox;
            d = `M${a.left + ox} ${y1}C${x - 18} ${y1} ${x - 18} ${y2} ${b.left + ox} ${y2}`;
          }
          edges.push({ from: u, to: j.name, d });
        }
      }
      setLines(edges);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    el.querySelectorAll(".column-col").forEach((c) => ro.observe(c));
    return () => ro.disconnect();
  }, [graph, shape]);
  if (!lines) return null;
  const rel = (e: Edge) => (!focus ? "" : e.to === focus ? "up" : e.from === focus ? "down" : "dim");
  // the lit lines last, over the others
  const edges = focus ? [...lines].sort((a, b) => Number(rel(a) !== "dim") - Number(rel(b) !== "dim")) : lines;
  return (
    <svg className="graph-edges" aria-hidden="true">
      {edges.map((e) => (
        <path key={`${e.from}>${e.to}`} d={e.d} className={rel(e)} />
      ))}
    </svg>
  );
}

/** A pipeline and its jobs: what its pages read, and what a job's page waits for. */
export const pipelineQuery = (pid: number, iid: number) =>
  queryOptions({ queryKey: ["pipeline", pid, iid], queryFn: () => api.get<S["PipelineDetail"]>(`/projects/${pid}/pipelines/${iid}`) });

export function usePipeline(ctx: Ctx, iid: number | undefined) {
  useCiLive(ctx.p.id);
  return useQuery({ ...pipelineQuery(ctx.p.id, iid ?? 0), enabled: iid != null });
}

/** Title, actions, facts, the parts it broke and the tabs, shared by the pipeline's views. */
export function PipelineHeader({ ctx, p, tab }: { ctx: Ctx; p: S["PipelineDetail"]; tab: "graph" | "jobs" | "timeline" }) {
  const { t } = useTranslation(["ci", "common"]);
  const qc = useQueryClient();
  // its pages waited for it (brokenBy)
  const broken = useQuery(brokenBy(ctx.p.id, p.iid));
  const run = useAct(() => {
    qc.invalidateQueries({ queryKey: ["pipeline", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["job", ctx.p.id] });
  });
  const send = (what: "cancel" | "retry") => run(() => api.post(`/projects/${ctx.p.id}/pipelines/${p.iid}/${what}`), what === "cancel" ? t("header.canceled") : t("header.retrying"));
  const live = p.jobs.filter((j) => !j.retried);
  // what Retry runs again, named as it is
  const failedJobs = live.filter((j) => j.status === "failed").length;
  const canceledJobs = live.filter((j) => j.status === "canceled").length;
  const retryWhat = t(failedJobs && canceledJobs ? "header.retry_both" : failedJobs ? "header.retry_failed" : "header.retry_canceled");
  const first = pickJob(p.jobs);
  return (
    <div className="stack" style={{ gap: 14 }}>
      <DetailHead
        state={
          <>
            <StatusBadge status={p.status} />
            <span>#{p.iid}</span>
            {/* who and when: what started it, by whom */}
            <span>
              {p.username ? t("header.source_by", { source: sourceWord(p.source), name: p.username }) : sourceWord(p.source)}
            </span>
            <span title={moment(p.created_at)}>{ago(p.created_at)}</span>
          </>
        }
        title={p.commit_title || t("pipeline_title", { iid: p.iid })}
        words={
          <>
            {p.can_run && isActive(p.status) && (
              <button className="btn" onClick={() => send("cancel")}>
                <Square size={14} /> {t("common:actions.cancel")}
              </button>
            )}
            {p.can_run && failedJobs + canceledJobs > 0 && !isActive(p.status) && (
              <button className="btn" onClick={() => send("retry")}>
                <RotateCcw size={14} /> {retryWhat}
              </button>
            )}
            {p.merge_request && (
              <Link
                className="btn"
                to={`${ctx.web}/-/merge_requests/${p.merge_request.iid}`}
                title={p.merge_request.title}
                aria-label={t("header.mr_label", { iid: p.merge_request.iid, title: p.merge_request.title })}
              >
                <StateMark look={mrLook(p.merge_request.state)} size={14} /> {t("header.mr", { iid: p.merge_request.iid })}
              </Link>
            )}
          </>
        }
      />
      <div className="pipe-summary">
        <dl className="facts-bar">
          <div>
            <dt>{t("header.workflow")}</dt>
            <dd>
              {/* Forgust's own workflows are no file of the repository */}
              {p.workflow_file ? (
                <Link to={refLink(ctx.web, "blob", p.sha, p.workflow_file)} title={p.workflow_file}>
                  {p.workflow}
                </Link>
              ) : (
                p.workflow
              )}
            </dd>
          </div>
          <div>
            <dt>{t("header.ref")}</dt>
            <dd className="row wrap" style={{ gap: 6 }}>
              <Link className="ref-chip small" to={refLink(ctx.web, "tree", p.ref)}>
                {p.tag ? <Tag size={11} /> : <GitBranch size={11} />}
                {p.ref}
              </Link>
              <Link to={`${ctx.web}/-/commit/${p.sha}`} className="sha">
                {p.sha.slice(0, 8)}
              </Link>
              {p.protected && (
                <span className="badge">
                  <Shield size={11} aria-hidden /> {t("protected")}
                </span>
              )}
            </dd>
          </div>
          {p.coverage != null && (
            <div>
              <dt>{t("coverage")}</dt>
              <dd className="mono">{share(p.coverage.toFixed(2))}</dd>
            </div>
          )}
          <div>
            <dt>{t("duration")}</dt>
            <dd className="mono timed">
              <Timer size={12} /> {p.duration != null ? <Lasted of={p} /> : "—"}
            </dd>
          </div>
          <div className="grow">
            <dt>{t("jobs_title")}</dt>
            <dd>
              <ColumnDots p={p} />
            </dd>
          </div>
        </dl>
        <ManualCard ctx={ctx} p={p} />
      </div>
      {p.yaml_errors && (
        <div className="alert error">
          <strong>{t("header.could_not_run")}</strong> {p.yaml_errors}
        </div>
      )}
      <BrokenCard web={ctx.web} broken={broken.data} mr={p.merge_request?.state === "opened" ? p.merge_request.iid : undefined} />
      <Tabs
        className="pipeline-tabs"
        items={[
          { to: `${ctx.web}/-/pipelines/${p.iid}`, end: true, on: tab === "graph", label: t("header.graph") },
          first
            ? {
                to: `${ctx.web}/-/jobs/${first.id}`,
                on: tab === "jobs",
                label: (
                  <>
                    {t("jobs_title")} <span className="tab-count">{live.length}</span>
                  </>
                ),
              }
            : { label: t("jobs_title") },
          ...(first ? [{ to: `${ctx.web}/-/pipelines/${p.iid}?view=timeline`, on: tab === "timeline", label: t("timeline_title") }] : []),
        ]}
      />
    </div>
  );
}

/** A manual job the pipeline waits on: the next step is someone's to take, so it
 *  gets the page's emphasized card (the first such job; the graph shows the rest). */
function ManualCard({ ctx, p }: { ctx: Ctx; p: S["PipelineDetail"] }) {
  const { t } = useTranslation("ci");
  const qc = useQueryClient();
  const confirmRun = useConfirmRun();
  const run = useAct(() => qc.invalidateQueries({ queryKey: ["pipeline", ctx.p.id] }));
  const waiting = p.jobs.filter((j) => !j.retried && j.status === "manual");
  if (!p.can_run || waiting.length === 0) return null;
  const j = waiting[0];
  const env = j.environment && j.environment.action === "start" ? j.environment.name : null;
  const play = async () => {
    if (!(await confirmRun(j))) return;
    await run(() => api.post(`/projects/${ctx.p.id}/jobs/${j.id}/play`), t("started_job", { name: j.name }));
  };
  // as tall as the facts beside it: what waits and its button on one line, the why in its tip
  return (
    <section className="manual-card" aria-label={t("manual.waiting")}>
      <div className="manual-text">
        <span className="eyebrow">
          <Clock3 size={14} aria-hidden /> {t("manual.waiting")}
          {waiting.length > 1 && ` · ${t("manual.count", { count: waiting.length })}`}
        </span>
        <h2>{env ? t("manual.deploy", { env }) : t("run_job", { name: j.name })}</h2>
      </div>
      <button
        className="btn run"
        onClick={play}
        aria-label={t("start_job", { name: j.name })}
        title={waiting.length === 1 ? t("manual.hint", { name: j.name }) : t("manual.hint_more", { name: j.name, count: waiting.length - 1 })}
      >
        <Play size={14} /> {t("manual.start")}
      </button>
    </section>
  );
}

/** One dot per job, grouped by column. */
function ColumnDots({ p }: { p: S["PipelineDetail"] }) {
  const { t } = useTranslation("ci");
  const live = p.jobs.filter((j) => !j.retried);
  return (
    <span className="column-dots">
      {p.columns.map((depth, i) => (
        <span key={depth} className="row" style={{ gap: 4 }}>
          {i > 0 && <span className="column-dots-sep" />}
          {live
            .filter((j) => j.depth === depth)
            .map((j) => (
              <span key={j.id} className={`dot st-${j.status === "failed" && j.allow_failure ? "warn" : j.status}`} title={t("named", { name: j.name, what: t(`raw.${j.status as "success"}`, { defaultValue: j.status }) })} />
            ))}
        </span>
      ))}
    </span>
  );
}

export function JobCard({ ctx, j, canRun, rel, onHover }: { ctx: Ctx; j: S["JobDto"]; canRun: boolean; rel?: "focus" | "up" | "down" | "dim" | "critical"; onHover?: (name: string | null) => void }) {
  const { t } = useTranslation("ci");
  const qc = useQueryClient();
  const confirmRun = useConfirmRun();
  const run = useAct(() => qc.invalidateQueries({ queryKey: ["pipeline", ctx.p.id] }));
  const send = async (what: "retry" | "play" | "cancel") => {
    if (what === "play" && !(await confirmRun(j))) return;
    await run(() => api.post(`/projects/${ctx.p.id}/jobs/${j.id}/${what}`), t(what === "retry" ? "retrying_job" : what === "play" ? "started_job" : "canceling_job", { name: j.name }));
  };
  const action =
    !canRun || j.retried ? null : j.status === "manual" || j.status === "scheduled" ? (
      <button className="icon-btn small-icon" title={t("run_job", { name: j.name })} aria-label={t("run_job", { name: j.name })} onClick={() => send("play")}>
        <Play size={14} />
      </button>
    ) : isActive(j.status) ? (
      <button className="icon-btn small-icon" title={t("cancel_job", { name: j.name })} aria-label={t("cancel_job", { name: j.name })} onClick={() => send("cancel")}>
        <Square size={13} />
      </button>
    ) : RETRYABLE.includes(j.status) ? (
      <button className="icon-btn small-icon" title={t("retry_job", { name: j.name })} aria-label={t("retry_job", { name: j.name })} onClick={() => send("retry")}>
        <RotateCcw size={14} />
      </button>
    ) : null;
  return (
    <div
      className={`job-card ${j.retried ? "retried" : ""} ${j.status === "manual" ? "manual" : ""} ${rel ?? ""}`}
      data-job={j.retried ? undefined : j.name}
      onMouseEnter={() => onHover?.(j.name)}
      onMouseLeave={() => onHover?.(null)}
      onFocus={() => onHover?.(j.name)}
      onBlur={() => onHover?.(null)}
    >
      <StatusIcon status={j.status} allowFailure={j.allow_failure} />
      {/* the name gets the whole first line; what else there is goes below */}
      <div className="job-main">
        <Link to={`${ctx.web}/-/jobs/${j.id}`} className="job-name" title={j.name}>
          {j.name}
        </Link>
        <div className="job-meta">
            {/* the job it waits for, by name (and how many more): a count said nothing */}
            {j.needs.length > 0 && (
              <span className="needs-mark" title={t("card.runs_after", { names: j.needs.join(", ") })}>
                {t("after", { name: j.needs[0] })}
                {j.needs.length > 1 && ` +${j.needs.length - 1}`}
              </span>
            )}
            {j.environment && j.environment.action === "start" && (
              <span className="needs-mark env" title={t("card.deploys_to", { env: j.environment.name })}>
                {j.environment.name}
              </span>
            )}
            {j.duration != null && (
              <span className="faint mono">
                <Lasted of={j} />
              </span>
            )}
          </div>
      </div>
      {action}
    </div>
  );
}

function columnSummary(t: TFunction<"ci">, jobs: S["JobDto"][]) {
  const n = (f: (j: S["JobDto"]) => boolean) => jobs.filter(f).length;
  const parts: string[] = [];
  const ok = n((j) => j.status === "success");
  const failed = n((j) => j.status === "failed" && !j.allow_failure);
  const allowed = n((j) => j.status === "failed" && j.allow_failure);
  const manual = n((j) => j.status === "manual");
  const running = n((j) => j.status === "running" || j.status === "canceling");
  const waiting = n((j) => isActive(j.status) && j.status !== "running" && j.status !== "canceling");
  const canceled = n((j) => j.status === "canceled");
  const skipped = n((j) => j.status === "skipped");
  if (ok) parts.push(t("n.passed", { count: ok }));
  if (failed) parts.push(t("n.failed", { count: failed }));
  if (allowed) parts.push(t("n.allowed", { count: allowed }));
  if (running) parts.push(t("n.running", { count: running }));
  if (waiting) parts.push(t("n.waiting", { count: waiting }));
  if (manual) parts.push(t("n.manual", { count: manual }));
  if (canceled) parts.push(t("n.canceled", { count: canceled }));
  if (skipped) parts.push(t("n.skipped", { count: skipped }));
  return parts.join(" · ");
}

/** A pipeline: its graph, or its jobs on one clock (`?view=timeline`). */
export function PipelinePage({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const { t } = useTranslation("ci");
  const [params] = useSearchParams();
  const [showRetried, setShowRetried] = useState(false);
  const [hover, setHover] = useState<string | null>(null);
  const [graph, setGraph] = useState<HTMLDivElement | null>(null);
  const [showCritical, setShowCritical] = useState(false);
  // a touch screen hovers nothing: a tap on a job (beside its name, which opens it) shows the same
  const touch = useMedia("(hover: none)");
  const q = usePipeline(ctx, iid);
  const waiting = useWaiting(useQuery(brokenBy(ctx.p.id, iid)));
  useAhead(testsOf(ctx, iid));
  usePageTitle(t("pipeline_title", { iid }));
  return (
    <Q q={q} hold={waiting}>
      {(p) => {
        const live = p.jobs.filter((j) => !j.retried);
        const retried = p.jobs.filter((j) => j.retried);
        if (params.get("view") === "timeline" && live.length > 0)
          return (
            <div className="stack" style={{ gap: 18 }}>
              <PipelineHeader ctx={ctx} p={p} tab="timeline" />
              <PipeTimeline web={ctx.web} p={p} path={criticalPath(p.jobs)} />
            </div>
          );
        // dependencies of the hovered job, both ways
        const focus = hover ? live.find((j) => j.name === hover) : undefined;
        const up = focus ? upstreamOf(focus) : new Set<string>();
        const critical = criticalPath(p.jobs);
        // only while there is a path: a job run again empties it (and hides the button)
        const marking = showCritical && critical.length > 1;
        const onPath = new Set(marking ? critical.map((j) => j.id) : []);
        const rel = (j: S["JobDto"]): "focus" | "up" | "down" | "dim" | "critical" | undefined => {
          if (!focus && marking) return onPath.has(j.id) ? "critical" : "dim";
          if (!focus) return undefined;
          if (j.name === focus.name) return "focus";
          if (up.has(j.name)) return "up";
          if (upstreamOf(j).has(focus.name)) return "down";
          return "dim";
        };
        return (
          <div className="stack" style={{ gap: 18 }}>
            <PipelineHeader ctx={ctx} p={p} tab="graph" />
            <PipelineTests ctx={ctx} iid={iid} />
            {live.length > 0 && (
              <div className="pipeline-graph" role="list" aria-label={t("graph.label")} ref={setGraph}>
                <GraphEdges graph={graph} jobs={live} focus={focus?.name} />
                {p.columns.map((depth, i) => {
                  const jobs = live.filter((j) => j.depth === depth);
                  return (
                    <div className="column-wrap" key={depth} role="listitem">
                      {i > 0 && <span className="column-link" aria-hidden="true" />}
                      <div className="column-col">
                        <div className="column-head">
                          <span className="column-sum">{columnSummary(t, jobs)}</span>
                        </div>
                        {jobs.map((j) => (
                          <JobCard key={j.id} ctx={ctx} j={j} canRun={p.can_run} rel={rel(j)} onHover={setHover} />
                        ))}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
            {live.length > 0 && (
              <div className="graph-legend small muted">
                <span>
                  <Trans t={t} i18nKey={touch ? "graph.tap" : "graph.hover"} components={{ up: <span className="legend up" />, down: <span className="legend down" /> }} />
                </span>
                {critical.length > 1 && (
                  <>
                    <span className="grow" />
                    <button type="button" className="btn small" aria-pressed={showCritical} onClick={() => setShowCritical(!showCritical)}>
                      <Timer size={13} /> {t("graph.critical")}
                    </button>
                  </>
                )}
              </div>
            )}
            {retried.length > 0 && (
              <div>
                <button className="btn small" onClick={() => setShowRetried(!showRetried)}>
                  {t(showRetried ? "graph.hide_retried" : "graph.show_retried", { count: retried.length })}
                </button>
                {showRetried && (
                  <div className="list" style={{ marginTop: 8 }}>
                    {retried.map((j) => (
                      <div className="item" key={j.id}>
                        <JobCard ctx={ctx} j={j} canRun={false} />
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        );
      }}
    </Q>
  );
}
