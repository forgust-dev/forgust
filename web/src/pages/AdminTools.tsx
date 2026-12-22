import { useEffect, useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, ArrowUpCircle, CheckCircle2, RefreshCw, ShieldAlert, Trash2, XCircle } from "lucide-react";
import { api, bytes, plural, qs, timeAgo, type S } from "../api/client";
import { Card, ErrorBox, Field, FilterTabs, Q, SearchField, Stat, useDebounced } from "../components/ui";
import { ColumnChart, QueueTimes, day } from "../components/charts";
import { DecideCard, type DecideRow } from "../components/decide";
import { useConfirm } from "../shell/dialog";
import { Fact } from "./InstanceCard";
import { RowActions, Select } from "../components/controls";
import { VisibilityBadge } from "../components/visibility";
import { EmptyRow } from "../components/settings";
import { useAct, useToast } from "../shell/toast";
import { useSession } from "../session";
import { SaveRow, useSaved } from "../components/settings";

// Admin > Overview, Storage, Jobs and Health: read-only views.

/** Where an administrator acts on a health check that is not ok. */
const HEALTH_LINK: Record<string, { to: string; label: string }> = {
  Runners: { to: "/admin/runners", label: "Runners" },
  "Background jobs": { to: "/admin/jobs", label: "Jobs" },
  "Blob store": { to: "/admin/storage", label: "Storage" },
};

/**
 * The overview's emphasized card: what needs an administrator now (health checks
 * that warn or fail, a newer release). None when everything is fine.
 */
function NeedsAdmin({ checks, update }: { checks: S["HealthCheck"][]; update?: S["UpdateStatus"] }) {
  const rows: DecideRow[] = checks
    .filter((c) => c.status !== "ok")
    .map((c) => {
      const link = HEALTH_LINK[c.name];
      return {
        key: c.name,
        tone: c.status === "warn" ? "warn" : "bad",
        text: (
          <>
            <strong>{c.name}</strong> · {c.detail}
          </>
        ),
        aside: link && <Link to={link.to}>{link.label}</Link>,
      };
    });
  if (update?.available) {
    rows.unshift({
      key: "update",
      tone: "warn",
      icon: <ArrowUpCircle size={16} className="check-icon warn" aria-hidden />,
      text: (
        <>
          <strong>Forgust {update.available}</strong> is out · this server runs {update.current}
        </>
      ),
      aside: update.url && (
        <a href={update.url} target="_blank" rel="noreferrer">
          Release notes
        </a>
      ),
    });
  }
  if (rows.length === 0) return null;
  const failing = rows.some((r) => r.tone === "bad");
  return (
    <DecideCard
      label="Needs an administrator"
      late={failing}
      eyebrow={
        <>
          <ShieldAlert size={14} aria-hidden /> Needs an administrator
        </>
      }
      title={`${rows.length} thing${rows.length === 1 ? " needs" : "s need"} you`}
      sub={failing ? "Something is failing: see the health checks." : "From the health checks and the release check."}
      actions={
        <Link className="btn run" to="/admin/health">
          Open Health
        </Link>
      }
      rows={rows}
    />
  );
}


export function AdminOverview() {
  const q = useQuery({ queryKey: ["admin-overview"], queryFn: () => api.get<S["Overview"]>("/admin/overview"), refetchInterval: 30_000 });
  // the Health page's checks and the sidebar's release check: the same requests. Not
  // polled, and kept a while: a check writes and deletes an object in the blob store
  // (the Health page itself checks afresh)
  const health = useQuery({ queryKey: ["admin-health"], queryFn: () => api.get<S["Health"]>("/admin/health"), staleTime: 300_000 });
  const update = useQuery({ queryKey: ["admin-update"], queryFn: () => api.get<S["UpdateStatus"]>("/admin/update"), staleTime: 3_600_000 });
  // the counts wait for the checks, whose card comes first, so that it does not push the page
  // down as it comes: 1.5 s at most (a slow blob store), then it comes when it does
  const [waitedOut, setWaitedOut] = useState(false);
  useEffect(() => {
    const t = window.setTimeout(() => setWaitedOut(true), 1500);
    return () => window.clearTimeout(t);
  }, []);
  const all = {
    isLoading: q.isLoading || (!waitedOut && (health.isPending || update.isPending)),
    error: q.error,
    data: q.data ? { o: q.data, checks: health.data?.checks ?? [] } : undefined,
  };
  return (
    <Q q={all}>
      {({ o, checks }) => {
        const c = o.counts;
        const ci = o.ci;
        return (
          <div className="stack" style={{ gap: 20 }}>
            <NeedsAdmin checks={checks} update={update.data} />
            <div className="admin-overview">
              <Card title="CI, last 30 days">
                <div className="stack">
                  <div className="stat-grid">
                    <Stat label="Jobs" value={ci.jobs_last_30_days} hint="last 30 days" />
                    <Stat label="Waiting for a runner" value={ci.jobs_queued} hint={`${ci.jobs_running} running now`} />
                    <Stat label="Runners online" value={`${ci.runners_online} / ${ci.runners}`} hint={`${ci.runners_paused} paused · seen in the last hour`} to="/admin/runners" />
                  </div>
                  <PipelinesChart days={ci.pipelines_per_day} />
                  {ci.queue_by_tags.length > 0 && (
                    <div>
                      <h3 className="small">Waiting for a runner, by tags</h3>
                      <QueueTimes label="Waiting for a runner, by tags" rows={ci.queue_by_tags} />
                    </div>
                  )}
                  {ci.busiest_projects.length > 0 && (
                    <div>
                      <h3 className="small">Most pipelines</h3>
                      <div className="list">
                        {ci.busiest_projects.map((b) => (
                          <div className="item small" key={b.project_id}>
                            <Link className="grow" to={`/${b.full_path}/-/pipelines`}>
                              {b.full_path}
                            </Link>
                            <span className="mono">{b.pipelines}</span>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              </Card>

              <aside className="repo-about" aria-label="This instance">
                <section className="side-card">
                  <h2>Instance</h2>
                  <dl className="side-facts">
                    {/* everyone counted, the blocked too: the line under it says how many of them */}
                    <Fact
                      label="Users"
                      value={c.users_active + c.users_blocked}
                      hint={[`${c.users_blocked} blocked`, plural(c.users_admins, "admin"), c.users_unconfirmed > 0 && `${c.users_unconfirmed} unconfirmed`].filter(Boolean).join(" · ")}
                      to="/admin/users"
                    />
                    <Fact label="Bots" value={c.bots} hint="Project, group and Renovate bots" />
                    <Fact label="Groups" value={c.groups} />
                    <Fact label="Projects" value={c.projects} to="/admin/projects" />
                    <Fact label="Open merge requests" value={c.merge_requests_open} hint={`${c.merge_requests_merged} merged`} />
                    <Fact label="Open issues" value={c.issues_open} hint={`${c.issues_closed} closed`} />
                    <Fact
                      label="Dependency updates"
                      value={`${o.renovate_projects} project${o.renovate_projects === 1 ? "" : "s"}`}
                      hint={`${o.renovate_runs} run${o.renovate_runs === 1 ? "" : "s"} going on`}
                      to="/admin/dependency-updates"
                    />
                  </dl>
                </section>
                <section className="side-card">
                  <h2>Server</h2>
                  <dl className="side-facts">
                    <Fact label="Version" value={<span className="mono">{o.version}</span>} />
                    <Fact label="Blob store" value={<span className="mono">{o.blob_backend}</span>} to="/admin/storage" />
                    <Fact label="Cached responses" value={o.cache_entries} />
                    <Fact label="Live git cat-file processes" value={o.git_processes} />
                  </dl>
                  <p className="side-fact-hint" style={{ marginTop: 10 }}>
                    More in the <a href="/metrics">Prometheus metrics</a> and <Link to="/admin/health">Health</Link>.
                  </p>
                </section>
              </aside>
            </div>
          </div>
        );
      }}
    </Q>
  );
}

/** Pipelines per day, stacked by outcome (status colors: they mean the state), passed on the baseline. */
function PipelinesChart({ days }: { days: S["PipelineDay"][] }) {
  const total = days.reduce((n, d) => n + d.success + d.failed + d.other, 0);
  return (
    <ColumnChart
      title="Pipelines per day"
      sub={`${total} in 30 days`}
      stacked
      series={[
        { label: "Passed", tone: "ok" },
        { label: "Failed", tone: "danger" },
        { label: "Other", tone: "neutral" },
      ]}
      points={days.map((d) => ({ label: day(d.day), values: [d.success, d.failed, d.other] }))}
    />
  );
}

/** What is kept, and where: on the server's disk, in the blob store, or in the database. */
const KINDS: { key: keyof S["StorageKinds"]; label: string; store?: "disk" | "blobs" }[] = [
  { key: "repositories", label: "Git repositories", store: "disk" },
  { key: "lfs", label: "Git LFS", store: "blobs" },
  { key: "artifacts", label: "CI artifacts", store: "blobs" },
  { key: "ci_caches", label: "CI caches", store: "blobs" },
  { key: "job_logs_archived", label: "Job logs (archived)", store: "blobs" },
  { key: "job_logs_live", label: "Job logs (in the database)" },
  { key: "registry", label: "Container registry", store: "blobs" },
  { key: "uploads", label: "Uploads", store: "blobs" },
];

/** What each family of unreferenced objects is (`blob_scan.rs`). */
const ORPHANS: Record<string, string> = {
  lfs: "LFS objects without a record",
  lfs_unused: "LFS objects no project uses (deleted after a day)",
  registry: "Image layers and manifests without a record",
  registry_uploads: "Image uploads no longer in progress",
  ci: "CI artifacts and job logs without a job",
  uploads: "Attachments without a record",
  avatars: "Avatars of deleted users, projects and groups",
  tmp: "Interrupted writes",
  unrecognized: "Keys Forgust does not write (not counted)",
};

export function AdminStorage() {
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["admin-storage"], queryFn: () => api.get<S["StorageOverview"]>("/admin/storage") });
  const scanning = q.data?.scan && !q.data.scan.finished_at;
  // follow a scan while it runs
  useQuery({
    queryKey: ["admin-storage", "poll"],
    queryFn: async () => {
      await qc.invalidateQueries({ queryKey: ["admin-storage"], exact: true });
      return 1;
    },
    enabled: !!scanning,
    refetchInterval: 3000,
  });
  const scan = useMutation({ mutationFn: () => api.post("/admin/storage/scan", {}), onSuccess: () => qc.invalidateQueries({ queryKey: ["admin-storage"] }) });
  return (
    <Q q={q}>
      {(s) => (
        <div className="stack" style={{ gap: 20 }}>
          <div className="stat-grid">
            <Stat label="Total" value={bytes(s.total)} />
            {KINDS.map((k) => (
              <Stat key={k.key} label={k.label} value={bytes(s.kinds[k.key])} hint={k.store === "disk" ? "on this server's disk" : k.store === "blobs" ? `in ${s.blob_backend === "s3" ? "S3" : "the blob store"}` : undefined} />
            ))}
            {s.code_index && (
              <Stat
                label="Code search index"
                value={bytes(s.code_index.bytes)}
                hint={`on this server's disk · ${s.code_index.files} files · ${s.code_index.projects} of ${s.code_index.projects_total} projects indexed`}
              />
            )}
          </div>
          <Card
            title="Blob store contents"
            actions={
              <button className="btn small" disabled={!!scanning || scan.isPending} onClick={() => scan.mutate()}>
                <RefreshCw size={13} /> {scanning ? "Scanning…" : s.scan ? "Scan again" : "Scan"}
              </button>
            }
          >
            <ErrorBox error={scan.error} />
            {!s.scan ? (
              <p className="small muted" style={{ margin: 0 }}>
                What the bucket holds, by top-level prefix: a scan lists every object (in the background; on a large bucket it takes minutes).
              </p>
            ) : (
              <div className="stack">
                <p className="small muted" style={{ margin: 0 }}>
                  {scanning ? `Started ${timeAgo(s.scan.started_at)}…` : `Scanned ${timeAgo(s.scan.finished_at!)}${s.scan.complete ? "" : " (stopped at its limits: partial)"}.`}
                  {s.scan.error && <span className="error-text"> {s.scan.error}</span>}
                </p>
                {s.scan.prefixes.length > 0 && (
                  <table className="table small phone-rows">
                    <thead>
                      <tr>
                        <th>Prefix</th>
                        <th className="num">Objects</th>
                        <th className="num">Size</th>
                      </tr>
                    </thead>
                    <tbody>
                      {s.scan.prefixes.map((p) => (
                        <tr key={p.prefix}>
                          <td className="mono">{p.prefix || "(root)"}/</td>
                          <td className="num" data-label="Objects">
                            {p.objects.toLocaleString()}
                          </td>
                          <td className="num" data-label="Size">
                            {bytes(p.bytes)}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                )}
                {!scanning && !s.scan.error && <Orphans scan={s.scan} />}
              </div>
            )}
          </Card>

          <Card title="Largest projects">
            <div className="table-scroll">
            <table className="table small phone-rows">
              <thead>
                <tr>
                  <th>Project</th>
                  <th className="num">Repository</th>
                  <th className="num">LFS</th>
                  {/* what the tiles above call CI artifacts, CI caches and archived job logs, together */}
                  <th className="num" title="CI artifacts, CI caches and archived job logs">
                    CI files
                  </th>
                  <th className="num">Registry</th>
                  <th className="num">Uploads</th>
                  <th className="num">Total</th>
                  <th className="num">Quota</th>
                </tr>
              </thead>
              <tbody>
                {s.projects.map((p) => (
                  <tr key={p.project_id}>
                    <td>
                      <Link to={`/${p.full_path}/-/settings`}>{p.full_path}</Link>
                    </td>
                    <td className="num" data-label="Repository">
                      {bytes(p.repository)}
                    </td>
                    <td className="num" data-label="LFS">
                      {bytes(p.lfs)}
                    </td>
                    <td className="num" data-label="CI files">
                      {bytes(p.artifacts)}
                    </td>
                    <td className="num" data-label="Registry">
                      {bytes(p.registry)}
                    </td>
                    <td className="num" data-label="Uploads">
                      {bytes(p.uploads)}
                    </td>
                    <td className="num strong" data-label="Total">
                      {bytes(p.total)}
                    </td>
                    <td className="num" data-label="Quota">
                      <QuotaCell label={`Quota of ${p.full_path}`} value={p.quota ?? null} used={p.total} path={`/admin/projects/${p.project_id}/quota`} />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            </div>
          </Card>

          <Card title="Storage quotas">
            <DefaultQuota value={s.default_quota ?? null} />
          </Card>

          <Card title="Largest groups and users">
            <table className="table small phone-rows">
              <thead>
                <tr>
                  <th>Namespace</th>
                  <th className="num">Projects</th>
                  <th className="num">Total</th>
                  <th className="num">Quota</th>
                </tr>
              </thead>
              <tbody>
                {s.namespaces.map((n) => (
                  <tr key={n.namespace_id}>
                    <td>
                      <Link to={`/${n.full_path}`}>{n.full_path}</Link> <span className="faint">{n.kind === "group" ? "group" : "user"}</span>
                    </td>
                    <td className="num" data-label="Projects">
                      {n.projects}
                    </td>
                    <td className="num strong" data-label="Total">
                      {bytes(n.total)}
                    </td>
                    <td className="num" data-label="Quota">
                      <QuotaCell
                        label={`Quota of ${n.full_path}`}
                        value={n.own_quota ?? null}
                        effective={n.quota ?? null}
                        used={n.total}
                        path={`/admin/namespaces/${n.namespace_id}/quota`}
                        withDefault
                      />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </Card>
        </div>
      )}
    </Q>
  );
}

export function AdminJobs() {
  const qc = useQueryClient();
  const confirm = useConfirm();
  const q = useQuery({ queryKey: ["admin-jobs"], queryFn: () => api.get<S["JobsOverview"]>("/admin/jobs"), refetchInterval: 10_000 });
  const tasks = useQuery({ queryKey: ["admin-tasks"], queryFn: () => api.get<S["Runnable"][]>("/admin/tasks") });
  const act = useAct(() => qc.invalidateQueries({ queryKey: ["admin-jobs"] }), { always: true });
  return (
    <Q q={q}>
      {(j) => (
        <div className="stack" style={{ gap: 20 }}>
          <Card title="Background jobs by task">
            {j.queues.length === 0 ? (
              <p className="small muted" style={{ margin: 0 }}>
                Nothing queued.
              </p>
            ) : (
              <table className="table small phone-rows">
                <thead>
                  <tr>
                    <th>Task</th>
                    <th className="num">Queued</th>
                    <th className="num">Running</th>
                    <th className="num">Retrying</th>
                    <th className="num">Failed</th>
                  </tr>
                </thead>
                <tbody>
                  {j.queues.map((t) => (
                    <tr key={t.task}>
                      <td className="mono">{t.task}</td>
                      <td className="num" data-label="Queued">
                        {t.queued}
                      </td>
                      <td className="num" data-label="Running">
                        {t.running}
                      </td>
                      <td className="num" data-label="Retrying">
                        {t.retrying}
                      </td>
                      <td className={`num ${t.failed ? "error-text strong" : ""}`} data-label="Failed">
                        {t.failed}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
            <p className="small muted" style={{ margin: "8px 0 0" }}>
              Scheduled tasks (every minute: CI housekeeping; every 5 minutes: cleanup; hourly: repository maintenance; every 6 hours: the release check) come back once done.
            </p>
          </Card>
          <Card title="Run now">
            <Q q={tasks}>
              {(list) => (
                <div className="list">
                  {list.map((t) => (
                    <div className="item small wrap" key={t.task}>
                      <div className="grow" style={{ minWidth: 0 }}>
                        <code>{t.task}</code>
                        <div className="muted">{t.description}</div>
                      </div>
                      <button className="btn small" onClick={() => act(() => api.post(`/admin/tasks/${t.task}`), `${t.task} queued`)}>
                        Run now
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </Q>
          </Card>
          {/* a row per task and error, in words: hundreds failed the same way are one row, retried or dropped together */}
          <Card title="Failed jobs">
            {j.failed_groups.length === 0 ? (
              <p className="small muted" style={{ margin: 0 }}>
                None: every job ran or will try again.
              </p>
            ) : (
              <div className="list">
                {j.failed_groups.map((g) => {
                  const one = g.count === 1;
                  const group = { task: g.task, key: g.key };
                  return (
                    <div className="item small wrap failed-group" key={`${g.task} ${g.key}`}>
                      <XCircle size={14} className="ic-danger" />
                      <div className="grow">
                        <div>
                          <code>{g.task}</code> {one ? "once" : `${plural(g.count, "time")}`}: {g.says || "no error recorded"}
                        </div>
                        {g.error && g.error !== g.says && (
                          <div className="faint mono ellipsis" title={g.error}>
                            {g.error}
                          </div>
                        )}
                        <div className="faint" title={new Date(g.last_at).toLocaleString()}>
                          {one ? timeAgo(g.last_at) : `since ${timeAgo(g.since)}, the last ${timeAgo(g.last_at)}`}
                        </div>
                      </div>
                      <div className="row failed-actions" style={{ gap: 6 }}>
                        <button className="btn small" onClick={() => act(() => api.post("/admin/jobs/failed/retry", group), one ? `${g.task} queued again` : `${g.count} ${g.task} jobs queued again`)}>
                          {one ? "Retry" : "Retry all"}
                        </button>
                        <button
                          className="btn small danger"
                          onClick={async () => {
                            const ok = await confirm({
                              title: one ? `Drop the failed ${g.task} job?` : `Drop the ${g.count} failed ${g.task} jobs?`,
                              body: one ? "Whatever it was doing will not happen." : "Whatever they were doing will not happen.",
                              action: one ? "Drop job" : "Drop all",
                              danger: true,
                            });
                            if (ok) act(() => api.post("/admin/jobs/failed/drop", group), one ? "Job dropped" : `${g.count} jobs dropped`);
                          }}
                        >
                          {one ? "Drop" : "Drop all"}
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </Card>
        </div>
      )}
    </Q>
  );
}

export function AdminHealth() {
  const q = useQuery({ queryKey: ["admin-health"], queryFn: () => api.get<S["Health"]>("/admin/health") });
  return (
    <Q q={q}>
      {(h) => (
        <div className="stack">
          <div className="list">
            {h.checks.map((c) => (
              <div className="item health-row" key={c.name}>
                {c.status === "ok" ? <CheckCircle2 size={16} className="ic-ok" aria-label="OK" /> : c.status === "warn" ? <AlertTriangle size={16} className="ic-warn" aria-label="Warning" /> : <XCircle size={16} className="ic-danger" aria-label="Failing" />}
                <strong className="health-name">{c.name}</strong>
                <span className="grow small health-detail">{c.detail}</span>
                {/* how long it took to answer, said so */}
                {c.millis != null && <span className="small faint nowrap">answered in {c.millis}&nbsp;ms</span>}
              </div>
            ))}
          </div>
          <div>
            <button className="btn small" onClick={() => q.refetch()} disabled={q.isFetching}>
              <RefreshCw size={13} /> Check again
            </button>
          </div>
          <TestEmail />
        </div>
      )}
    </Q>
  );
}


/** Send a test email now: the answer says whether the server accepted it. Without email set up,
 *  it waits for it, and says where it is set up. */
function TestEmail() {
  const toast = useToast();
  const { emailEnabled } = useSession();
  const [to, setTo] = useState("");
  const send = useMutation({
    mutationFn: () => api.post<{ sent: string }>("/admin/health/email", { to: to || null }),
    onSuccess: (r) => toast.ok(`Sent to ${r.sent}: check the inbox`),
  });
  return (
    <Card title="Test email">
      {!emailEnabled && (
        <p className="small muted" style={{ marginTop: 0 }}>
          Once email is set up (<code>smtp_url</code> under <code>[email]</code> in the server&apos;s configuration), send one here to check that it arrives.
        </p>
      )}
      <form
        className="row wrap"
        style={{ gap: 8 }}
        onSubmit={(e) => {
          e.preventDefault();
          send.mutate();
        }}
      >
        <input type="email" placeholder="Your own address when empty" value={to} onChange={(e) => setTo(e.target.value)} aria-label="Send to" style={{ maxWidth: 320 }} disabled={!emailEnabled} />
        <button className="btn" disabled={send.isPending || !emailEnabled}>
          Send a test email
        </button>
      </form>
      <ErrorBox error={send.error} />
    </Card>
  );
}

/** Every project or group: what they keep, how busy they are; links to act on them. */
export function AdminProjects() {
  const toast = useToast();
  const [kind, setKind] = useState<"projects" | "groups">("projects");
  const [sort, setSort] = useState<"activity" | "size" | "name">("activity");
  const [search, setSearch] = useState("");
  const term = useDebounced(search, 250);
  const projects = useQuery({
    queryKey: ["admin-projects", term, sort],
    queryFn: () => api.get<S["AdminProject"][]>(`/admin/projects${qs({ search: term, sort, per_page: 100 })}`),
    enabled: kind === "projects",
  });
  const groups = useQuery({
    queryKey: ["admin-groups", term],
    queryFn: () => api.get<S["AdminGroup"][]>(`/admin/groups${qs({ search: term, per_page: 100 })}`),
    enabled: kind === "groups",
  });
  const repack = async (p: S["AdminProject"]) => {
    try {
      await api.post(`/admin/projects/${p.id}/maintenance`);
      toast.ok(`${p.full_path}: repack queued`);
    } catch (e) {
      toast.error(e);
    }
  };
  return (
    <div className="stack">
      <div className="list-toolbar">
        <FilterTabs
          label="Show"
          value={kind}
          onChange={setKind}
          options={[
            { value: "projects", label: "Projects" },
            { value: "groups", label: "Groups" },
          ]}
        />
        {/* an order, not a view: a menu beside the search, as the dashboard's, not more tabs beside Projects | Groups */}
        <div className="dash-controls">
          {kind === "projects" && (
            <Select
              label="Sort by"
              value={sort}
              onChange={(v) => setSort(v as typeof sort)}
              options={[
                { value: "activity", label: "Last active first" },
                { value: "size", label: "Largest first" },
                { value: "name", label: "Name, A to Z" },
              ]}
            />
          )}
          <SearchField value={search} onChange={setSearch} placeholder="Path or name" />
        </div>
      </div>
      {kind === "projects" ? (
        <Q q={projects}>
          {(list) => (
            <table className="table small phone-rows">
              <thead>
                <tr>
                  <th>Project</th>
                  <th>Visibility</th>
                  <th className="num">Size</th>
                  <th className="num hide-narrow">Open MRs</th>
                  <th className="num hide-narrow">Pipelines (30 d)</th>
                  <th className="hide-narrow">Last activity</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {list.map((p) => (
                  <tr key={p.id}>
                    <td>
                      <Link to={`/${p.full_path}`}>{p.full_path}</Link>
                    </td>
                    <td>
                      <VisibilityBadge v={p.visibility} />
                    </td>
                    <td className="num" data-label="Size" title={`repository ${bytes(p.repository)}`}>
                      {bytes(p.total)}
                    </td>
                    <td className="num hide-narrow">{p.open_merge_requests}</td>
                    <td className="num hide-narrow">{p.pipelines_30_days}</td>
                    <td className="muted nowrap hide-narrow" title={new Date(p.last_activity_at).toLocaleString()}>
                      {timeAgo(p.last_activity_at)}
                    </td>
                    <td className="actions" style={{ textAlign: "right" }}>
                      <RowActions
                        name={p.full_path}
                        items={[
                          { label: "Repack", onSelect: () => void repack(p) },
                          { label: "Settings", to: `/${p.full_path}/-/settings` },
                        ]}
                      />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </Q>
      ) : (
        <Q q={groups}>
          {(list) => (
            <table className="table small phone-rows">
              <thead>
                <tr>
                  <th>Group</th>
                  <th>Visibility</th>
                  <th className="num">Projects</th>
                  <th className="num">Subgroups</th>
                  <th className="num">Members</th>
                  <th className="hide-narrow">Created</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {list.map((g) => (
                  <tr key={g.id}>
                    <td>
                      <Link to={`/${g.full_path}`}>{g.full_path}</Link>
                    </td>
                    <td>
                      <VisibilityBadge v={g.visibility} />
                    </td>
                    <td className="num" data-label="Projects">
                      {g.projects}
                    </td>
                    <td className="num" data-label="Subgroups">
                      {g.subgroups}
                    </td>
                    <td className="num" data-label="Members">
                      {g.members}
                    </td>
                    <td className="muted nowrap hide-narrow">{timeAgo(g.created_at)}</td>
                    <td className="actions" style={{ textAlign: "right" }}>
                      <RowActions name={g.full_path} items={[{ label: "Settings", to: `/${g.full_path}/-/settings` }]} />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </Q>
      )}
    </div>
  );
}

/** Backups of the database and the repositories, made in the background. */
export function AdminBackups() {
  const qc = useQueryClient();
  const confirm = useConfirm();
  const q = useQuery({ queryKey: ["admin-backups"], queryFn: () => api.get<S["Backups"]>("/admin/backups"), refetchInterval: (r) => (r.state.data?.running ? 3000 : false) });
  const act = useAct(() => qc.invalidateQueries({ queryKey: ["admin-backups"] }), { always: true });
  return (
    <Q q={q}>
      {(b) => (
        <div className="stack">
          <div className="banner" role="note">
            <AlertTriangle size={16} />
            <span className="grow small">
              A backup holds the <strong>database and every repository</strong>, not the blob store (LFS, artifacts, registry, uploads): back that up with its own tools (S3
              versioning or replication, or a copy of the blobs directory). Restore with <code>forgust restore --input &lt;dir&gt;</code>. Copy backups off this server.
            </span>
          </div>
          <div className="row wrap" style={{ gap: 8 }}>
            <button className="btn primary" aria-busy={b.running} disabled={b.running} onClick={() => act(() => api.post("/admin/backups"), "Backup started")}>
              {b.running ? "Backing up…" : "Back up now"}
            </button>
            <span className="small muted" style={{ minWidth: 0, overflowWrap: "anywhere" }}>
              Into <code>{b.location}</code> (on the server)
            </span>
          </div>
          {b.backups.length === 0 ? (
            <EmptyRow>No backup made from here yet.</EmptyRow>
          ) : (
            <div className="list">
              {b.backups.map((x) => (
                <div className="item small" key={x.name}>
                  {x.complete ? <CheckCircle2 size={14} className="ic-ok" aria-label="Complete" /> : <AlertTriangle size={14} className="ic-warn" aria-label="Incomplete" />}
                  <code className="grow">{x.name}</code>
                  <span className="muted">{x.complete ? `${x.repositories} repositories` : b.running ? "in progress" : "incomplete (failed?)"}</span>
                  <span className="mono">{bytes(x.bytes)}</span>
                  {x.created_at && <span className="faint nowrap">{timeAgo(x.created_at)}</span>}
                  <button
                    className="icon-btn"
                    title="Delete"
                    aria-label={`Delete backup ${x.name}`}
                    onClick={async () => {
                      const ok = await confirm({ title: `Delete the backup ${x.name}?`, body: "Its files are removed from the server.", action: "Delete backup", danger: true });
                      if (ok) act(() => api.del(`/admin/backups/${x.name}`), "Backup deleted");
                    }}
                  >
                    <Trash2 size={15} />
                  </button>
                </div>
              ))}
            </div>
          )}
          <p className="small muted" style={{ margin: 0 }}>
            A failed backup shows its error in <Link to="/admin/jobs">Jobs</Link>.
          </p>
        </div>
      )}
    </Q>
  );
}

/** The scan's dry run: objects nothing references, by family. */
function Orphans({ scan }: { scan: S["BlobScan"] }) {
  const counted = scan.orphans.filter((o) => o.family !== "unrecognized");
  const total = counted.reduce((n, o) => n + o.bytes, 0);
  return (
    <div className="stack" style={{ gap: 8 }}>
      <h4 style={{ margin: 0 }}>Not referenced</h4>
      <p className="small muted" style={{ margin: 0 }}>
        {counted.length === 0
          ? "Every object older than a day belongs to something."
          : `${bytes(total)} in objects older than a day that nothing refers to${scan.complete ? "" : " (in the part scanned)"}. A report only: nothing is deleted.`}
      </p>
      {scan.orphans.length > 0 && (
        <table className="table small">
          <thead>
            <tr>
              <th>What</th>
              <th>For example</th>
              <th className="num">Objects</th>
              <th className="num">Size</th>
            </tr>
          </thead>
          <tbody>
            {scan.orphans.map((o) => (
              <tr key={o.family} className={o.family === "unrecognized" ? "muted" : undefined}>
                <td>{ORPHANS[o.family] ?? o.family}</td>
                <td className="mono small" style={{ wordBreak: "break-all" }}>
                  {o.sample[0]}
                  {o.objects > 1 && <span className="muted"> …</span>}
                </td>
                <td className="num">{o.objects.toLocaleString()}</td>
                <td className="num">{bytes(o.bytes)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

const GB = 1024 ** 3;

/** Bytes typed as GB ("1.5"), or null for an empty field. */
function parseGb(v: string): number | null {
  const n = Number(v.replace(",", "."));
  return v.trim() === "" || !isFinite(n) || n < 0 ? null : Math.round(n * GB);
}

/** The instance's default quota for top-level groups and personal namespaces. */
function DefaultQuota({ value }: { value: number | null }) {
  const qc = useQueryClient();
  // saved as every setting is: Save greys until the field changes, "Saved" beside it after
  const form = useSaved(value ? String(+(value / GB).toFixed(2)) : "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const save = async (e: FormEvent) => {
    e.preventDefault();
    setSaving(true);
    setError(null);
    try {
      await api.put("/admin/storage/quota", { bytes: parseGb(form.value) });
      form.done();
      qc.invalidateQueries({ queryKey: ["admin-storage"] });
    } catch (err) {
      setError(err);
    } finally {
      setSaving(false);
    }
  };
  return (
    <form className="stack" onSubmit={save}>
      <p className="small muted" style={{ margin: 0 }}>
        Each top-level group and personal namespace gets this quota for all its projects, unless it has its own (below). A project can also have its own. Once a quota is full, new
        pushes, commits, merges, LFS files, CI artifacts, images and uploads are refused; Owners get an email at 80% and 100%.
      </p>
      <ErrorBox error={error} />
      <Field label="Default quota (GB)">
        <input inputMode="decimal" value={form.value} onChange={(e) => form.set(e.target.value)} placeholder="No quota" style={{ maxWidth: 160 }} />
      </Field>
      <SaveRow dirty={form.dirty} busy={saving} saved={form.saved} />
    </form>
  );
}

/** A quota in a table, edited in place. `value`: its own (null: none, or the default with `withDefault`). */
function QuotaCell({
  label,
  value,
  effective,
  used,
  path,
  withDefault,
}: {
  label: string;
  value: number | null;
  effective?: number | null;
  used: number;
  path: string;
  withDefault?: boolean;
}) {
  const qc = useQueryClient();
  const toast = useToast();
  const [editing, setEditing] = useState(false);
  const [v, setV] = useState("");
  const shown = withDefault ? (effective ?? null) : value;
  const set = async (bytes: number | null) => {
    try {
      await api.put(path, { bytes });
      toast.ok("Saved");
      setEditing(false);
      qc.invalidateQueries({ queryKey: ["admin-storage"] });
    } catch (err) {
      toast.error(err);
    }
  };
  if (editing) {
    return (
      <form
        className="row"
        style={{ gap: 4, justifyContent: "flex-end" }}
        onSubmit={(e) => {
          e.preventDefault();
          set(parseGb(v) ?? 0);
        }}
      >
        <input aria-label={`${label} (GB)`} inputMode="decimal" autoFocus value={v} onChange={(e) => setV(e.target.value)} placeholder="GB" style={{ width: 70 }} />
        <button className="btn small">Save</button>
        {withDefault && (
          <button type="button" className="btn small" onClick={() => set(null)}>
            Default
          </button>
        )}
        <button type="button" className="btn small ghost" onClick={() => setEditing(false)}>
          Cancel
        </button>
      </form>
    );
  }
  const pct = shown ? Math.round((used / shown) * 100) : 0;
  return (
    <button
      className="btn small ghost"
      title={withDefault && value === null ? "The instance's default" : undefined}
      aria-label={`Edit ${label}`}
      onClick={() => {
        setV(value ? String(+(value / GB).toFixed(2)) : "");
        setEditing(true);
      }}
    >
      {shown ? (
        <span className={pct >= 100 ? "error-text" : pct >= 80 ? "warn-text" : undefined}>
          {bytes(shown)} · {pct}%{withDefault && value === null ? " (default)" : ""}
        </span>
      ) : (
        <span className="faint">{withDefault && value === 0 ? "none" : "—"}</span>
      )}
    </button>
  );
}
