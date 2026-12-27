import { useEffect, useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import i18next, { type TFunction } from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, useMutation, useQuery, useQueryClient } from "../api/query";
import { AlertTriangle, ArrowUpCircle, CheckCircle2, RefreshCw, ShieldAlert, Trash2, XCircle } from "lucide-react";
import { api, qs, type S } from "../api/client";
import { ago, inLocale, moment, size } from "../words";
import { Card, checked, ErrorBox, Field, FilterTabs, Q, SearchField, Stat, useDebounced, Empty, useListed } from "../components/ui";
import { ColumnChart, QueueTimes } from "../components/charts";
import { DecideCard, type DecideRow } from "../components/decide";
import { useConfirm } from "../shell/dialog";
import { Fact } from "./InstanceCard";
import { RowActions, Select } from "../components/controls";
import { Ticked } from "../components/labels";
import { VisibilityBadge } from "../components/visibility";
import { EmptyRow } from "../components/settings";
import { useAct, useToast } from "../shell/toast";
import { useSession } from "../session";
import { SaveRow, useSaved } from "../components/settings";

// Admin > Overview, Storage, Jobs and Health: read-only views.

/** A number with its thousands apart, in the language chosen. */
const figure = (n: number) => n.toLocaleString(i18next.language);

/** A day (`YYYY-MM-DD`) on the chart's axis: "Nov 24". */
const axisDay = (d: string) => inLocale(new Date(`${d}T00:00:00`), { month: "short", day: "numeric" });

/** The command that restores a backup. */
const RESTORE = "forgust restore --input <dir>"; // not words: a command

/** Where an administrator acts on a health check that is not ok. */
const HEALTH_LINK: Record<string, { to: string; page: "runners" | "jobs" | "storage" }> = {
  Runners: { to: "/admin/runners", page: "runners" },
  "Background jobs": { to: "/admin/jobs", page: "jobs" },
  "Blob store": { to: "/admin/storage", page: "storage" },
};

/**
 * The overview's emphasized card: what needs an administrator now (health checks
 * that warn or fail, a newer release). None when everything is fine.
 */
function NeedsAdmin({ checks, update }: { checks: S["HealthCheck"][]; update?: S["UpdateStatus"] }) {
  const { t } = useTranslation(["admin", "nav"]);
  const rows: DecideRow[] = checks
    .filter((c) => c.status !== "ok")
    .map((c) => {
      const link = HEALTH_LINK[c.name];
      return {
        key: c.name,
        tone: c.status === "warn" ? "warn" : "bad",
        text: (
          <>
            <strong>{c.name}</strong> · <Ticked text={c.detail} />
          </>
        ),
        aside: link && <Link to={link.to}>{t(`nav:admin.${link.page}`)}</Link>,
      };
    });
  if (update?.available) {
    rows.unshift({
      key: "update",
      tone: "warn",
      icon: <ArrowUpCircle size={16} className="check-icon warn" aria-hidden />,
      text: (
        <Trans t={t} i18nKey="overview.is_out" values={{ latest: update.available, current: update.current }} components={{ strong: <strong /> }} />
      ),
      aside: update.url && (
        <a href={update.url} target="_blank" rel="noreferrer">
          {t("overview.release_notes")}
        </a>
      ),
    });
  }
  if (rows.length === 0) return null;
  const failing = rows.some((r) => r.tone === "bad");
  return (
    <DecideCard
      label={t("overview.needs_admin")}
      late={failing}
      eyebrow={
        <>
          <ShieldAlert size={14} aria-hidden /> {t("overview.needs_admin")}
        </>
      }
      title={t("overview.need_you", { count: rows.length })}
      sub={failing ? t("overview.failing") : t("overview.from_checks")}
      actions={
        <Link className="btn run" to="/admin/health">
          {t("overview.open_health")}
        </Link>
      }
      rows={rows}
    />
  );
}


export function AdminOverview() {
  const { t } = useTranslation("admin");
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
    const timer = window.setTimeout(() => setWaitedOut(true), 1500);
    return () => window.clearTimeout(timer);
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
              <Card title={t("overview.ci")}>
                <div className="stack">
                  <div className="stat-grid">
                    <Stat label={t("words.jobs")} value={ci.jobs_last_30_days} hint={t("overview.last_30_days")} />
                    <Stat label={t("overview.waiting")} value={ci.jobs_queued} hint={t("overview.running_now", { n: ci.jobs_running })} />
                    <Stat label={t("overview.runners_online")} value={`${ci.runners_online} / ${ci.runners}`} hint={t("overview.paused", { n: ci.runners_paused })} to="/admin/runners" />
                  </div>
                  <PipelinesChart days={ci.pipelines_per_day} />
                  {ci.queue_by_tags.length > 0 && (
                    <div>
                      <h3 className="small">{t("overview.waiting_by_tags")}</h3>
                      <QueueTimes label={t("overview.waiting_by_tags")} rows={ci.queue_by_tags} />
                    </div>
                  )}
                  {ci.busiest_projects.length > 0 && (
                    <div>
                      <h3 className="small">{t("overview.busiest")}</h3>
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

              <aside className="repo-about" aria-label={t("overview.this_instance")}>
                <section className="side-card">
                  <h2>{t("overview.instance")}</h2>
                  <dl className="side-facts">
                    {/* everyone counted, the blocked too: the line under it says how many of them */}
                    <Fact
                      label={t("words.users")}
                      value={c.users_active + c.users_blocked}
                      hint={[t("overview.blocked", { count: c.users_blocked }), t("overview.admins", { count: c.users_admins }), c.users_unconfirmed > 0 && t("overview.unconfirmed", { count: c.users_unconfirmed })].filter(Boolean).join(" · ")}
                      to="/admin/users"
                    />
                    <Fact label={t("words.bots")} value={c.bots} hint={t("overview.bots_hint")} />
                    <Fact label={t("words.groups")} value={c.groups} />
                    <Fact label={t("words.projects")} value={c.projects} to="/admin/projects" />
                    <Fact label={t("overview.open_mrs")} value={c.merge_requests_open} hint={t("overview.merged", { count: c.merge_requests_merged })} />
                    <Fact label={t("overview.open_issues")} value={c.issues_open} hint={t("overview.closed", { count: c.issues_closed })} />
                    <Fact
                      label={t("overview.updates")}
                      value={t("words.projects_count", { count: o.renovate_projects })}
                      hint={t("overview.updates_runs", { count: o.renovate_runs })}
                      to="/admin/dependency-updates"
                    />
                  </dl>
                </section>
                <section className="side-card">
                  <h2>{t("overview.server")}</h2>
                  <dl className="side-facts">
                    <Fact label={t("words.version")} value={<span className="mono">{o.version}</span>} />
                    <Fact label={t("words.blob_store")} value={<span className="mono">{o.blob_backend}</span>} to="/admin/storage" />
                    <Fact label={t("overview.cached")} value={o.cache_entries} />
                    <Fact label={t("overview.git_processes")} value={o.git_processes} />
                  </dl>
                  <p className="side-fact-hint" style={{ marginTop: 10 }}>
                    <Trans t={t} i18nKey="overview.more_in" components={{ metrics: <a href="/metrics" />, health: <Link to="/admin/health" /> }} />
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
  const { t } = useTranslation("admin");
  const total = days.reduce((n, d) => n + d.success + d.failed + d.other, 0);
  return (
    <ColumnChart
      title={t("overview.per_day")}
      sub={t("overview.in_30_days", { n: total })}
      stacked
      series={[
        { label: t("overview.passed"), tone: "ok" },
        { label: t("words.failed"), tone: "danger" },
        { label: t("overview.other"), tone: "neutral" },
      ]}
      points={days.map((d) => ({ label: axisDay(d.day), values: [d.success, d.failed, d.other] }))}
    />
  );
}

/** What is kept (`storage.kinds`, but the uploads), and where: on the server's disk, in the blob store, or in the database. */
const KINDS: { key: keyof S["StorageKinds"]; store?: "disk" | "blobs" }[] = [
  { key: "repositories", store: "disk" },
  { key: "lfs", store: "blobs" },
  { key: "artifacts", store: "blobs" },
  { key: "ci_caches", store: "blobs" },
  { key: "job_logs_archived", store: "blobs" },
  { key: "job_logs_live" },
  { key: "registry", store: "blobs" },
  { key: "packages", store: "blobs" },
  { key: "uploads", store: "blobs" },
];

export function AdminStorage() {
  const { t } = useTranslation("admin");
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
            <Stat label={t("words.total")} value={size(s.total)} />
            {KINDS.map((k) => (
              <Stat key={k.key} label={k.key === "uploads" ? t("words.uploads") : t(`storage.kinds.${k.key}`)} value={size(s.kinds[k.key])} hint={k.store === "disk" ? t("storage.on_disk") : k.store === "blobs" ? (s.blob_backend === "s3" ? t("storage.in_s3") : t("storage.in_blobs")) : undefined} />
            ))}
            {s.code_index && (
              <Stat
                label={t("storage.code_index")}
                value={size(s.code_index.bytes)}
                hint={[t("storage.on_disk"), t("storage.index_files", { count: s.code_index.files }), t("storage.index_projects", { done: s.code_index.projects, total: s.code_index.projects_total })].join(" · ")}
              />
            )}
          </div>
          <Card
            title={t("storage.contents")}
            actions={
              <button className="btn small" disabled={!!scanning || scan.isPending} onClick={() => scan.mutate()}>
                <RefreshCw size={13} /> {scanning ? t("storage.scanning") : s.scan ? t("storage.scan_again") : t("storage.scan")}
              </button>
            }
          >
            <ErrorBox error={scan.error} />
            {!s.scan ? (
              <p className="small muted" style={{ margin: 0 }}>
                {t("storage.scan_hint")}
              </p>
            ) : (
              <div className="stack">
                <p className="small muted" style={{ margin: 0 }}>
                  {scanning ? t("storage.started", { when: ago(s.scan.started_at) }) : t(s.scan.complete ? "storage.scanned" : "storage.scanned_partly", { when: ago(s.scan.finished_at!) })}
                  {s.scan.error && <span className="error-text"> {s.scan.error}</span>}
                </p>
                {s.scan.prefixes.length > 0 && (
                  <table className="table small phone-rows">
                    <thead>
                      <tr>
                        <th>{t("storage.prefix")}</th>
                        <th className="num">{t("words.objects")}</th>
                        <th className="num">{t("words.size")}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {s.scan.prefixes.map((p) => (
                        <tr key={p.prefix}>
                          <td className="mono">{p.prefix || t("storage.root")}/</td>
                          <td className="num" data-label={t("words.objects")}>
                            {figure(p.objects)}
                          </td>
                          <td className="num" data-label={t("words.size")}>
                            {size(p.bytes)}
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

          <Card title={t("storage.largest_projects")}>
            <div className="table-scroll">
            <table className="table small phone-rows">
              <thead>
                <tr>
                  <th>{t("words.project")}</th>
                  <th className="num">{t("words.repository")}</th>
                  <th className="num">{t("storage.lfs")}</th>
                  {/* what the tiles above call CI artifacts, CI caches and archived job logs, together */}
                  <th className="num" title={t("storage.ci_files_hint")}>
                    {t("storage.ci_files")}
                  </th>
                  <th className="num">{t("words.registry")}</th>
                  <th className="num">{t("storage.kinds.packages")}</th>
                  <th className="num">{t("words.uploads")}</th>
                  <th className="num">{t("words.total")}</th>
                  <th className="num">{t("words.quota")}</th>
                </tr>
              </thead>
              <tbody>
                {s.projects.map((p) => (
                  <tr key={p.project_id}>
                    <td>
                      <Link to={`/${p.full_path}/-/settings`}>{p.full_path}</Link>
                    </td>
                    <td className="num" data-label={t("words.repository")}>
                      {size(p.repository)}
                    </td>
                    <td className="num" data-label={t("storage.lfs")}>
                      {size(p.lfs)}
                    </td>
                    <td className="num" data-label={t("storage.ci_files")}>
                      {size(p.artifacts)}
                    </td>
                    <td className="num" data-label={t("words.registry")}>
                      {size(p.registry)}
                    </td>
                    <td className="num" data-label={t("storage.kinds.packages")}>
                      {size(p.packages)}
                    </td>
                    <td className="num" data-label={t("words.uploads")}>
                      {size(p.uploads)}
                    </td>
                    <td className="num strong" data-label={t("words.total")}>
                      {size(p.total)}
                    </td>
                    <td className="num" data-label={t("words.quota")}>
                      <QuotaCell name={p.full_path} value={p.quota ?? null} used={p.total} path={`/admin/projects/${p.project_id}/quota`} />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            </div>
          </Card>

          <Card title={t("storage.quotas")}>
            <DefaultQuota value={s.default_quota ?? null} />
          </Card>

          <Card title={t("storage.largest_groups")}>
            <table className="table small phone-rows">
              <thead>
                <tr>
                  <th>{t("words.namespace")}</th>
                  <th className="num">{t("words.projects")}</th>
                  <th className="num">{t("words.total")}</th>
                  <th className="num">{t("words.quota")}</th>
                </tr>
              </thead>
              <tbody>
                {s.namespaces.map((n) => (
                  <tr key={n.namespace_id}>
                    <td>
                      <Link to={`/${n.full_path}`}>{n.full_path}</Link> <span className="faint">{n.kind === "group" ? t("storage.is_group") : t("storage.is_user")}</span>
                    </td>
                    <td className="num" data-label={t("words.projects")}>
                      {n.projects}
                    </td>
                    <td className="num strong" data-label={t("words.total")}>
                      {size(n.total)}
                    </td>
                    <td className="num" data-label={t("words.quota")}>
                      <QuotaCell
                        name={n.full_path}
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

/** A cron line of the server's own schedule, in words; as it is written when it is none of these. */
function howOften(t: TFunction<"admin">, cron: string) {
  const [minute, hour, ...days] = cron.split(" ");
  const every = (f: string) => Number(/^\*\/(\d+)$/.exec(f)?.[1]) || null;
  if (days.every((d) => d === "*")) {
    if (hour === "*" && minute === "*") return t("jobs.every_minutes", { count: 1 });
    if (hour === "*" && every(minute)) return t("jobs.every_minutes", { count: every(minute)! });
    if (/^\d+$/.test(minute) && hour === "*") return t("jobs.every_hours", { count: 1 });
    if (/^\d+$/.test(minute) && every(hour)) return t("jobs.every_hours", { count: every(hour)! });
  }
  return cron;
}

export function AdminJobs() {
  const { t } = useTranslation("admin");
  const qc = useQueryClient();
  const confirm = useConfirm();
  const q = useQuery({ queryKey: ["admin-jobs"], queryFn: () => api.get<S["JobsOverview"]>("/admin/jobs"), refetchInterval: 10_000 });
  const tasks = useQuery({ queryKey: ["admin-tasks"], queryFn: () => api.get<S["Runnable"][]>("/admin/tasks"), refetchInterval: 60_000 });
  const run = useAct(() => qc.invalidateQueries({ queryKey: ["admin-jobs"] }), { always: true });
  // one at a time: a second click would find nothing left to act on
  const [busy, setBusy] = useState(false);
  const act = async (...what: Parameters<typeof run>) => {
    setBusy(true);
    await run(...what);
    setBusy(false);
  };
  // on a whole group, as it is now: it may have grown, or gone, since the page read it
  const onGroup = (g: S["FailedGroup"], what: "retry" | "drop") => {
    let count = 0;
    return act(
      async () => (count = (await api.post<S["FailedGroupDone"]>(`/admin/jobs/failed/${what}`, { task: g.task, key: g.key })).count),
      () => (count === 0 ? t("jobs.gone") : t(what === "retry" ? "jobs.retried" : "jobs.dropped", { count, task: g.task })),
    );
  };
  return (
    <Q q={q}>
      {(j) => {
        /* a row per task and error, in words: hundreds failed the same way are one row, retried or dropped together */
        const failed = (
          <Card key="failed" title={t("jobs.failed")}>
            {j.failed_groups.length === 0 ? (
              <p className="small muted" style={{ margin: 0 }}>
                {t("jobs.none_failed")}
              </p>
            ) : (
              <div className="list">
                {j.failed_groups.map((g) => {
                  const one = g.count === 1;
                  return (
                    <div className="item small wrap failed-group" key={`${g.task} ${g.key}`}>
                      <XCircle size={14} className="ic-danger" />
                      <div className="grow">
                        <div>
                          <code>{g.task}</code> {t("jobs.times", { count: g.count, says: g.says || t("jobs.no_error") })}
                        </div>
                        {g.error && g.error !== g.says && (
                          <div className="faint mono ellipsis" title={g.error}>
                            {g.error}
                          </div>
                        )}
                        <div className="faint" title={moment(g.last_at)}>
                          {one ? ago(g.last_at) : t("jobs.since", { since: ago(g.since), last: ago(g.last_at) })}
                        </div>
                      </div>
                      <div className="row failed-actions" style={{ gap: 6 }}>
                        <button className="btn small" disabled={busy} aria-busy={busy} onClick={() => onGroup(g, "retry")}>
                          {one ? t("jobs.retry") : t("jobs.retry_all")}
                        </button>
                        <button
                          className="btn small danger"
                          disabled={busy}
                          onClick={async () => {
                            const ok = await confirm({
                              title: t("jobs.drop_title", { count: g.count, task: g.task }),
                              body: t("jobs.drop_body", { count: g.count }),
                              action: one ? t("jobs.drop_job") : t("jobs.drop_all"),
                              danger: true,
                            });
                            if (ok) await onGroup(g, "drop");
                          }}
                        >
                          {one ? t("jobs.drop") : t("jobs.drop_all")}
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </Card>
        );
        const broken = j.failed_groups.length > 0;
        return (
          <div className="stack" style={{ gap: 20 }}>
            {/* what failed comes first; when nothing did, it says so last */}
            {broken && failed}
            <Card title={t("jobs.by_task")}>
              {j.queues.length === 0 ? (
                <p className="small muted" style={{ margin: 0 }}>
                  {t("jobs.nothing")}
                </p>
              ) : (
                <table className="table small phone-rows">
                  <thead>
                    <tr>
                      <th>{t("jobs.task")}</th>
                      <th className="num">{t("jobs.queued")}</th>
                      <th className="num">{t("words.running")}</th>
                      <th className="num">{t("jobs.retrying")}</th>
                      <th className="num">{t("words.failed")}</th>
                      <th className="num">{t("jobs.oldest")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {j.queues.map((x) => (
                      <tr key={x.task}>
                        <td className="mono">{x.task}</td>
                        <td className="num" data-label={t("jobs.queued")}>
                          {figure(x.queued)}
                        </td>
                        <td className="num" data-label={t("words.running")}>
                          {figure(x.running)}
                        </td>
                        <td className="num" data-label={t("jobs.retrying")}>
                          {figure(x.retrying)}
                        </td>
                        <td className={`num ${x.failed ? "error-text strong" : ""}`} data-label={t("words.failed")}>
                          {figure(x.failed)}
                        </td>
                        <td className="num nowrap" data-label={t("jobs.oldest")} title={x.waiting_since ? moment(x.waiting_since) : undefined}>
                          {x.waiting_since ? ago(x.waiting_since) : "–"}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </Card>
            <Card title={t("jobs.tasks")}>
              <Q q={tasks}>
                {(list) => (
                  <div className="list">
                    {list.map((x) => (
                      <div className="item small wrap" key={x.task}>
                        <div className="grow" style={{ minWidth: 0 }}>
                          <code>{x.task}</code>
                          {/* one the catalogs do not know yet: the server's English */}
                          <div className="muted">{t(`jobs.about.${x.task as "cleanup"}`, { defaultValue: x.description })}</div>
                          <div className="faint" title={x.last_scheduled_at ? moment(x.last_scheduled_at) : undefined}>
                            {!x.schedule
                              ? t("jobs.on_demand")
                              : x.last_scheduled_at
                                ? t("jobs.often_last", { often: howOften(t, x.schedule), last: ago(x.last_scheduled_at) })
                                : howOften(t, x.schedule)}
                          </div>
                        </div>
                        <button
                          className="btn small"
                          disabled={busy}
                          aria-label={t("jobs.run_task", { task: x.task })}
                          onClick={() => act(() => api.post(`/admin/tasks/${x.task}`), t("jobs.task_queued", { task: x.task }))}
                        >
                          {t("jobs.run_now")}
                        </button>
                      </div>
                    ))}
                  </div>
                )}
              </Q>
            </Card>
            {!broken && failed}
          </div>
        );
      }}
    </Q>
  );
}

export function AdminHealth() {
  const { t } = useTranslation("admin");
  const q = useQuery({ queryKey: ["admin-health"], queryFn: () => api.get<S["Health"]>("/admin/health") });
  return (
    <Q q={checked(q)}>
      {(h) => (
        <div className="stack">
          <div className="list">
            {h.checks.map((c) => (
              <div className="item health-row" key={c.name}>
                {c.status === "ok" ? <CheckCircle2 size={16} className="ic-ok" aria-label={t("health.ok")} /> : c.status === "warn" ? <AlertTriangle size={16} className="ic-warn" aria-label={t("words.warning")} /> : <XCircle size={16} className="ic-danger" aria-label={t("words.failing")} />}
                <strong className="health-name">{c.name}</strong>
                <span className="grow small health-detail">
                  <Ticked text={c.detail} />
                </span>
                {/* how long it took to answer, said so */}
                {c.millis != null && <span className="small faint nowrap">{t("health.answered_in", { n: c.millis })}</span>}
              </div>
            ))}
          </div>
          <div>
            <button className="btn small" onClick={() => q.refetch()} disabled={q.isFetching}>
              <RefreshCw size={13} /> {t("words.check_again")}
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
  const { t } = useTranslation("admin");
  const toast = useToast();
  const { emailEnabled } = useSession();
  const [to, setTo] = useState("");
  const send = useMutation({
    mutationFn: () => api.post<{ sent: string }>("/admin/health/email", { to: to || null }),
    onSuccess: (r) => toast.ok(t("health.sent", { to: r.sent })),
  });
  return (
    <Card title={t("health.test")}>
      {!emailEnabled && (
        <p className="small muted" style={{ marginTop: 0 }}>
          <Trans t={t} i18nKey="health.no_email" components={{ code: <code /> }} />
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
        <input type="email" placeholder={t("health.to_placeholder")} value={to} onChange={(e) => setTo(e.target.value)} aria-label={t("health.to")} style={{ maxWidth: 320 }} disabled={!emailEnabled} />
        <button className="btn" disabled={send.isPending || !emailEnabled}>
          {t("health.send")}
        </button>
      </form>
      <ErrorBox error={send.error} />
    </Card>
  );
}

/** Every project or group: what they keep, how busy they are; links to act on them. */
export function AdminProjects() {
  const { t } = useTranslation(["admin", "common", "nav"]);
  const toast = useToast();
  const [kind, setKind] = useState<"projects" | "groups">("projects");
  const [sort, setSort] = useState<"activity" | "size" | "name">("activity");
  const [search, setSearch] = useState("");
  const term = useDebounced(search, 250);
  const projects = useQuery({
    queryKey: ["admin-projects", term, sort],
    queryFn: () => api.get<S["AdminProject"][]>(`/admin/projects${qs({ search: term, sort, per_page: 100 })}`),
    enabled: kind === "projects",
    placeholderData: keepPreviousData,
  });
  const groups = useQuery({
    queryKey: ["admin-groups", term],
    queryFn: () => api.get<S["AdminGroup"][]>(`/admin/groups${qs({ search: term, per_page: 100 })}`),
    enabled: kind === "groups",
    placeholderData: keepPreviousData,
  });
  const found = { projects: useListed(projects, term), groups: useListed(groups, term) };
  const repack = async (p: S["AdminProject"]) => {
    try {
      await api.post(`/admin/projects/${p.id}/maintenance`);
      toast.ok(t("projects.repack_queued", { path: p.full_path }));
    } catch (e) {
      toast.error(e);
    }
  };
  return (
    <div className="stack">
      <div className="list-toolbar">
        <FilterTabs
          label={t("common:activity.show")}
          value={kind}
          onChange={setKind}
          options={[
            { value: "projects", label: t("words.projects") },
            { value: "groups", label: t("words.groups") },
          ]}
        />
        {/* an order, not a view: a menu beside the search, as the dashboard's, not more tabs beside Projects | Groups */}
        <div className="dash-controls">
          {kind === "projects" && (
            <Select
              label={t("projects.sort")}
              value={sort}
              onChange={(v) => setSort(v as typeof sort)}
              options={[
                { value: "activity", label: t("projects.by_activity") },
                { value: "size", label: t("projects.by_size") },
                { value: "name", label: t("projects.by_name") },
              ]}
            />
          )}
          <SearchField value={search} onChange={setSearch} placeholder={t("projects.search")} />
        </div>
      </div>
      {kind === "projects" ? (
        <Q q={projects}>
          {(list) =>
            list.length === 0 ? (
              <Empty>{found.projects ? t("projects.no_project", { term: found.projects }) : t("projects.none_projects")}</Empty>
            ) : (
              <table className="table small phone-rows">
                <thead>
                  <tr>
                    <th>{t("words.project")}</th>
                    <th>{t("common:create.visibility")}</th>
                    <th className="num">{t("words.size")}</th>
                    <th className="num hide-narrow">{t("projects.open_mrs")}</th>
                    <th className="num hide-narrow">{t("projects.pipelines")}</th>
                    <th className="hide-narrow">{t("projects.last_activity")}</th>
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
                      <td className="num" data-label={t("words.size")} title={t("projects.repository_size", { size: size(p.repository) })}>
                        {size(p.total)}
                      </td>
                      <td className="num hide-narrow">{p.open_merge_requests}</td>
                      <td className="num hide-narrow">{p.pipelines_30_days}</td>
                      <td className="muted nowrap hide-narrow" title={moment(p.last_activity_at)}>
                        {ago(p.last_activity_at)}
                      </td>
                      <td className="actions" style={{ textAlign: "right" }}>
                        <RowActions
                          name={p.full_path}
                          items={[
                            { label: t("projects.repack"), onSelect: () => void repack(p) },
                            { label: t("nav:menu.settings"), to: `/${p.full_path}/-/settings` },
                          ]}
                        />
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )
          }
        </Q>
      ) : (
        <Q q={groups}>
          {(list) =>
            list.length === 0 ? (
              <Empty>{found.groups ? t("projects.no_group", { term: found.groups }) : t("projects.none_groups")}</Empty>
            ) : (
              <table className="table small phone-rows">
                <thead>
                  <tr>
                    <th>{t("words.group")}</th>
                    <th>{t("common:create.visibility")}</th>
                    <th className="num">{t("words.projects")}</th>
                    <th className="num">{t("words.subgroups")}</th>
                    <th className="num">{t("words.members")}</th>
                    <th className="hide-narrow">{t("projects.created")}</th>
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
                      <td className="num" data-label={t("words.projects")}>
                        {g.projects}
                      </td>
                      <td className="num" data-label={t("words.subgroups")}>
                        {g.subgroups}
                      </td>
                      <td className="num" data-label={t("words.members")}>
                        {g.members}
                      </td>
                      <td className="muted nowrap hide-narrow">{ago(g.created_at)}</td>
                      <td className="actions" style={{ textAlign: "right" }}>
                        <RowActions name={g.full_path} items={[{ label: t("nav:menu.settings"), to: `/${g.full_path}/-/settings` }]} />
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )
          }
        </Q>
      )}
    </div>
  );
}

/** Backups of the database and the repositories, made in the background. */
export function AdminBackups() {
  const { t } = useTranslation(["admin", "common"]);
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
            <span className="grow">
              <Trans t={t} i18nKey="backups.about" components={{ strong: <strong />, restore: <code>{RESTORE}</code> }} />
            </span>
          </div>
          <div className="row wrap" style={{ gap: 8 }}>
            <button className="btn primary" aria-busy={b.running} disabled={b.running} onClick={() => act(() => api.post("/admin/backups"), t("backups.started"))}>
              {b.running ? t("backups.running") : t("backups.start")}
            </button>
            <span className="small muted" style={{ minWidth: 0, overflowWrap: "anywhere" }}>
              <Trans t={t} i18nKey="backups.into" values={{ path: b.location }} components={{ code: <code /> }} />
            </span>
          </div>
          {b.backups.length === 0 ? (
            <EmptyRow>{t("backups.none")}</EmptyRow>
          ) : (
            <div className="list">
              {b.backups.map((x) => (
                <div className="item small" key={x.name}>
                  {x.complete ? <CheckCircle2 size={14} className="ic-ok" aria-label={t("backups.complete")} /> : <AlertTriangle size={14} className="ic-warn" aria-label={t("backups.incomplete")} />}
                  <code className="grow">{x.name}</code>
                  <span className="muted">{x.complete ? t("backups.repositories", { count: x.repositories }) : b.running ? t("backups.in_progress") : t("backups.maybe_failed")}</span>
                  <span className="mono">{size(x.bytes)}</span>
                  {x.created_at && <span className="faint nowrap">{ago(x.created_at)}</span>}
                  <button
                    className="icon-btn"
                    title={t("common:actions.delete")}
                    aria-label={t("backups.delete", { name: x.name })}
                    onClick={async () => {
                      const ok = await confirm({ title: t("backups.delete_title", { name: x.name }), body: t("backups.delete_body"), action: t("backups.delete_action"), danger: true });
                      if (ok) act(() => api.del(`/admin/backups/${x.name}`), t("backups.deleted"));
                    }}
                  >
                    <Trash2 size={15} />
                  </button>
                </div>
              ))}
            </div>
          )}
          <p className="small muted" style={{ margin: 0 }}>
            <Trans t={t} i18nKey="backups.errors_in" components={{ a: <Link to="/admin/jobs" /> }} />
          </p>
        </div>
      )}
    </Q>
  );
}

/** The scan's dry run: objects nothing references, by family (`storage.orphans`, from `blob_scan.rs`). */
function Orphans({ scan }: { scan: S["BlobScan"] }) {
  const { t } = useTranslation("admin");
  const counted = scan.orphans.filter((o) => o.family !== "unrecognized");
  const total = counted.reduce((n, o) => n + o.bytes, 0);
  return (
    <div className="stack" style={{ gap: 8 }}>
      <h4 style={{ margin: 0 }}>{t("storage.not_referenced")}</h4>
      <p className="small muted" style={{ margin: 0 }}>
        {counted.length === 0
          ? t(scan.complete ? "storage.all_referenced" : "storage.all_referenced_partly")
          : t(scan.complete ? "storage.unreferenced" : "storage.unreferenced_partly", { size: size(total) })}
      </p>
      {scan.orphans.length > 0 && (
        <table className="table small">
          <thead>
            <tr>
              <th>{t("storage.what")}</th>
              <th>{t("storage.example")}</th>
              <th className="num">{t("words.objects")}</th>
              <th className="num">{t("words.size")}</th>
            </tr>
          </thead>
          <tbody>
            {scan.orphans.map((o) => (
              <tr key={o.family} className={o.family === "unrecognized" ? "muted" : undefined}>
                <td>{t(`storage.orphans.${o.family as "lfs"}`, { defaultValue: o.family })}</td>
                <td className="mono small" style={{ wordBreak: "break-all" }}>
                  {o.sample[0]}
                  {o.objects > 1 && <span className="muted"> …</span>}
                </td>
                <td className="num">{figure(o.objects)}</td>
                <td className="num">{size(o.bytes)}</td>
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
  const { t } = useTranslation("admin");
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
        {t("quota.about")}
      </p>
      <ErrorBox error={error} />
      <Field label={t("quota.default")}>
        <input inputMode="decimal" value={form.value} onChange={(e) => form.set(e.target.value)} placeholder={t("quota.no_quota")} style={{ maxWidth: 160 }} />
      </Field>
      <SaveRow dirty={form.dirty} busy={saving} saved={form.saved} />
    </form>
  );
}

/** A quota in a table, edited in place. `name`: whose; `value`: its own (null: none, or the default with `withDefault`). */
function QuotaCell({
  name,
  value,
  effective,
  used,
  path,
  withDefault,
}: {
  name: string;
  value: number | null;
  effective?: number | null;
  used: number;
  path: string;
  withDefault?: boolean;
}) {
  const { t } = useTranslation(["admin", "common"]);
  const qc = useQueryClient();
  const toast = useToast();
  const [editing, setEditing] = useState(false);
  const [v, setV] = useState("");
  const shown = withDefault ? (effective ?? null) : value;
  const set = async (bytes: number | null) => {
    try {
      await api.put(path, { bytes });
      toast.ok(t("words.saved"));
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
        <input aria-label={t("quota.field", { name })} inputMode="decimal" autoFocus value={v} onChange={(e) => setV(e.target.value)} placeholder={t("quota.unit")} style={{ width: 70 }} />
        <button className="btn small">{t("common:actions.save")}</button>
        {withDefault && (
          <button type="button" className="btn small" onClick={() => set(null)}>
            {t("quota.use_default")}
          </button>
        )}
        <button type="button" className="btn small ghost" onClick={() => setEditing(false)}>
          {t("common:actions.cancel")}
        </button>
      </form>
    );
  }
  const pct = shown ? Math.round((used / shown) * 100) : 0;
  return (
    <button
      className="btn small ghost"
      title={withDefault && value === null ? t("quota.is_default") : undefined}
      aria-label={t("quota.edit", { name })}
      onClick={() => {
        setV(value ? String(+(value / GB).toFixed(2)) : "");
        setEditing(true);
      }}
    >
      {shown ? (
        <span className={pct >= 100 ? "error-text" : pct >= 80 ? "warn-text" : undefined}>
          {t(withDefault && value === null ? "quota.used_default" : "quota.used", { size: size(shown), percent: pct })}
        </span>
      ) : (
        <span className="faint">{withDefault && value === 0 ? t("quota.none") : "—"}</span>
      )}
    </button>
  );
}
