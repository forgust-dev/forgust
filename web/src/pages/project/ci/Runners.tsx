import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, Loader2, Lock, Pencil, Plus, Server, Trash2, TriangleAlert } from "lucide-react";
import { api, bytes, plural, timeAgo, type S } from "../../../api/client";
import { AS_TYPED, Commands, Section, ErrorBox, Field, FieldGroup, Q, StateBadge, levelName } from "../../../components/ui";
import { Choices } from "../../../components/controls";
import { EmptyRow } from "../../../components/settings";
import { FormActions, FormDialog, useJustAdded } from "../../../components/FormDialog";
import { careInShort } from "./runnerCare";
import { useToast } from "../../../shell/toast";
import { useConfirm } from "../../../shell/dialog";

// Runners: a project's, a group's, the instance's (also loaded by Admin and groups).

/** How often a list or page of runners asks again, to follow their state. */
export const RUNNER_REFRESH = 10_000;
/** The same for one runner, while a window waits for its machine. */
const ARRIVAL_REFRESH = 2_000;

/** Whether its machine has yet to connect, for the first time. */
const awaited = (r: S["RunnerDto"]) => r.status === "never_contacted";

export function RunnerStatus({ r }: { r: S["RunnerDto"] }) {
  return (
    <StateBadge tone={r.status === "online" ? "ok" : r.status === "paused" || awaited(r) ? "warn" : "neutral"}>
      {awaited(r) ? "Waiting for its machine" : levelName(r.status)}
    </StateBadge>
  );
}

/** What a runner is called: its name, else its machine's. */
export const runnerName = (r: S["RunnerDto"]) => r.description || r.machine?.name;

export function runnerIcon(r: S["RunnerDto"]) {
  return r.status === "online" ? "st-success" : r.status === "paused" ? "st-manual" : "st-skipped";
}

/** Jobs at once it runs, used of total (a machine, connected). */
export function slotsOf(m: S["MachineDto"]) {
  const ex = m.executors ?? [];
  if (!ex.length) return null;
  const total = ex.reduce((n, e) => n + e.slots_total, 0);
  const free = ex.reduce((n, e) => n + e.slots_free, 0);
  return { used: total - free, total, kinds: ex.map((e) => e.kind).join(", ") };
}

/** A runner's page: in the admin area's frame from its list, else on its own. */
const runnerPath = (from: string, id: number) => (/^\/admin(\/|$)/.test(from) ? `/admin/runners/${id}` : `/-/runners/${id}`);

export const cores = (n: number) => plural(n, "core");

/** A runner's machine, on a line; `brief` where its size and its caches are shown apart. */
export function MachineLine({ m, brief }: { m: S["MachineDto"]; brief?: boolean }) {
  const slots = slotsOf(m);
  return (
    <>
      {m.name || m.ip_address || "machine"} · {m.version || "?"} {m.platform && `· ${m.platform}/${m.architecture}`}
      {!brief && m.resources && ` · ${cores(m.resources.cpus)}, ${bytes(m.resources.memory_bytes)}`}
      {m.connected ? (
        <>
          {" "}
          · connected{m.connected_at && ` ${timeAgo(m.connected_at)}`}
          {slots && ` · ${slots.kinds} ${slots.used}/${slots.total} slots busy`}
          {!brief && m.cache && ` · caches ${bytes(m.cache.bytes)} of ${bytes(m.cache.max_bytes)}`}
        </>
      ) : (
        <> · disconnected{m.disconnected_at ? ` ${timeAgo(m.disconnected_at)}` : `, seen ${timeAgo(m.contacted_at)}`}</>
      )}
    </>
  );
}

/** What to paste on a runner's machine: in one go, it starts once registered, not when that failed. */
function registerCommand(token: string) {
  const image = "ghcr.io/forgust-dev/forgust-runner";
  return [
    "docker run --rm \\",
    "  -v forgust-runner:/etc/forgust-runner \\",
    `  ${image} \\`,
    `  register --url ${window.location.origin} \\`,
    `  --token ${token} &&`,
    "docker run -d --name forgust-runner \\",
    "  --restart unless-stopped --stop-timeout 3600 \\",
    "  -v /var/run/docker.sock:/var/run/docker.sock \\",
    "  -v forgust-runner:/etc/forgust-runner \\",
    `  ${image}`,
  ].join("\n");
}

/** The same for a machine its jobs run on, without Docker: the runner of the server's release
 *  (release.yml's archive), unpacked apart, which puts itself in place once it may and does the
 *  rest. Pasted again where a runner runs, nothing of that one changes. */
function installCommand(token: string, version: string) {
  return [
    'd=$(mktemp -d) && curl -fsSL \\',
    `  https://github.com/forgust-dev/forgust/releases/download/v${version}/forgust-runner-${version}-linux-$(uname -m).tar.gz \\`,
    '  | tar -xz -C "$d" &&',
    'sudo "$d/bin/forgust-runner" install \\',
    `  --url ${window.location.origin} \\`,
    `  --token ${token}`,
    'rm -rf "$d"',
  ].join("\n");
}

/** `host`: its jobs run on its machine itself, without Docker. */
type RunnerForm = { host: boolean; description: string; tags: string; run_untagged: boolean; protected_only: boolean; timeout: string };

const NEW_RUNNER: RunnerForm = { host: false, description: "", tags: "", run_untagged: true, protected_only: false, timeout: "" };
const formOf = (r: S["RunnerDto"]): RunnerForm => ({
  host: r.host,
  description: r.description,
  tags: r.tags.join(", "),
  run_untagged: r.run_untagged,
  protected_only: r.protected_only,
  timeout: timeoutText(r.maximum_timeout_secs),
});

/** A runner's settings; `where`, as one is added: where its jobs run, which makes its command. */
function RunnerFields({ form, setForm, where }: { form: RunnerForm; setForm: (f: RunnerForm) => void; where?: ReactNode }) {
  const tags = tagsOf(form);
  return (
    <>
      {where}
      <Field label="Name" hint="Empty: its machine's own">
        <input value={form.description} onChange={(e) => setForm({ ...form, description: e.target.value })} placeholder="e.g. build-01" />
      </Field>
      {form.host ? (
        <Field
          label="Tags"
          hint={
            <>
              At least one. A job asks for this machine by its tag: <code>runs-on: [{tags[0] ?? "bench"}]</code>
            </>
          }
        >
          <input value={form.tags} required {...AS_TYPED} onChange={(e) => setForm({ ...form, tags: e.target.value })} placeholder="bench" />
        </Field>
      ) : (
        <>
          <Field label="Tags" hint="Comma-separated; jobs with these tags can run here">
            <input value={form.tags} {...AS_TYPED} onChange={(e) => setForm({ ...form, tags: e.target.value })} placeholder="docker, linux" />
          </Field>
          {/* without tags, it runs the jobs that have none: there is no other for it */}
          <label className="check">
            <input type="checkbox" checked={form.run_untagged || !tags.length} disabled={!tags.length} onChange={(e) => setForm({ ...form, run_untagged: e.target.checked })} /> Run jobs without tags too
          </label>
        </>
      )}
      <label className="check">
        <input type="checkbox" checked={form.protected_only} onChange={(e) => setForm({ ...form, protected_only: e.target.checked })} /> Protected branches and tags only
      </label>
    </>
  );
}

/** Where a new runner's jobs run. On its machine itself, they can read each other's secrets: not
 *  for the instance's runners, which every project may use. */
function JobsRun({ host, instance, onChange }: { host: boolean; instance?: boolean; onChange: (host: boolean) => void }) {
  return (
    <FieldGroup label="Its jobs run">
      <Choices
        label="Its jobs run"
        value={host ? "host" : "containers"}
        onChange={(v) => onChange(v === "host")}
        options={[
          { value: "containers", label: "In containers", hint: "Jobs with an image. Needs Docker." },
          {
            value: "host",
            label: "On the machine itself",
            hint: instance ? "Not for every project: add it from a project or a group." : "Jobs without an image. No Docker.",
            disabled: instance,
          },
        ]}
      />
    </FieldGroup>
  );
}

const tagsOf = (f: RunnerForm) => f.tags.split(",").map((t) => t.trim()).filter(Boolean);
const timeoutOf = (f: RunnerForm) => (f.timeout.trim() ? Math.round(Number(f.timeout) * 60) : null);

/** A form's settings as the API takes them: a runner without tags runs untagged jobs, which all
 *  have an image: never one whose jobs run on its machine itself. */
function formBody(f: RunnerForm) {
  const tags = tagsOf(f);
  const run_untagged = !f.host && (f.run_untagged || tags.length === 0);
  return { description: f.description, tags, run_untagged, protected_only: f.protected_only, maximum_timeout_secs: timeoutOf(f), host: f.host };
}

type RunnerBody = Pick<S["RunnerDto"], "description" | "tags" | "run_untagged" | "protected_only" | "maximum_timeout_secs"> & { paused?: boolean; host?: boolean };

/** The body of `PUT /runners/{id}`: the runner's settings, some changed. Without
 * `paused` and `host` unless changed: the server keeps them (a stale page doesn't undo a pause). */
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
    setForm(formOf(r));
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
          <Field label="Maximum job timeout" hint="In minutes, at least 10; jobs that ask for longer stop then. Empty: each job's own timeout">
            <input type="number" min={10} value={form.timeout} onChange={(e) => setForm({ ...form, timeout: e.target.value })} placeholder="none" style={{ maxWidth: 140 }} />
          </Field>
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
    const name = runnerName(r);
    const ok = await confirm({
      title: name ? `Delete the runner “${name}” (#${r.id})?` : `Delete the runner #${r.id}?`,
      body: "Machines using it stop getting jobs.",
      action: "Delete runner",
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(`/runners/${r.id}`);
      toast.ok("Runner deleted");
      (onDeleted ?? onChanged)();
    } catch (e) {
      toast.error(e);
    }
  };
  /** A new token, shown once; the runner's machine, if it has one, loses its key and must register again. */
  const resetToken = async (r: S["RunnerDto"]): Promise<string | null> => {
    const ok =
      !r.machine ||
      (await confirm({
        title: `Reset the token of runner #${r.id}?`,
        body: "Its machine is disconnected and its key stops working: register it again with the new token. Its jobs in progress fail.",
        action: "Reset token",
        danger: true,
      }));
    if (!ok) return null;
    try {
      const t = await api.post<S["NewRunnerToken"]>(`/runners/${r.id}/reset_token`, {});
      onChanged();
      return t.token;
    } catch (e) {
      toast.error(e);
      return null;
    }
  };
  return { pause, remove, resetToken };
}

const STEPS = ["Settings", "The machine", "Connected"];

/** A runner whose machine is still to come, with its new token. */
type Again = { r: S["RunnerDto"]; token: string };

/**
 * A runner added, in a window of three steps: its settings; the command to paste on its machine,
 * and the wait for it; then that it is connected, which the window says by itself. The runner is
 * made as its settings are done, the command having its token: Back, then Next, change that one.
 * Left before its machine came, its row says so and gives a command again (`again`: from the second
 * step). `create`: the API path that makes one; `instance`: one that every project may use.
 * `onClose` gets the runner there is now, if any.
 */
export function AddRunner({
  open,
  title = "Add a runner",
  create,
  instance,
  again,
  onClose,
}: {
  open: boolean;
  title?: string;
  create?: string;
  instance?: boolean;
  again?: Again;
  onClose: (id: number | null) => void;
}) {
  const qc = useQueryClient();
  const toast = useToast();
  const loc = useLocation();
  const [form, setForm] = useState<RunnerForm>(again ? formOf(again.r) : NEW_RUNNER);
  const [made, setMade] = useState<S["NewRunnerToken"] | null>(again ? { id: again.r.id, token: again.token } : null);
  const [settings, setSettings] = useState(!again);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const q = useQuery({
    queryKey: ["runner", String(made?.id)],
    queryFn: () => api.get<S["RunnerDto"]>(`/runners/${made!.id}`),
    enabled: open && made != null,
    staleTime: 0,
    refetchInterval: (query) => (query.state.data?.machine?.connected ? false : ARRIVAL_REFRESH),
  });
  // its machine runs the runner of the server's release
  const server = useQuery({ queryKey: ["version"], queryFn: () => api.get<S["ServerVersion"]>("/version"), enabled: open && form.host, staleTime: Infinity });
  // as it is now: a page may have kept its machine of before the new token
  const r = q.isFetchedAfterMount ? q.data : undefined;
  const at = settings ? 0 : r?.machine?.connected ? 2 : 1;
  useEffect(() => {
    if (at === 2) void qc.invalidateQueries({ queryKey: ["runners"] });
  }, [at, qc]);
  const next = async (e: FormEvent) => {
    e.preventDefault();
    if (!create && !made) return;
    setError(null);
    setBusy(true);
    try {
      const body = formBody(form);
      if (!made) setMade(await api.post<S["NewRunnerToken"]>(create!, body));
      else await api.put(`/runners/${made.id}`, { ...body, maximum_timeout_secs: (r ?? again?.r)?.maximum_timeout_secs ?? null });
      void qc.invalidateQueries({ queryKey: ["runners"] });
      setSettings(false);
    } catch (err) {
      setError(err);
    } finally {
      setBusy(false);
    }
  };
  // no runner after all: nor the one made by going on, then back
  const cancel = async () => {
    if (made && !again && !r?.machine) {
      try {
        await api.del(`/runners/${made.id}`);
      } catch (e) {
        toast.error(e);
      }
      return onClose(null);
    }
    onClose(made?.id ?? null);
  };
  return (
    <FormDialog open={open} onClose={cancel} title={title} steps={{ names: STEPS, at }} keep={made != null && at < 2}>
      {at === 0 ? (
        <form className="stack" onSubmit={next}>
          <ErrorBox error={error} />
          <RunnerFields form={form} setForm={setForm} where={<JobsRun host={form.host} instance={instance ?? again?.r.kind === "instance"} onChange={(host) => setForm({ ...form, host })} />} />
          {form.host && (
            <div className="alert warn">
              <TriangleAlert size={15} aria-hidden />
              Nothing separates these jobs: each can read the files and secrets of the others. For code you trust only.
            </div>
          )}
          <FormActions label="Next" busy={busy} onCancel={cancel} />
        </form>
      ) : (
        <div className="stack">
          {at === 1 && (
            <>
              <span className="small">
                On the machine that will run the jobs, {form.host ? "a Linux one with git" : "with Docker"}, paste this{again && " (the command given before no longer works)"}:
              </span>
              {!form.host && <Commands text={registerCommand(made!.token)} />}
              {form.host && server.data && <Commands text={installCommand(made!.token, server.data.version)} />}
            </>
          )}
          <div key="wait" role="status" className={at === 2 ? "alert ok" : "alert muted"}>
            <Arrival m={r?.machine} />
          </div>
          <ErrorBox error={at === 1 ? (q.error ?? (form.host ? server.error : null)) : null} />
          {at === 1 && (
            <span className="small muted">
              {form.host ? (
                <>
                  The jobs run as a new user, <code>forgust-ci</code>, with the tools that machine has.
                </>
              ) : (
                "The Docker socket gives root on that machine: use one meant for CI, or rootless Podman."
              )}
            </span>
          )}
          {at === 2 && form.host && (
            <span className="small muted">
              {tagsOf(form).length === 1 ? (
                <>
                  It takes the jobs that have <code>runs-on: [{tagsOf(form)[0]}]</code> and no image.
                </>
              ) : (
                <>
                  It takes the jobs that have no image and ask in <code>runs-on</code> for some of its tags: {tagsOf(form).join(", ")}.
                </>
              )}
            </span>
          )}
          <div className="modal-actions">
            {at === 1 ? (
              <>
                <button type="button" className="btn ghost" style={{ marginRight: "auto" }} title="It stays in the list, which gives the command again" onClick={() => onClose(made!.id)}>
                  Finish later
                </button>
                <button type="button" className="btn" onClick={() => setSettings(true)}>
                  Back
                </button>
                <button type="button" className="btn primary" disabled>
                  Next
                </button>
              </>
            ) : (
              <>
                <Link className="btn" to={runnerPath(loc.pathname, made!.id)} state={{ from: loc.pathname }}>
                  Open the runner
                </Link>
                <button type="button" className="btn primary" onClick={() => onClose(made!.id)}>
                  Done
                </button>
              </>
            )}
          </div>
        </div>
      )}
    </FormDialog>
  );
}

/** What is known of the machine a window waits for: nothing yet, that it registered, then that it
 *  connected, and how many jobs it takes. */
function Arrival({ m }: { m?: S["MachineDto"] | null }) {
  const name = <b>{m?.name || "The machine"}</b>;
  if (!m?.connected) {
    return (
      <>
        <Loader2 size={15} className="spin" aria-hidden /> {m ? <>{name} has registered. Waiting for it to start…</> : "Waiting for the machine…"}
      </>
    );
  }
  const jobs = slotsOf(m)?.total;
  return (
    <>
      <CheckCircle2 size={15} aria-hidden /> {name} is connected.{jobs && (jobs === 1 ? " It runs one job at a time." : ` It runs up to ${jobs} jobs at once.`)}
    </>
  );
}

/** Runners at one level: `list` and `create` are API paths, `instance` says every project may use them. */
export function RunnersPanel({
  list,
  create,
  instance,
  title = "Runners",
  note,
  children,
}: {
  list: string;
  create?: string;
  instance?: boolean;
  title?: string;
  note?: string;
  children?: ReactNode;
}) {
  const qc = useQueryClient();
  const loc = useLocation();
  const q = useQuery({ queryKey: ["runners", list], queryFn: () => api.get<S["RunnerDto"][]>(list), refetchInterval: RUNNER_REFRESH });
  // the window that adds one: each time a new one, from the start
  const [adding, setAdding] = useState<{ n: number; open: boolean; again?: Again }>({ n: 0, open: false });
  const add = (again?: Again) => setAdding(({ n }) => ({ n: n + 1, open: true, again }));
  const [editing, setEditing] = useState<S["RunnerDto"] | null>(null);
  const fresh = useJustAdded();
  const refresh = () => qc.invalidateQueries({ queryKey: ["runners", list] });
  const { pause, remove, resetToken } = useRunnerActions(refresh);
  const showCommand = async (r: S["RunnerDto"]) => {
    const token = await resetToken(r);
    if (token) add({ r, token });
  };
  return (
    <Section
      id="runners"
      title={title}
      description={note ?? "Machines that pick up and run the jobs."}
      actions={
        create && (
          <button className="btn small" onClick={() => add()}>
            <Plus size={14} /> Add a runner
          </button>
        )
      }
    >
      <div className="stack">
        {children}
        <AddRunner
          key={adding.n}
          open={adding.open}
          create={create}
          instance={instance}
          again={adding.again}
          onClose={(id) => {
            setAdding((a) => ({ ...a, open: false }));
            // the row came in behind the window: highlighted once it is in view
            if (id != null) fresh.mark(id);
            refresh();
          }}
        />
        <EditRunnerDialog r={editing} onClose={() => setEditing(null)} onSaved={refresh} />
        <Q q={q}>
          {(rs) =>
            rs.length === 0 ? (
              <EmptyRow>No runners yet.</EmptyRow>
            ) : (
              <div className="list">
                {rs.map((r) => (
                  <div className={"item wrap" + fresh.fresh(r.id)} key={r.id} style={{ alignItems: "flex-start" }}>
                    <Server size={16} className={runnerIcon(r)} style={{ marginTop: 3 }} />
                    <div className="grow stack" style={{ gap: 3 }}>
                      <span>
                        {r.can_manage ? (
                          <Link to={runnerPath(loc.pathname, r.id)} state={{ from: loc.pathname }}>
                            <strong>#{r.id}</strong> {runnerName(r) || <span className="faint">no name yet</span>}
                          </Link>
                        ) : (
                          <>
                            <strong>#{r.id}</strong> {runnerName(r) || <span className="faint">no name yet</span>}
                          </>
                        )}{" "}
                        <RunnerStatus r={r} /> <span className="badge">{r.kind}</span>
                        {r.protected_only && (
                          <span className="badge">
                            <Lock size={10} /> protected
                          </span>
                        )}
                      </span>
                      <span className="small muted">
                        {r.running_jobs > 0 && <strong>{r.running_jobs === 1 ? "1 job running" : `${r.running_jobs} jobs running`} · </strong>}
                        {r.tags.length ? `tags: ${r.tags.join(", ")}` : "no tags"}
                        {r.host ? " · without Docker" : r.run_untagged ? " · runs untagged jobs" : ""}
                        {/* none once spent: its machine has a key */}
                        {r.token_last4 && ` · token …${r.token_last4}`}
                        {r.contacted_at && ` · seen ${timeAgo(r.contacted_at)}`}
                        {awaited(r) && ` · added ${timeAgo(r.created_at)}`}
                      </span>
                      {r.machine && (
                        <span className="small faint">
                          <MachineLine m={r.machine} />
                        </span>
                      )}
                      {/* for who can do something about it; its page says more */}
                      {r.can_manage &&
                        careInShort(r).map((c) => (
                          <span key={c.short} className="small warn-text" title={c.long}>
                            <TriangleAlert size={12} aria-hidden /> {c.short}
                          </span>
                        ))}
                    </div>
                    {r.can_manage && (
                      <div className="row">
                        {awaited(r) ? (
                          <button className="btn small" onClick={() => showCommand(r)}>
                            Show the command
                          </button>
                        ) : (
                          <button className="btn small" onClick={() => pause(r)}>
                            {r.paused ? "Resume" : "Pause"}
                          </button>
                        )}
                        <button className="icon-btn" title="Edit" aria-label={`Edit runner ${r.id}`} onClick={() => setEditing(r)}>
                          <Pencil size={15} />
                        </button>
                        <button className="icon-btn" title="Delete" aria-label={`Delete runner ${r.id}`} onClick={() => remove(r)}>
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
