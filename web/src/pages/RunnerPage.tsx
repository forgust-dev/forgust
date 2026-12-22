import { useState, type ReactNode } from "react";
import { Link, useLocation, useNavigate, useParams } from "react-router-dom";
import { useInfiniteQuery, useQuery, useQueryClient } from "@tanstack/react-query";
import { KeyRound, Pause, Play, TriangleAlert } from "lucide-react";
import { api, bytes, plural, qs, timeAgo, type S } from "../api/client";
import { Empty, Q, QuotaBar, Section, StorageKinds } from "../components/ui";
import { DetailHead } from "../components/DetailHead";
import { useSetNav } from "../shell/nav";
import { usePageTitle } from "../shell/title";
import { span } from "../components/numbers";
import {
  AddRunner,
  EditRunnerDialog,
  MachineLine,
  RUNNER_REFRESH,
  RunnerStatus,
  cores,
  runnerName,
  slotsOf,
  useRunnerActions,
} from "./project/ci/Runners";
import { phaseLabel } from "./project/ci/phases";
import { holds, nearlyFull, runnerCare } from "./project/ci/runnerCare";
import { Lasted, StatusBadge, isActive } from "./project/ci/Status";

// One runner (who may manage it): its settings, its machine, what it keeps, the jobs it runs and ran.

export function RunnerPage() {
  const { id } = useParams();
  const loc = useLocation();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const [editing, setEditing] = useState(false);
  // its new token, in the window that gives the command; kept while that one goes out
  const [reset, setReset] = useState<{ made: S["NewRunnerToken"]; open: boolean } | null>(null);
  const q = useQuery({ queryKey: ["runner", id], queryFn: () => api.get<S["RunnerDto"]>(`/runners/${id}`), refetchInterval: RUNNER_REFRESH });
  // where the list was: back there (a runner of a project or group doesn't know its page)
  const from = (loc.state as { from?: string } | null)?.from ?? (q.data?.kind === "instance" ? "/admin/runners" : undefined);
  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["runner", id] });
    qc.invalidateQueries({ queryKey: ["runners"] });
    qc.invalidateQueries({ queryKey: ["runner-jobs", id] });
  };
  const { pause, remove, resetToken } = useRunnerActions(refresh, () => {
    qc.invalidateQueries({ queryKey: ["runners"] });
    navigate(from ?? "/", { replace: true });
  });
  // where it sits, in the top bar as on every page: under the list it came from
  useSetNav({ kind: "global", crumbs: [{ label: "Runners", to: from }, { label: `#${id}` }] }, [from, id]);
  usePageTitle(q.data && (runnerName(q.data) ? `${runnerName(q.data)} · Runner #${q.data.id}` : `Runner #${q.data.id}`));
  return (
    <div className="page stack list-page">
      <Q q={q}>
        {(r) => (
          <>
            <DetailHead
              state={
                <>
                  <RunnerStatus r={r} />
                  <span>#{r.id}</span>
                  <span className="badge">{r.kind}</span>
                  <span aria-hidden="true">·</span>
                  <span>created {timeAgo(r.created_at)}</span>
                  {r.contacted_at && (
                    <>
                      <span aria-hidden="true">·</span>
                      <span>seen {timeAgo(r.contacted_at)}</span>
                    </>
                  )}
                </>
              }
              title={runnerName(r) || `Runner #${r.id}`}
              words={
                r.can_manage && (
                  <>
                    <button className="btn" onClick={() => pause(r)}>
                      {r.paused ? <Play size={14} /> : <Pause size={14} />}
                      {r.paused ? "Resume" : "Pause"}
                    </button>
                    <button
                      className="btn"
                      onClick={async () => {
                        const made = await resetToken(r);
                        if (made) setReset({ made, open: true });
                      }}
                    >
                      <KeyRound size={14} /> Reset token
                    </button>
                  </>
                )
              }
              edit={r.can_manage && { label: `Edit runner #${r.id}`, title: "Edit", onClick: () => setEditing(true) }}
              remove={r.can_manage && { label: `Delete runner #${r.id}`, title: "Delete", onClick: () => remove(r) }}
            />
            <EditRunnerDialog r={editing ? r : null} onClose={() => setEditing(false)} onSaved={refresh} />
            {reset && (
              <AddRunner
                key={reset.made.token}
                open={reset.open}
                title="Reset token"
                again={{ r, made: reset.made }}
                onClose={() => {
                  setReset({ ...reset, open: false });
                  refresh();
                }}
              />
            )}
            {runnerCare(r).map((c, i) => (
              <div className="alert warn" key={i}>
                <TriangleAlert size={15} aria-hidden />
                {c.long}
              </div>
            ))}
            <dl className="facts-bar">
              {r.machine && <Slots m={r.machine} />}
              <div>
                <dt>Tags</dt>
                <dd>{r.tags.length ? r.tags.join(", ") : "none"}</dd>
              </div>
              {r.host ? (
                <div>
                  <dt>Its jobs run</dt>
                  <dd>on the machine itself</dd>
                </div>
              ) : (
                <div>
                  <dt>Untagged jobs</dt>
                  <dd>{r.run_untagged ? "runs them" : "no"}</dd>
                </div>
              )}
              <div>
                <dt>Branches</dt>
                <dd>{r.protected_only ? "protected only" : "all"}</dd>
              </div>
              <div>
                <dt>Maximum timeout</dt>
                <dd>{r.maximum_timeout_secs ? span(r.maximum_timeout_secs) : "none"}</dd>
              </div>
              {/* none once spent: its machine has a key */}
              {r.token_last4 && (
                <div>
                  <dt>Token</dt>
                  <dd className="mono">…{r.token_last4}</dd>
                </div>
              )}
            </dl>
            <Section title="Machine" description="The machine that runs this runner.">
              {!r.machine ? (
                <Empty>No machine has registered with it yet.</Empty>
              ) : (
                <MachineRow m={r.machine} />
              )}
            </Section>
            <RunnerJobs id={r.id}>{r.machine?.cache && <Caches c={r.machine.cache} />}</RunnerJobs>
          </>
        )}
      </Q>
    </div>
  );
}

/** How many jobs it runs at once, and what each of them may use. */
function Slots({ m }: { m: S["MachineDto"] }) {
  const slots = slotsOf(m);
  if (!slots) return null;
  // none from a runner that doesn't say
  const said = (m.executors ?? []).filter((e) => e.limits);
  const limits = said.map(({ kind, limits }) => {
    const { cpu_millis: cpu, memory_bytes: memory } = limits!;
    const most = [cpu && cores(cpu / 1000), memory && `${bytes(memory)} of memory`].filter(Boolean).join(", ");
    const says = most ? `at most ${most}` : "no limit";
    return said.length > 1 ? `${kind}: ${says}` : says;
  });
  return (
    <>
      <div>
        <dt>Jobs at once</dt>
        <dd>{slots.total}</dd>
      </div>
      {limits.length > 0 && (
        <div>
          <dt>Each job may use</dt>
          <dd>{limits.join(" · ")}</dd>
        </div>
      )}
    </>
  );
}

/** The jobs it runs now and those it ran, each in one of the two lists; `children` between them. */
function RunnerJobs({ id, children }: { id: number; children?: ReactNode }) {
  const running = useQuery({
    queryKey: ["runner-jobs", String(id), "running"],
    queryFn: () => api.get<S["RunningJobDto"][]>(`/runners/${id}/running_jobs`),
    refetchInterval: RUNNER_REFRESH,
  });
  const now = new Set(running.data?.map((j) => j.id));
  const q = useInfiniteQuery({
    queryKey: ["runner-jobs", String(id)],
    queryFn: ({ pageParam }) => api.get<S["RunnerJob"][]>(`/runners/${id}/jobs${qs({ before: pageParam ?? undefined })}`),
    initialPageParam: null as number | null,
    getNextPageParam: (last) => (last.length === 50 ? last[last.length - 1].id : undefined),
    // those that end come in, while only the newest page is loaded (polling refetches every page)
    refetchInterval: (query) => (query.state.data?.pages.length === 1 ? RUNNER_REFRESH : false),
  });
  const jobs = q.data?.pages.flat().filter((j) => !now.has(j.id));
  return (
    <>
      <Section title="Running now" description="Each job it runs, and the step it is at.">
        <Q q={running}>{(jobs) => <JobRows jobs={jobs} none="No job is running on it." />}</Q>
      </Section>
      {children}
      <Section title="Jobs" description="The latest jobs it ran, newest first.">
        <Q q={{ ...q, data: jobs }}>{(jobs) => <JobRows jobs={jobs} none="No jobs yet." />}</Q>
        {q.hasNextPage && (
          <button className="btn small" disabled={q.isFetchingNextPage} onClick={() => q.fetchNextPage()}>
            {q.isFetchingNextPage ? "Loading…" : "Older jobs"}
          </button>
        )}
      </Section>
    </>
  );
}

/** A job of the runner's; one that runs says where it is. */
type RowJob = S["RunnerJob"] & Partial<S["RunningJobDto"]>;

function JobRows({ jobs, none }: { jobs: RowJob[]; none: string }) {
  if (jobs.length === 0) return <Empty>{none}</Empty>;
  return (
    <div className="list">
      {jobs.map((j) => (
        <JobRow key={j.id} j={j} />
      ))}
    </div>
  );
}

function JobRow({ j }: { j: RowJob }) {
  const web = `/${j.project_path}/-`;
  const ran = j.started_at && j.finished_at ? (Date.parse(j.finished_at) - Date.parse(j.started_at)) / 1000 : null;
  return (
    <div className="item">
      <span className="runner-job-status">
        <StatusBadge status={j.status} to={`${web}/jobs/${j.id}`} />
      </span>
      <div className="grow stack" style={{ gap: 2, minWidth: 0 }}>
        <span>
          <Link to={`${web}/jobs/${j.id}`}>{j.name}</Link> <span className="faint">#{j.id}</span>
        </span>
        {j.phase && <Where phase={j.phase} step={j.step_name} />}
        <span className="small muted">
          <Link to={`/${j.project_path}`}>{j.project_path}</Link> · <Link to={`${web}/pipelines/${j.pipeline_iid}`}>pipeline #{j.pipeline_iid}</Link> · <code>{j.git_ref}</code>
          {j.failure_reason && ` · ${j.failure_reason.replaceAll("_", " ")}`}
        </span>
      </div>
      <span className="small muted" style={{ textAlign: "right" }}>
        {(ran != null || (j.started_at && isActive(j.status))) && <Lasted of={{ ...j, duration: ran }} />}
        <br />
        {timeAgo(j.finished_at ?? j.started_at ?? j.created_at)}
      </span>
    </div>
  );
}

/** The step a job is at, and for how long; named as in its time strip. */
function Where({ phase, step }: { phase: S["PhaseDto"]; step?: string | null }) {
  const { label, command } = phaseLabel(phase.kind, step || phase.step);
  return (
    <span className="small">
      Now <b className={`time-name${command ? " mono" : ""}`}>{label}</b>, <Lasted of={{ status: "running", started_at: phase.started_at }} />
    </span>
  );
}

/** Its machine: what it is, then how much of it is used, by its jobs and whatever else runs there. */
function MachineRow({ m }: { m: S["MachineDto"] }) {
  const h = m.resources;
  return (
    <div className="list">
      <div className="item">
        <div className="grow small">
          <MachineLine m={m} brief />
          {m.ip_address && <span className="faint"> · {m.ip_address}</span>}
        </div>
      </div>
      <div className="item">
        {!h ? (
          <span className="small muted">Its processors, memory and disks show once its runner {m.connected_at ? "is upgraded" : "connects"}.</span>
        ) : m.connected ? (
          <div className="grow runner-figures">
            {h.cpu_percent != null ? (
              <QuotaBar label="Processors" used={h.cpu_percent} quota={100} says={`${h.cpu_percent}% of ${cores(h.cpus)}`} tone="plain" />
            ) : (
              <Figure label="Processors" says={cores(h.cpus)} />
            )}
            {h.memory_used_bytes != null ? <QuotaBar label="Memory" used={h.memory_used_bytes} quota={h.memory_bytes} tone="plain" /> : <Figure label="Memory" says={bytes(h.memory_bytes)} />}
            {h.disks.map((d, i) => (
              <QuotaBar
                key={i}
                label={`Disk, with its ${holds(d)}`}
                used={d.total_bytes - d.free_bytes}
                quota={d.total_bytes}
                says={`${bytes(d.free_bytes)} free of ${bytes(d.total_bytes)}`}
                tone={nearlyFull(d) ? "warn" : "plain"}
              />
            ))}
          </div>
        ) : (
          // what it used when it left says nothing of now
          <span className="small muted">
            {cores(h.cpus)} · {bytes(h.memory_bytes)} of memory
            {h.disks.map((d) => ` · ${bytes(d.total_bytes)} of disk for its ${holds(d)}`)}
          </span>
        )}
      </div>
    </div>
  );
}

/** A size whose use isn't known (a container engine on another machine). */
function Figure({ label, says }: { label: string; says: string }) {
  return (
    <div className="quota-head small">
      <span>{label}</span>
      <span className="muted">{says}</span>
    </div>
  );
}

/** What its machine keeps for jobs: how much of their size the caches take, what they are, whose. */
function Caches({ c }: { c: S["HostCache"] }) {
  const p = c.parts;
  const kinds = p
    ? [
        { name: "Jobs' caches", ...p.jobs },
        { name: "Actions", ...p.actions },
        { name: "Functions", ...p.functions },
      ].filter((k) => k.bytes > 0)
    : [];
  const named = c.projects.filter((x) => x.bytes > 0).map((x) => ({ name: x.project_path ?? `Project ${x.project_id}`, to: x.project_path ? `/${x.project_path}` : undefined, bytes: x.bytes }));
  const others = (p?.jobs.bytes ?? 0) - named.reduce((n, x) => n + x.bytes, 0);
  return (
    <Section title="Caches" description="What its machine keeps so that jobs start sooner. Past their size, those not used for the longest go.">
      <div className="card runner-caches">
        <div className="runner-figures">
          <QuotaBar label={plural(c.entries, "cache")} used={c.bytes} quota={c.max_bytes} tone="plain" />
          {c.mirrors && <QuotaBar label={plural(c.mirrors.entries, "git mirror")} used={c.mirrors.bytes} quota={c.mirrors.max_bytes} tone="plain" />}
        </div>
        {kinds.length > 0 && (
          <div className="stack" style={{ gap: 8 }}>
            <strong className="small">What the caches are</strong>
            <StorageKinds parts={kinds} total={c.bytes} />
          </div>
        )}
        {named.length > 0 && (
          <div className="stack" style={{ gap: 8 }}>
            <strong className="small">Jobs' caches by project</strong>
            <StorageKinds parts={named} total={p?.jobs.bytes ?? c.bytes} />
            {others > 0 && <span className="small muted">Other projects: {bytes(others)}.</span>}
          </div>
        )}
      </div>
    </Section>
  );
}
