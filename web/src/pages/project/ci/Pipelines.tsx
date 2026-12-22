import { useLayoutEffect, useState, type FormEvent } from "react";
import { Link, useLocation, useNavigate, useSearchParams } from "react-router-dom";
import { queryOptions, useQuery, useQueryClient } from "@tanstack/react-query";
import { Clock3, GitBranch, Play, RotateCcw, Server, ServerOff, Square, Tag, Timer, Plus, X, Shield } from "lucide-react";
import { api, qs, refLink, timeAgo, type S } from "../../../api/client";
import { Empty, ErrorBox, Field, FieldGroup, FilterTabs, ListHead, Q, SearchField, useNamed, useWaiting } from "../../../components/ui";
import { Select } from "../../../components/controls";
import { FormActions, FormDialog } from "../../../components/FormDialog";
import { useCiLive } from "../../../shell/live";
import { useMedia } from "../../../shell/media";
import { useAct } from "../../../shell/toast";
import { useConfirmRun } from "../decisions";
import { BrokenCard, brokenBy } from "../broken";
import type { Ctx } from "../Project";
import { PipelineTests } from "./Tests";
import { PipeTimeline } from "./Timeline";
import { Lasted, MiniPipeline, RETRYABLE, StatusBadge, StatusIcon, isActive } from "./Status";
import { DecideCard } from "../../../components/decide";
import { useBranches, useTags } from "../Code";
import { usePageTitle } from "../../../shell/title";
import { StateMark, mrLook } from "../../../components/states";
import { DetailHead } from "../../../components/DetailHead";

export const SOURCE: Record<string, string> = {
  push: "push",
  web: "run manually",
  api: "API",
  schedule: "scheduled",
  merge_request_event: "merge request",
  renovate: "dependency updates",
  security: "security scanning",
  ai_review: "AI review",
  sbom: "SBOM",
};

/** Forgust's own pipelines (the server's `is_system_source`): they run on a
 *  merge request's commit, but are not its CI. */
const SYSTEM_SOURCES = new Set(["renovate", "security", "ai_review", "sbom"]);
export const isSystemPipeline = (p: { source: string }) => SYSTEM_SOURCES.has(p.source);


/** A pipeline in the list. */
/** A pipeline in the list; `workflow`: its workflow's name too, where the list holds several. */
export function PipelineRow({ ctx, p, workflow }: { ctx: Ctx; p: S["PipelineSummary"]; workflow?: boolean }) {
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
          {/* two pipelines of one push differ by it */}
          {workflow && p.workflow && <span title={p.workflow_file || undefined}>{p.workflow}</span>}
          <span>{SOURCE[p.source] ?? p.source}</span>
          {p.username && <span>by {p.username}</span>}
          <span>{timeAgo(p.created_at)}</span>
        </div>
        {p.yaml_errors && <div className="small" style={{ color: "var(--danger)" }}>{p.yaml_errors}</div>}
      </div>
      <MiniPipeline columns={p.columns} to={to} />
    </div>
  );
}

/** Pipeline states that wait for runners to take their jobs. */
const WAITING = ["created", "pending", "running", "preparing", "waiting_for_resource"];

/**
 * The list's emphasized card, for maintainers: pipelines wait and no runner the
 * project may use is online, so nothing will run (a "running" one there only
 * waits). None when a runner is online, or nothing waits.
 */
function NoRunner({ ctx, list }: { ctx: Ctx; list: S["PipelineSummary"][] }) {
  // the CI/CD settings' request: the project's runners, its groups' and the instance's
  const runners = useQuery({
    queryKey: ["runners", `/projects/${ctx.p.id}/runners`],
    queryFn: () => api.get<S["RunnerDto"][]>(`/projects/${ctx.p.id}/runners`),
    enabled: ctx.p.can_admin,
    retry: false,
  });
  const rs = runners.data;
  if (!rs) return null;
  if (rs.some((r) => r.status === "online")) return null;
  const waiting = list.filter((p) => WAITING.includes(p.status)).length;
  if (waiting === 0) return null;
  return (
    <DecideCard
      label="No runner online"
      late
      eyebrow={
        <>
          <ServerOff size={14} aria-hidden /> Nothing runs
        </>
      }
      title={`${waiting} pipeline${waiting === 1 ? " waits" : "s wait"} for a runner`}
      sub={
        rs.length === 0
          ? "This project has no runner: neither its own, nor its groups', nor the instance's. Jobs stay pending until one takes them."
          : `${rs.length === 1 ? "Its runner is" : `Its ${rs.length} runners are`} offline or paused: jobs stay pending until one is back.`
      }
      actions={
        <Link className="btn run" to={`${ctx.web}/-/settings/ci_cd`}>
          <Server size={14} /> Set up a runner
        </Link>
      }
      rows={rs.slice(0, 4).map((r) => ({
        key: String(r.id),
        tone: "warn" as const,
        icon: <Server size={15} className="row-ic" />,
        text: r.description || `Runner #${r.id}`,
        aside: r.status === "paused" ? "paused" : r.contacted_at ? `seen ${timeAgo(r.contacted_at)}` : "never connected",
      }))}
    />
  );
}

/** The history entry of the window opened from the list itself: closing it goes back to that one. */
const OVER_LIST = "over-list";

/** `run`: the list, and the window that runs one over it (`/-/pipelines/new`). */
export function PipelineList({ ctx, run: running }: { ctx: Ctx; run?: boolean }) {
  useCiLive(ctx.p.id);
  const nav = useNavigate();
  const overList = useLocation().state === OVER_LIST;
  const [status, setStatus] = useState("");
  const [gitRef, setRef] = useState("");
  const q = useQuery({
    queryKey: ["pipelines", ctx.p.id, status, gitRef],
    queryFn: () => api.get<S["PipelineSummary"][]>(`/projects/${ctx.p.id}/pipelines${qs({ status, ref: gitRef, per_page: 50 })}`),
  });
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed("Pipelines");
  const run = ctx.p.can_push && (
    <Link className="btn primary" to={`${ctx.web}/-/pipelines/new`} state={OVER_LIST}>
      <Play size={15} /> Run pipeline
    </Link>
  );
  // closed, the list is as it was: its own address again, not once more in the history
  const close = () => (overList ? nav(-1) : nav(`${ctx.web}/-/pipelines`, { replace: true }));
  return (
    <div className="stack list-page">
      {/* Schedules is beside Pipelines in its menu (shell/navItems.tsx) */}
      <ListHead title="Pipelines">{!named && run}</ListHead>
      <FormDialog open={!!running && ctx.p.can_push} onClose={close} title="Run pipeline">
        <RunForm ctx={ctx} onCancel={close} />
      </FormDialog>
      <div className="list-toolbar">
        <FilterTabs
          label="Status"
          value={status}
          onChange={setStatus}
          options={[
            { value: "", label: "All" },
            { value: "running", label: "Running" },
            { value: "pending", label: "Pending" },
            { value: "success", label: "Passed" },
            { value: "failed", label: "Failed" },
            { value: "canceled", label: "Canceled" },
            { value: "manual", label: "Manual" },
          ]}
        />
        {/* the search and the button keep together as the row wraps */}
        <div className="toolbar-end">
          <SearchField value={gitRef} onChange={(v) => setRef(v.trim())} placeholder="Filter by branch or tag" />
          {named && run}
        </div>
      </div>
      <Q q={q}>
        {(list) =>
          list.length === 0 ? (
            <Empty>
              {status || gitRef ? (
                "No pipelines match."
              ) : (
                // how to set it up, for who can: a workflow is pushed, a runner registered in the settings
                <>
                  No pipelines yet.
                  {ctx.p.can_push && (
                    <>
                      {" "}
                      Add a workflow in <code>.forgust/workflows/</code> to the repository and push
                      {ctx.p.can_admin ? (
                        <>
                          , then register a runner in <Link to={`${ctx.web}/-/settings/ci_cd`}>CI/CD settings</Link>.
                        </>
                      ) : (
                        "."
                      )}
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
  return (
    <div className="stack" style={{ gap: 6 }}>
      {rows.map((r, i) => (
        <div className="row" key={i}>
          <input className="grow" placeholder="KEY" value={r.key} aria-label="Variable name" onChange={(e) => setRows(rows.map((x, j) => (j === i ? { ...x, key: e.target.value } : x)))} style={{ fontFamily: "var(--mono)", maxWidth: 220 }} />
          <input className="grow" placeholder="value" value={r.value} aria-label="Variable value" onChange={(e) => setRows(rows.map((x, j) => (j === i ? { ...x, value: e.target.value } : x)))} />
          <button type="button" className="icon-btn" aria-label="Remove variable" onClick={() => setRows(rows.filter((_, j) => j !== i))}>
            <X size={15} />
          </button>
        </div>
      ))}
      <div>
        <button type="button" className="btn small" onClick={() => setRows([...rows, { key: "", value: "" }])}>
          <Plus size={14} /> Add a variable
        </button>
      </div>
    </div>
  );
}

/** Run a pipeline: the branch or the tag it is for (`?ref=` chooses it), and its variables if any. */
function RunForm({ ctx, onCancel }: { ctx: Ctx; onCancel: () => void }) {
  const nav = useNavigate();
  const [params] = useSearchParams();
  const branches = useBranches(ctx);
  const tags = useTags(ctx);
  const [gitRef, setRef] = useState(params.get("ref") ?? ctx.p.default_branch ?? "main");
  const [rows, setRows] = useState<{ key: string; value: string }[]>([]);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const p = await api.post<S["PipelineDetail"]>(`/projects/${ctx.p.id}/pipelines`, { ref: gitRef, variables: rows.filter((r) => r.key) });
      // in place of the window's address: Back, from the pipeline, is the list
      nav(`${ctx.web}/-/pipelines/${p.iid}`, { replace: true });
    } catch (err) {
      setError(err);
      setBusy(false);
    }
  };
  return (
    <form className="stack" onSubmit={submit}>
      <ErrorBox error={error} />
      <Field label="Branch or tag">
        <Select
          value={gitRef}
          onChange={setRef}
          options={[
            ...(branches.data ?? []).map((b) => ({ value: b.name, label: b.name, group: "Branches" })),
            ...(tags.data ?? []).filter((t) => !(branches.data ?? []).some((b) => b.name === t.name)).map((t) => ({ value: t.name, label: t.name, group: "Tags" })),
          ]}
        />
      </Field>
      <FieldGroup label="Variables" hint="Passed to every job; they override project variables with the same name">
        <VariableRows rows={rows} setRows={setRows} />
      </FieldGroup>
      <FormActions label="Run pipeline" busy={busy} onCancel={onCancel} />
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
  const qc = useQueryClient();
  // its pages waited for it (brokenBy)
  const broken = useQuery(brokenBy(ctx.p.id, p.iid));
  const run = useAct(() => {
    qc.invalidateQueries({ queryKey: ["pipeline", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["job", ctx.p.id] });
  });
  const act = (what: "cancel" | "retry") => run(() => api.post(`/projects/${ctx.p.id}/pipelines/${p.iid}/${what}`), what === "cancel" ? "Pipeline canceled" : "Retrying failed jobs");
  const live = p.jobs.filter((j) => !j.retried);
  // what Retry runs again, named as it is
  const failedJobs = live.filter((j) => j.status === "failed").length;
  const canceledJobs = live.filter((j) => j.status === "canceled").length;
  const retryWhat = failedJobs && canceledJobs ? "failed and canceled jobs" : failedJobs ? "failed jobs" : "canceled jobs";
  const first = pickJob(p.jobs);
  return (
    <div className="stack" style={{ gap: 14 }}>
      <DetailHead
        state={
          <>
            <StatusBadge status={p.status} />
            <span>#{p.iid}</span>
            <span aria-hidden="true">·</span>
            {/* who and when: what started it, by whom */}
            <span>
              {SOURCE[p.source] ?? p.source}
              {p.username && ` by ${p.username}`}
            </span>
            <span aria-hidden="true">·</span>
            <span title={new Date(p.created_at).toLocaleString()}>{timeAgo(p.created_at)}</span>
          </>
        }
        title={p.commit_title || `Pipeline #${p.iid}`}
        words={
          <>
            {p.can_run && isActive(p.status) && (
              <button className="btn" onClick={() => act("cancel")}>
                <Square size={14} /> Cancel
              </button>
            )}
            {p.can_run && failedJobs + canceledJobs > 0 && !isActive(p.status) && (
              <button className="btn" onClick={() => act("retry")}>
                <RotateCcw size={14} /> Retry {retryWhat}
              </button>
            )}
            {p.merge_request && (
              <Link
                className="btn"
                to={`${ctx.web}/-/merge_requests/${p.merge_request.iid}`}
                title={p.merge_request.title}
                aria-label={`Merge request !${p.merge_request.iid}: ${p.merge_request.title}`}
              >
                <StateMark look={mrLook(p.merge_request.state)} size={14} /> Merge request !{p.merge_request.iid}
              </Link>
            )}
          </>
        }
      />
      <div className="pipe-summary">
        <dl className="facts-bar">
          <div>
            <dt>Workflow</dt>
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
            <dt>Ref</dt>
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
                  <Shield size={11} aria-hidden /> protected
                </span>
              )}
            </dd>
          </div>
          {p.coverage != null && (
            <div>
              <dt>Coverage</dt>
              <dd className="mono">{p.coverage.toFixed(2)}%</dd>
            </div>
          )}
          <div>
            <dt>Duration</dt>
            <dd className="mono timed">
              <Timer size={12} /> {p.duration != null ? <Lasted of={p} /> : "—"}
            </dd>
          </div>
          <div className="grow">
            <dt>Jobs</dt>
            <dd>
              <ColumnDots p={p} />
            </dd>
          </div>
        </dl>
        <ManualCard ctx={ctx} p={p} />
      </div>
      {p.yaml_errors && (
        <div className="alert error">
          <strong>This pipeline could not run.</strong> {p.yaml_errors}
        </div>
      )}
      <BrokenCard web={ctx.web} broken={broken.data} mr={p.merge_request?.state === "opened" ? p.merge_request.iid : undefined} />
      <nav className="tabs" style={{ marginBottom: 4 }}>
        <Link to={`${ctx.web}/-/pipelines/${p.iid}`} className={tab === "graph" ? "active" : ""}>
          Graph
        </Link>
        {first ? (
          <Link to={`${ctx.web}/-/jobs/${first.id}`} className={tab === "jobs" ? "active" : ""}>
            Jobs <span className="tab-count">{live.length}</span>
          </Link>
        ) : (
          <span className="tab-disabled">Jobs</span>
        )}
        {first && (
          <Link to={`${ctx.web}/-/pipelines/${p.iid}?view=timeline`} className={tab === "timeline" ? "active" : ""}>
            Timeline
          </Link>
        )}
      </nav>
    </div>
  );
}

/** A manual job the pipeline waits on: the next step is someone's to take, so it
 *  gets the page's emphasized card (the first such job; the graph shows the rest). */
function ManualCard({ ctx, p }: { ctx: Ctx; p: S["PipelineDetail"] }) {
  const qc = useQueryClient();
  const confirmRun = useConfirmRun();
  const run = useAct(() => qc.invalidateQueries({ queryKey: ["pipeline", ctx.p.id] }));
  const waiting = p.jobs.filter((j) => !j.retried && j.status === "manual");
  if (!p.can_run || waiting.length === 0) return null;
  const j = waiting[0];
  const env = j.environment && j.environment.action === "start" ? j.environment.name : null;
  const play = async () => {
    if (!(await confirmRun(j))) return;
    await run(() => api.post(`/projects/${ctx.p.id}/jobs/${j.id}/play`), `Started ${j.name}`);
  };
  // as tall as the facts beside it: what waits and its button on one line, the why in its tip
  return (
    <section className="manual-card" aria-label="Waiting for you">
      <div className="manual-text">
        <span className="eyebrow">
          <Clock3 size={14} aria-hidden /> Waiting for you
          {waiting.length > 1 && ` · ${waiting.length} manual jobs`}
        </span>
        <h2>{env ? `Deploy to ${env}` : `Run ${j.name}`}</h2>
      </div>
      <button
        className="btn run"
        onClick={play}
        aria-label={`Start ${j.name}`}
        title={
          waiting.length === 1
            ? `${j.name} is a manual job: it runs when someone starts it.`
            : `${j.name} and ${waiting.length - 1} more manual job${waiting.length === 2 ? "" : "s"} run when someone starts them.`
        }
      >
        <Play size={14} /> Start
      </button>
    </section>
  );
}

/** One dot per job, grouped by column. */
function ColumnDots({ p }: { p: S["PipelineDetail"] }) {
  const live = p.jobs.filter((j) => !j.retried);
  return (
    <span className="column-dots">
      {p.columns.map((depth, i) => (
        <span key={depth} className="row" style={{ gap: 4 }}>
          {i > 0 && <span className="column-dots-sep" />}
          {live
            .filter((j) => j.depth === depth)
            .map((j) => (
              <span key={j.id} className={`dot st-${j.status === "failed" && j.allow_failure ? "warn" : j.status}`} title={`${j.name}: ${j.status}`} />
            ))}
        </span>
      ))}
    </span>
  );
}

export function JobCard({ ctx, j, canRun, rel, onHover }: { ctx: Ctx; j: S["JobDto"]; canRun: boolean; rel?: "focus" | "up" | "down" | "dim" | "critical"; onHover?: (name: string | null) => void }) {
  const qc = useQueryClient();
  const confirmRun = useConfirmRun();
  const run = useAct(() => qc.invalidateQueries({ queryKey: ["pipeline", ctx.p.id] }));
  const act = async (what: "retry" | "play" | "cancel") => {
    if (what === "play" && !(await confirmRun(j))) return;
    await run(() => api.post(`/projects/${ctx.p.id}/jobs/${j.id}/${what}`), what === "retry" ? `Retrying ${j.name}` : what === "play" ? `Started ${j.name}` : `Canceling ${j.name}`);
  };
  const action =
    !canRun || j.retried ? null : j.status === "manual" || j.status === "scheduled" ? (
      <button className="icon-btn small-icon" title={`Run ${j.name}`} aria-label={`Run ${j.name}`} onClick={() => act("play")}>
        <Play size={14} />
      </button>
    ) : isActive(j.status) ? (
      <button className="icon-btn small-icon" title={`Cancel ${j.name}`} aria-label={`Cancel ${j.name}`} onClick={() => act("cancel")}>
        <Square size={13} />
      </button>
    ) : RETRYABLE.includes(j.status) ? (
      <button className="icon-btn small-icon" title={`Retry ${j.name}`} aria-label={`Retry ${j.name}`} onClick={() => act("retry")}>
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
              <span className="needs-mark" title={`Runs after ${j.needs.join(", ")}`}>
                after {j.needs[0]}
                {j.needs.length > 1 && ` +${j.needs.length - 1}`}
              </span>
            )}
            {j.environment && j.environment.action === "start" && (
              <span className="needs-mark env" title={`Deploys to ${j.environment.name}`}>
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

function columnSummary(jobs: S["JobDto"][]) {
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
  if (ok) parts.push(`${ok} passed`);
  if (failed) parts.push(`${failed} failed`);
  if (allowed) parts.push(`${allowed} allowed to fail`);
  if (running) parts.push(`${running} running`);
  if (waiting) parts.push(`${waiting} waiting`);
  if (manual) parts.push(`${manual} manual`);
  if (canceled) parts.push(`${canceled} canceled`);
  if (skipped) parts.push(`${skipped} skipped`);
  return parts.join(" · ");
}

/** A pipeline: its graph, or its jobs on one clock (`?view=timeline`). */
export function PipelinePage({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const [params] = useSearchParams();
  const [showRetried, setShowRetried] = useState(false);
  const [hover, setHover] = useState<string | null>(null);
  const [graph, setGraph] = useState<HTMLDivElement | null>(null);
  const [showCritical, setShowCritical] = useState(false);
  // a touch screen hovers nothing: a tap on a job (beside its name, which opens it) shows the same
  const touch = useMedia("(hover: none)");
  const q = usePipeline(ctx, iid);
  const waiting = useWaiting(useQuery(brokenBy(ctx.p.id, iid)));
  usePageTitle(`Pipeline #${iid}`);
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
              <div className="pipeline-graph" role="list" aria-label="Pipeline graph" ref={setGraph}>
                <GraphEdges graph={graph} jobs={live} focus={focus?.name} />
                {p.columns.map((depth, i) => {
                  const jobs = live.filter((j) => j.depth === depth);
                  return (
                    <div className="column-wrap" key={depth} role="listitem">
                      {i > 0 && <span className="column-link" aria-hidden="true" />}
                      <div className="column-col">
                        <div className="column-head">
                          <span className="column-sum">{columnSummary(jobs)}</span>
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
                  {touch ? "Tap" : "Hover"} a job to see what it waits for <span className="legend up" /> and what waits for it <span className="legend down" />
                </span>
                {critical.length > 1 && (
                  <>
                    <span className="grow" />
                    <button type="button" className="btn small ghost" aria-pressed={showCritical} onClick={() => setShowCritical(!showCritical)}>
                      <Timer size={13} /> Critical path
                    </button>
                  </>
                )}
              </div>
            )}
            {retried.length > 0 && (
              <div>
                <button className="btn small ghost" onClick={() => setShowRetried(!showRetried)}>
                  {showRetried ? "Hide" : "Show"} {retried.length} retried job{retried.length === 1 ? "" : "s"}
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
