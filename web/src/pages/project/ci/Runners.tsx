import { useState, type FormEvent, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Lock, Pencil, Plus, Server, Trash2 } from "lucide-react";
import { api, timeAgo, type S } from "../../../api/client";
import { AS_TYPED, Section, ErrorBox, Field, FilterTabs, NewSecret, Q, StateBadge, levelName } from "../../../components/ui";
import { EmptyRow } from "../../../components/settings";
import { FormActions, FormDialog, useJustAdded } from "../../../components/FormDialog";
import { useToast } from "../../../shell/toast";
import { useConfirm } from "../../../shell/dialog";

// Runners: a project's, a group's, the instance's (also loaded by Admin and groups).

/** How often a list or page of runners asks again, to follow their state. */
export const RUNNER_REFRESH = 10_000;

export function RunnerStatus({ r }: { r: S["RunnerDto"] }) {
  return (
    <StateBadge tone={r.status === "online" ? "ok" : r.status === "paused" ? "warn" : "neutral"}>
      {levelName(r.status)}
    </StateBadge>
  );
}

/** Forgust runner or GitLab Runner; a runner never used yet can become either. */
export function RunnerType({ r }: { r: S["RunnerDto"] }) {
  if (r.runner_type === "forgust") return <span className="badge">Forgust runner</span>;
  if (!r.contacted_at) return null;
  return <span className="badge">GitLab Runner</span>;
}

export function runnerIcon(r: S["RunnerDto"]) {
  return r.status === "online" ? "st-success" : r.status === "paused" ? "st-manual" : "st-skipped";
}

type Executor = { kind: string; slots_total: number; slots_free: number };
const executorsOf = (m: S["ManagerDto"]) => (m.executors ?? []) as unknown as Executor[];

/** Jobs at once it runs, used of total (a Forgust runner's machine, connected). */
export function slotsOf(m: S["ManagerDto"]) {
  const ex = executorsOf(m);
  if (!ex.length) return null;
  const total = ex.reduce((n, e) => n + e.slots_total, 0);
  const free = ex.reduce((n, e) => n + e.slots_free, 0);
  return { used: total - free, total, kinds: ex.map((e) => e.kind).join(", ") };
}

/** One machine of a runner, on a line. */
export function ManagerLine({ r, m }: { r: S["RunnerDto"]; m: S["ManagerDto"] }) {
  if (r.runner_type !== "forgust") {
    return (
      <>
        {m.system_id} · {m.version || "?"} {m.executor && `· ${m.executor}`} {m.platform && `· ${m.platform}/${m.architecture}`} · {timeAgo(m.contacted_at)}
      </>
    );
  }
  const slots = slotsOf(m);
  return (
    <>
      {m.name || m.ip_address || "machine"} · {m.version || "?"} {m.platform && `· ${m.platform}/${m.architecture}`}
      {m.connected ? (
        <>
          {" "}
          · connected{m.connected_at && ` ${timeAgo(m.connected_at)}`}
          {slots && ` · ${slots.kinds} ${slots.used}/${slots.total} slots busy`}
        </>
      ) : (
        <> · disconnected{m.disconnected_at ? ` ${timeAgo(m.disconnected_at)}` : `, seen ${timeAgo(m.contacted_at)}`}</>
      )}
    </>
  );
}

type RunnerKind = "forgust" | "gitlab";

function RegisterHelp({ token }: { token: string }) {
  const [kind, setKind] = useState<RunnerKind>("forgust");
  const url = window.location.origin;
  const image = "ghcr.io/forgust-dev/forgust-runner";
  const cmd =
    kind === "forgust"
      ? `docker run --rm -v forgust-runner:/etc/forgust-runner ${image} \\\n  register --url ${url} --token ${token}\n\ndocker run -d --name forgust-runner --restart unless-stopped --stop-timeout 3600 \\\n  -v /var/run/docker.sock:/var/run/docker.sock \\\n  -v forgust-runner:/etc/forgust-runner ${image}`
      : `gitlab-runner register --non-interactive \\\n  --url ${url} \\\n  --token ${token} \\\n  --executor docker --docker-image alpine:3.20`;
  return (
    <div className="stack" style={{ gap: 8 }}>
      <NewSecret token={token} />
      <FilterTabs<RunnerKind>
        label="Runner to register"
        value={kind}
        onChange={setKind}
        options={[
          { value: "forgust", label: "Forgust runner" },
          { value: "gitlab", label: "GitLab Runner" },
        ]}
      />
      <span className="small">
        {kind === "forgust"
          ? "Runs .forgust/workflows pipelines. On the machine that runs jobs, register it (once: the token is spent, the runner keeps a key), then start it:"
          : "Runs .gitlab-ci.yml pipelines. Register a stock GitLab Runner (17.x to 19.x) on the machine that runs jobs:"}
      </span>
      <pre className="markdown" style={{ margin: 0 }}>
        <code>{cmd}</code>
      </pre>
      {kind === "forgust" && (
        <span className="small muted">
          Mounting the Docker socket gives root on that machine: use one meant for CI, or rootless Podman. Outside a container, run <code>forgust-runner register</code> then <code>forgust-runner run</code>.
        </span>
      )}
    </div>
  );
}

type RunnerForm = { description: string; tags: string; run_untagged: boolean; protected_only: boolean; timeout: string };

function RunnerFields({ form, setForm }: { form: RunnerForm; setForm: (f: RunnerForm) => void }) {
  return (
    <>
      <Field label="Description">
        <input value={form.description} onChange={(e) => setForm({ ...form, description: e.target.value })} placeholder="e.g. docker on build-01" />
      </Field>
      <Field label="Tags" hint="Comma-separated; jobs with these tags can run here">
        <input value={form.tags} {...AS_TYPED} onChange={(e) => setForm({ ...form, tags: e.target.value })} placeholder="docker, linux" />
      </Field>
      <Field label="Maximum job timeout" hint="In minutes, at least 10; jobs that ask for longer stop then. Empty: the project's timeout">
        <input type="number" min={10} value={form.timeout} onChange={(e) => setForm({ ...form, timeout: e.target.value })} placeholder="none" style={{ maxWidth: 140 }} />
      </Field>
      <div className="row wrap" style={{ gap: 18 }}>
        <label className="check">
          <input type="checkbox" checked={form.run_untagged} onChange={(e) => setForm({ ...form, run_untagged: e.target.checked })} /> Run untagged jobs
        </label>
        <label className="check">
          <input type="checkbox" checked={form.protected_only} onChange={(e) => setForm({ ...form, protected_only: e.target.checked })} /> Protected branches only
        </label>
      </div>
    </>
  );
}

const tagsOf = (f: RunnerForm) => f.tags.split(",").map((t) => t.trim()).filter(Boolean);
const timeoutOf = (f: RunnerForm) => (f.timeout.trim() ? Math.round(Number(f.timeout) * 60) : null);

/** A form's settings as the API takes them: a runner without tags runs untagged jobs. */
function formBody(f: RunnerForm) {
  const tags = tagsOf(f);
  return { description: f.description, tags, run_untagged: f.run_untagged || tags.length === 0, protected_only: f.protected_only, maximum_timeout_secs: timeoutOf(f) };
}

type RunnerBody = Pick<S["RunnerDto"], "description" | "tags" | "run_untagged" | "protected_only" | "maximum_timeout_secs"> & { paused?: boolean };

/** The body of `PUT /runners/{id}`: the runner's settings, some changed. Without
 * `paused` unless changed: the server keeps it (a stale page doesn't undo a pause). */
function runnerBody(r: S["RunnerDto"], overrides: Partial<RunnerBody>): RunnerBody {
  return {
    description: r.description,
    tags: r.tags,
    run_untagged: r.run_untagged,
    protected_only: r.protected_only,
    maximum_timeout_secs: r.maximum_timeout_secs,
    ...overrides,
  };
}

/** The timeout field's text for `secs`, in whole minutes. */
const timeoutText = (secs: number | null | undefined) => (secs == null ? "" : String(Math.round(secs / 60)));

/** Change a runner's settings (who may manage it). */
export function EditRunnerDialog({ r, onClose, onSaved }: { r: S["RunnerDto"] | null; onClose: () => void; onSaved: () => void }) {
  const [form, setForm] = useState<RunnerForm | null>(null);
  const [error, setError] = useState<unknown>(null);
  const toast = useToast();
  const [shown, setShown] = useState<number | null>(null);
  // a new runner to edit: its values
  if (r && shown !== r.id) {
    setShown(r.id);
    setError(null);
    setForm({
      description: r.description,
      tags: r.tags.join(", "),
      run_untagged: r.run_untagged,
      protected_only: r.protected_only,
      timeout: timeoutText(r.maximum_timeout_secs),
    });
  }
  const close = () => {
    setShown(null);
    onClose();
  };
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!r || !form) return;
    setError(null);
    try {
      const body = formBody(form);
      // untouched, the timeout keeps its seconds (the field shows whole minutes)
      if (form.timeout === timeoutText(r.maximum_timeout_secs)) body.maximum_timeout_secs = r.maximum_timeout_secs ?? null;
      await api.put(`/runners/${r.id}`, runnerBody(r, body));
      toast.ok("Runner saved");
      onSaved();
      close();
    } catch (err) {
      setError(err);
    }
  };
  return (
    <FormDialog open={r != null} onClose={close} title={r ? `Edit runner #${r.id}` : "Edit runner"}>
      {form && (
        <form className="stack" onSubmit={submit}>
          <ErrorBox error={error} />
          <RunnerFields form={form} setForm={setForm} />
          <FormActions label="Save" onCancel={close} />
        </form>
      )}
    </FormDialog>
  );
}

/** Pause or resume a runner, keeping the rest. */
export async function setPaused(r: S["RunnerDto"], paused: boolean) {
  await api.put(`/runners/${r.id}`, runnerBody(r, { paused }));
}

/** Pause or resume, and delete (once confirmed), a runner; `onDeleted` defaults to `onChanged`. */
export function useRunnerActions(onChanged: () => void, onDeleted?: () => void) {
  const toast = useToast();
  const confirm = useConfirm();
  const pause = async (r: S["RunnerDto"]) => {
    try {
      await setPaused(r, !r.paused);
      onChanged();
    } catch (e) {
      toast.error(e);
    }
  };
  const remove = async (r: S["RunnerDto"]) => {
    const ok = await confirm({ title: `Delete runner #${r.id}?`, body: "Machines using it stop getting jobs.", action: "Delete runner", danger: true });
    if (!ok) return;
    try {
      await api.del(`/runners/${r.id}`);
      toast.ok("Runner deleted");
      (onDeleted ?? onChanged)();
    } catch (e) {
      toast.error(e);
    }
  };
  return { pause, remove };
}

/** Runners at one level: `list` and `create` are API paths. */
export function RunnersPanel({ list, create, title = "Runners", note, children }: { list: string; create?: string; title?: string; note?: string; children?: ReactNode }) {
  const qc = useQueryClient();
  const loc = useLocation();
  const q = useQuery({ queryKey: ["runners", list], queryFn: () => api.get<S["RunnerDto"][]>(list), refetchInterval: RUNNER_REFRESH });
  const [form, setForm] = useState<RunnerForm | null>(null);
  const [editing, setEditing] = useState<S["RunnerDto"] | null>(null);
  const [token, setToken] = useState<string | null>(null);
  const [error, setError] = useState<unknown>(null);
  const fresh = useJustAdded();
  const [added, setAdded] = useState<number | null>(null);
  const refresh = () => qc.invalidateQueries({ queryKey: ["runners", list] });
  const { pause, remove } = useRunnerActions(refresh);
  const close = () => {
    // the row came in behind the window: highlighted once it is in view
    if (added != null) fresh.mark(added);
    setAdded(null);
    setForm(null);
    setToken(null);
    setError(null);
  };
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!form || !create) return;
    setError(null);
    try {
      const r = await api.post<S["NewRunnerToken"]>(create, formBody(form));
      // its token is shown once: in the window, in place of the form, until Done
      setToken(r.token);
      setForm(null);
      setAdded(r.id);
      refresh();
    } catch (err) {
      setError(err);
    }
  };
  return (
    <Section
      id="runners"
      title={title}
      description={note ?? "Machines that pick up and run the jobs."}
      actions={
        create && (
          <button className="btn small" onClick={() => setForm({ description: "", tags: "", run_untagged: true, protected_only: false, timeout: "" })}>
            <Plus size={14} /> Add a runner
          </button>
        )
      }
    >
      <div className="stack">
        {children}
        <FormDialog open={form != null || token != null} onClose={close} title={token ? "Runner created" : "Add a runner"} result={token && <RegisterHelp token={token} />}>
          {form && (
            <form className="stack" onSubmit={submit}>
              <ErrorBox error={error} />
              <RunnerFields form={form} setForm={setForm} />
              <FormActions label="Create runner" onCancel={close} />
            </form>
          )}
        </FormDialog>
        <EditRunnerDialog r={editing} onClose={() => setEditing(null)} onSaved={refresh} />
        <Q q={q}>
          {(rs) =>
            rs.length === 0 ? (
              <EmptyRow>No runners yet.</EmptyRow>
            ) : (
              <div className="list">
                {rs.map((r) => (
                  <div className={"item" + fresh.fresh(r.id)} key={r.id} style={{ alignItems: "flex-start" }}>
                    <Server size={16} className={runnerIcon(r)} style={{ marginTop: 3 }} />
                    <div className="grow stack" style={{ gap: 3, minWidth: 0 }}>
                      <span>
                        {r.can_manage ? (
                          <Link to={`/-/runners/${r.id}`} state={{ from: loc.pathname }}>
                            <strong>#{r.id}</strong> {r.description || <span className="faint">no description</span>}
                          </Link>
                        ) : (
                          <>
                            <strong>#{r.id}</strong> {r.description || <span className="faint">no description</span>}
                          </>
                        )}{" "}
                        <RunnerStatus r={r} /> <RunnerType r={r} /> <span className="badge">{r.kind}</span>
                        {r.protected_only && (
                          <span className="badge">
                            <Lock size={10} /> protected
                          </span>
                        )}
                      </span>
                      <span className="small muted">
                        {r.running_jobs > 0 && <strong>{r.running_jobs === 1 ? "1 job running" : `${r.running_jobs} jobs running`} · </strong>}
                        {r.tags.length ? `tags: ${r.tags.join(", ")}` : "no tags"}
                        {r.run_untagged ? " · runs untagged jobs" : ""} · token …{r.token_last4}
                        {r.contacted_at && ` · seen ${timeAgo(r.contacted_at)}`}
                      </span>
                      {r.managers.map((m) => (
                        <span key={m.id} className="small faint">
                          <ManagerLine r={r} m={m} />
                        </span>
                      ))}
                    </div>
                    {r.can_manage && (
                      <div className="row">
                        <button className="btn small" onClick={() => pause(r)}>
                          {r.paused ? "Resume" : "Pause"}
                        </button>
                        <button className="icon-btn" aria-label={`Edit runner ${r.id}`} onClick={() => setEditing(r)}>
                          <Pencil size={15} />
                        </button>
                        <button className="icon-btn" aria-label={`Delete runner ${r.id}`} onClick={() => remove(r)}>
                          <Trash2 size={15} />
                        </button>
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )
          }
        </Q>
      </div>
    </Section>
  );
}

// ---------------------------------------------------------------- project page
