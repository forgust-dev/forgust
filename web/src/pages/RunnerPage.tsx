import { useState } from "react";
import { Link, useLocation, useNavigate, useParams } from "react-router-dom";
import { useInfiniteQuery, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, KeyRound, Pencil, Trash2 } from "lucide-react";
import { api, qs, timeAgo, type S } from "../api/client";
import { Empty, ListHead, Q, Section } from "../components/ui";
import { span } from "../components/numbers";
import { AddRunner, EditRunnerDialog, MachineLine, RUNNER_REFRESH, RunnerStatus, runnerName, slotsOf, useRunnerActions } from "./project/ci/Runners";
import { Lasted, StatusBadge, isActive } from "./project/ci/Status";

// One runner (who may manage it): its settings, its machines, the jobs it ran.

export function RunnerPage() {
  const { id } = useParams();
  const loc = useLocation();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const [editing, setEditing] = useState(false);
  // its new token, in the window that gives the command; kept while that one goes out
  const [reset, setReset] = useState<{ token: string; open: boolean } | null>(null);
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
  return (
    <div className="page stack list-page">
      {from && (
        <Link to={from} className="small muted row" style={{ gap: 4 }}>
          <ArrowLeft size={13} /> Runners
        </Link>
      )}
      <Q q={q}>
        {(r) => (
          <>
            <ListHead
              title={`Runner #${r.id}${runnerName(r) ? ` · ${runnerName(r)}` : ""}`}
              sub={
                <span className="row wrap" style={{ gap: 6 }}>
                  <RunnerStatus r={r} /> <span className="badge">{r.kind}</span> created {timeAgo(r.created_at)}
                  {r.contacted_at && ` · seen ${timeAgo(r.contacted_at)}`}
                </span>
              }
            >
              {r.can_manage && (
                <>
                  <button className="btn" onClick={() => pause(r)}>
                    {r.paused ? "Resume" : "Pause"}
                  </button>
                  <button className="btn" onClick={() => setEditing(true)}>
                    <Pencil size={14} /> Edit
                  </button>
                  <button
                    className="btn"
                    onClick={async () => {
                      const token = await resetToken(r);
                      if (token) setReset({ token, open: true });
                    }}
                  >
                    <KeyRound size={14} /> Reset token
                  </button>
                  <button className="btn danger" onClick={() => remove(r)}>
                    <Trash2 size={14} /> Delete
                  </button>
                </>
              )}
            </ListHead>
            <EditRunnerDialog r={editing ? r : null} onClose={() => setEditing(false)} onSaved={refresh} />
            {reset && (
              <AddRunner
                key={reset.token}
                open={reset.open}
                title="Reset token"
                again={{ r, token: reset.token }}
                onClose={() => {
                  setReset({ ...reset, open: false });
                  refresh();
                }}
              />
            )}
            <dl className="facts-bar">
              <div>
                <dt>Running now</dt>
                <dd>{r.running_jobs === 1 ? "1 job" : `${r.running_jobs} jobs`}</dd>
              </div>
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
            <RunnerJobs id={r.id} />
          </>
        )}
      </Q>
    </div>
  );
}

function RunnerJobs({ id }: { id: number }) {
  const q = useInfiniteQuery({
    queryKey: ["runner-jobs", String(id)],
    queryFn: ({ pageParam }) => api.get<S["RunnerJob"][]>(`/runners/${id}/jobs${qs({ before: pageParam ?? undefined })}`),
    initialPageParam: null as number | null,
    getNextPageParam: (last) => (last.length === 50 ? last[last.length - 1].id : undefined),
    // jobs that run: their state follows, while only the newest page is loaded (polling refetches every page)
    refetchInterval: (query) => {
      const pages = query.state.data?.pages;
      return pages?.length === 1 && pages[0].some((j) => isActive(j.status)) ? RUNNER_REFRESH : false;
    },
  });
  const jobs = q.data?.pages.flat() ?? [];
  return (
    <Section title="Jobs" description="The latest jobs it ran, newest first.">
      <Q q={{ ...q, data: q.data && jobs }}>
        {(jobs) =>
          jobs.length === 0 ? (
            <Empty>No jobs yet.</Empty>
          ) : (
            <div className="list">
              {jobs.map((j) => {
                const web = `/${j.project_path}/-`;
                const ran = j.started_at && j.finished_at ? (Date.parse(j.finished_at) - Date.parse(j.started_at)) / 1000 : null;
                return (
                  <div className="item" key={j.id}>
                    <StatusBadge status={j.status} to={`${web}/jobs/${j.id}`} />
                    <div className="grow stack" style={{ gap: 2, minWidth: 0 }}>
                      <span>
                        <Link to={`${web}/jobs/${j.id}`}>{j.name}</Link> <span className="faint">#{j.id}</span>
                      </span>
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
              })}
            </div>
          )
        }
      </Q>
      {q.hasNextPage && (
        <button className="btn small" disabled={q.isFetchingNextPage} onClick={() => q.fetchNextPage()}>
          {q.isFetchingNextPage ? "Loading…" : "Older jobs"}
        </button>
      )}
    </Section>
  );
}

function MachineRow({ m }: { m: S["MachineDto"] }) {
  const slots = m.connected ? slotsOf(m) : null;
  return (
    <div className="list">
      <div className="item">
        <div className="grow small">
          <MachineLine m={m} />
          {m.ip_address && <span className="faint"> · {m.ip_address}</span>}
        </div>
        {slots && (
          <span className="badge" title={`${slots.kinds}: ${slots.used} of ${slots.total} slots busy`}>
            {slots.used}/{slots.total}
          </span>
        )}
      </div>
    </div>
  );
}
