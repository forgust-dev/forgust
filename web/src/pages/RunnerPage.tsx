import { useState, type ReactNode } from "react";
import { Link, useLocation, useNavigate, useParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useInfiniteQuery, useQuery, useQueryClient } from "../api/query";
import { KeyRound, Pause, Play, TriangleAlert } from "lucide-react";
import { api, qs, refLink, type S } from "../api/client";
import { ago, moment, size } from "../words";
import { Empty, MoreFailed, Q, QuotaBar, Section, StorageKinds } from "../components/ui";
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
import { phaseLabel, share, whyFailed } from "./project/ci/phases";
import { holds, nearlyFull, runnerCare } from "./project/ci/runnerCare";
import { Lasted, StatusBadge, StatusIcon, isActive } from "./project/ci/Status";

// One runner (who may manage it): its settings, its machine, what it keeps, the jobs it runs and ran.

export function RunnerPage() {
  const { t } = useTranslation(["ci", "common"]);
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
  useSetNav({ kind: "global", crumbs: [{ label: t("runners.title"), to: from }, { label: `#${id}` }] }, [from, id, t]);
  usePageTitle(q.data && (runnerName(q.data) ? t("runner.page_title", { name: runnerName(q.data), id: q.data.id }) : t("runner.title", { id: q.data.id })));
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
                  <span className="badge">{t(`runner.kind.${r.kind as "project"}`, { defaultValue: r.kind })}</span>
                  <span>{t("created", { when: ago(r.created_at) })}</span>
                  {r.contacted_at && <span>{t("seen", { when: ago(r.contacted_at) })}</span>}
                </>
              }
              title={runnerName(r) || t("runner.title", { id: r.id })}
              words={
                r.can_manage && (
                  <>
                    <button className="btn" onClick={() => pause(r)}>
                      {r.paused ? <Play size={14} /> : <Pause size={14} />}
                      {t(r.paused ? "resume" : "pause")}
                    </button>
                    <button
                      className="btn"
                      onClick={async () => {
                        const made = await resetToken(r);
                        if (made) setReset({ made, open: true });
                      }}
                    >
                      <KeyRound size={14} /> {t("reset_token")}
                    </button>
                  </>
                )
              }
              edit={r.can_manage && { label: t("runner.edit_n", { id: r.id }), title: t("common:actions.edit"), onClick: () => setEditing(true) }}
              remove={r.can_manage && { label: t("runner.delete_n", { id: r.id }), title: t("common:actions.delete"), onClick: () => remove(r) }}
            />
            <EditRunnerDialog r={editing ? r : null} onClose={() => setEditing(false)} onSaved={refresh} />
            {reset && (
              <AddRunner
                key={reset.made.token}
                open={reset.open}
                title={t("reset_token")}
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
                <dt>{t("tags")}</dt>
                <dd>{r.tags.length ? r.tags.join(", ") : t("runner_page.none")}</dd>
              </div>
              {r.host ? (
                <div>
                  <dt>{t("runner_form.jobs_run")}</dt>
                  <dd>{t("runner_page.on_host")}</dd>
                </div>
              ) : (
                <div>
                  <dt>{t("runner_page.untagged")}</dt>
                  <dd>{t(r.run_untagged ? "runner_page.runs_them" : "runner_page.no")}</dd>
                </div>
              )}
              <div>
                <dt>{t("run.branches")}</dt>
                <dd>{t(r.protected_only ? "runner_page.protected_only" : "runner_page.all")}</dd>
              </div>
              <div>
                <dt>{t("runner_page.timeout")}</dt>
                <dd>{r.maximum_timeout_secs ? span(r.maximum_timeout_secs) : t("runner_form.no_timeout")}</dd>
              </div>
              {/* none once spent: its machine has a key */}
              {r.token_last4 && (
                <div>
                  <dt>{t("token")}</dt>
                  <dd className="mono">…{r.token_last4}</dd>
                </div>
              )}
            </dl>
            <Section title={t("runner_page.machine")} description={t("runner_page.machine_hint")}>
              {!r.machine ? (
                <Empty>{t("runner_page.no_machine")}</Empty>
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
  const { t } = useTranslation("ci");
  const slots = slotsOf(m);
  if (!slots) return null;
  // none from a runner that doesn't say
  const said = (m.executors ?? []).filter((e) => e.limits);
  const limits = said.map(({ kind, limits }) => {
    const { cpu_millis: cpu, memory_bytes: memory } = limits!;
    const most = [cpu && cores(cpu / 1000), memory && t("runner_page.memory_of", { size: size(memory) })].filter(Boolean).join(", ");
    const says = most ? t("runner_page.at_most", { what: most }) : t("runner_page.no_limit");
    return said.length > 1 ? t("named", { name: kind, what: says }) : says;
  });
  return (
    <>
      <div>
        <dt>{t("runner_page.at_once")}</dt>
        <dd>{slots.total}</dd>
      </div>
      {limits.length > 0 && (
        <div>
          <dt>{t("runner_page.each_job")}</dt>
          <dd>{limits.join(" · ")}</dd>
        </div>
      )}
    </>
  );
}

/** The jobs it runs now and those it ran, each in one of the two lists; `children` between them. */
function RunnerJobs({ id, children }: { id: number; children?: ReactNode }) {
  const { t } = useTranslation(["ci", "common"]);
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
      <Section title={t("runner_page.running")} description={t("runner_page.running_hint")}>
        <Q q={running}>{(jobs) => <JobRows jobs={jobs} none={t("runner_page.none_running")} />}</Q>
      </Section>
      {children}
      <Section title={t("jobs_title")} description={t("runner_page.jobs_hint")}>
        <Q q={{ ...q, data: jobs }}>{(jobs) => <JobRows jobs={jobs} none={t("runner_page.no_jobs")} />}</Q>
        <MoreFailed q={q} />
        {q.hasNextPage && (
          <button className="btn small" disabled={q.isFetchingNextPage} onClick={() => q.fetchNextPage()}>
            {q.isFetchingNextPage ? t("common:loading") : t("runner_page.older")}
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
  const { t } = useTranslation("ci");
  const web = `/${j.project_path}/-`;
  const ran = j.started_at && j.finished_at ? (Date.parse(j.finished_at) - Date.parse(j.started_at)) / 1000 : null;
  const at = j.finished_at ?? j.started_at ?? j.created_at;
  return (
    <div className="item">
      <span className="runner-job-status hide-narrow">
        <StatusBadge status={j.status} to={`${web}/jobs/${j.id}`} />
      </span>
      {/* on a phone its icon alone: the job's facts take the width */}
      <span className="row-icon narrow-only">
        <StatusIcon status={j.status} size={16} />
      </span>
      <div className="grow" style={{ minWidth: 0 }}>
        <Link to={`${web}/jobs/${j.id}`} className="row-title">
          <span className="ellipsis">{j.name}</span>
        </Link>
        {j.phase && <Where phase={j.phase} step={j.step_name} />}
        <div className="row-meta">
          <span>#{j.id}</span>
          <Link to={refLink(`/${j.project_path}`, "tree", j.git_ref)} className="ref-chip small">
            {j.git_ref}
          </Link>
          <Link to={`/${j.project_path}`}>{j.project_path}</Link>
          <Link to={`${web}/pipelines/${j.pipeline_iid}`}>{t("pipeline_ref", { iid: j.pipeline_iid })}</Link>
          {j.failure_reason && <span>{whyFailed(j.failure_reason)}</span>}
          {ran != null ? (
            <span>
              <Trans t={t} i18nKey="runner_page.took" components={{ time: <Lasted of={{ ...j, duration: ran }} /> }} />
            </span>
          ) : (
            j.started_at && isActive(j.status) && <Lasted of={{ ...j, duration: ran }} />
          )}
          <span className="row-when" title={moment(at)}>
            {ago(at)}
          </span>
        </div>
      </div>
      <span className="row-time" title={moment(at)}>
        {ago(at)}
      </span>
    </div>
  );
}

/** The step a job is at, and for how long; named as in its time strip. */
function Where({ phase, step }: { phase: S["PhaseDto"]; step?: string | null }) {
  const { t } = useTranslation("ci");
  const { label, command } = phaseLabel(phase.kind, step || phase.step);
  return (
    <span className="small">
      <Trans t={t} i18nKey="runner_page.now" components={{ step: <b className={`time-name${command ? " mono" : ""}`}>{label}</b>, time: <Lasted of={{ status: "running", started_at: phase.started_at }} /> }} />
    </span>
  );
}

/** Its machine: what it is, then how much of it is used, by its jobs and whatever else runs there. */
function MachineRow({ m }: { m: S["MachineDto"] }) {
  const { t } = useTranslation("ci");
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
          <span className="small muted">{t(m.connected_at ? "runner_page.shows_upgraded" : "runner_page.shows_connected")}</span>
        ) : m.connected ? (
          <div className="grow runner-figures">
            {h.cpu_percent != null ? (
              <QuotaBar label={t("runner_page.processors")} used={h.cpu_percent} quota={100} says={t("runner_page.used_of", { used: share(String(h.cpu_percent)), total: cores(h.cpus) })} tone="plain" />
            ) : (
              <Figure label={t("runner_page.processors")} says={cores(h.cpus)} />
            )}
            {h.memory_used_bytes != null ? <QuotaBar label={t("runner_page.memory")} used={h.memory_used_bytes} quota={h.memory_bytes} tone="plain" /> : <Figure label={t("runner_page.memory")} says={size(h.memory_bytes)} />}
            {h.disks.map((d, i) => (
              <QuotaBar
                key={i}
                label={t("runner_page.disk", { what: holds(d) })}
                used={d.total_bytes - d.free_bytes}
                quota={d.total_bytes}
                says={t("runner_page.free_of", { free: size(d.free_bytes), total: size(d.total_bytes) })}
                tone={nearlyFull(d) ? "warn" : "plain"}
              />
            ))}
          </div>
        ) : (
          // what it used when it left says nothing of now
          <span className="small muted">
            {cores(h.cpus)} · {t("runner_page.memory_of", { size: size(h.memory_bytes) })}
            {h.disks.map((d) => ` · ${t("runner_page.disk_for", { size: size(d.total_bytes), what: holds(d) })}`)}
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
  const { t } = useTranslation("ci");
  const p = c.parts;
  const kinds = p
    ? [
        { name: t("runner_caches.jobs"), ...p.jobs },
        { name: t("pins.actions"), ...p.actions },
        { name: t("pins.functions"), ...p.functions },
      ].filter((k) => k.bytes > 0)
    : [];
  const named = c.projects.filter((x) => x.bytes > 0).map((x) => ({ name: x.project_path ?? t("runner_caches.project", { id: x.project_id }), to: x.project_path ? `/${x.project_path}` : undefined, bytes: x.bytes }));
  const others = (p?.jobs.bytes ?? 0) - named.reduce((n, x) => n + x.bytes, 0);
  return (
    <Section title={t("runner_caches.title")} description={t("runner_caches.hint")}>
      <div className="card runner-caches">
        <div className="runner-figures">
          <QuotaBar label={t("runner_caches.count", { count: c.entries })} used={c.bytes} quota={c.max_bytes} tone="plain" />
          {c.mirrors && <QuotaBar label={t("runner_caches.mirrors", { count: c.mirrors.entries })} used={c.mirrors.bytes} quota={c.mirrors.max_bytes} tone="plain" />}
        </div>
        {kinds.length > 0 && (
          <div className="stack" style={{ gap: 8 }}>
            <strong className="small">{t("runner_caches.what")}</strong>
            <StorageKinds parts={kinds} total={c.bytes} />
          </div>
        )}
        {named.length > 0 && (
          <div className="stack" style={{ gap: 8 }}>
            <strong className="small">{t("runner_caches.by_project")}</strong>
            <StorageKinds parts={named} total={p?.jobs.bytes ?? c.bytes} />
            {others > 0 && <span className="small muted">{t("runner_caches.others", { size: size(others) })}</span>}
          </div>
        )}
      </div>
    </Section>
  );
}
