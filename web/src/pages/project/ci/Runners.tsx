import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, CircleCheck, CirclePause, Hourglass, Loader2, Lock, Pencil, Plus, Server, Trash2, TriangleAlert, Unplug, type LucideIcon } from "lucide-react";
import { api, type S } from "../../../api/client";
import { ago, size } from "../../../words";
import { AS_TYPED, Commands, Section, ErrorBox, Field, FieldGroup, Q, StateBadge } from "../../../components/ui";
import { Choices } from "../../../components/controls";
import { EmptyRow } from "../../../components/settings";
import { FormActions, FormDialog, useJustAdded } from "../../../components/FormDialog";
import { careInShort } from "./runnerCare";
import { useToast } from "../../../shell/toast";
import { useConfirm } from "../../../shell/dialog";

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "ci");

// Runners: a project's, a group's, the instance's (also loaded by Admin and groups).

/** How often a list or page of runners asks again, to follow their state. */
export const RUNNER_REFRESH = 10_000;
/** The same for one runner, while a window waits for its machine. */
const ARRIVAL_REFRESH = 2_000;

/** Whether its machine has yet to connect, for the first time. */
const awaited = (r: S["RunnerDto"]) => r.status === "never_contacted";

const STATUS_ICON: Record<string, LucideIcon> = { online: CircleCheck, paused: CirclePause };

export function RunnerStatus({ r }: { r: S["RunnerDto"] }) {
  const { t } = useTranslation("ci");
  return (
    <StateBadge tone={r.status === "online" ? "ok" : r.status === "paused" || awaited(r) ? "warn" : "neutral"} icon={awaited(r) ? Hourglass : (STATUS_ICON[r.status] ?? Unplug)}>
      {t(`runner.status.${r.status as "online"}`, { defaultValue: r.status })}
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

export const cores = (n: number) => say("runner.cores", { count: n });

/** A runner's machine, on a line; `brief` where its size and its caches are shown apart. */
export function MachineLine({ m, brief }: { m: S["MachineDto"]; brief?: boolean }) {
  const { t } = useTranslation("ci");
  const slots = slotsOf(m);
  return (
    <>
      {m.name || m.ip_address || t("machine.machine")} · {m.version || "?"} {m.platform && `· ${m.platform}/${m.architecture}`}
      {!brief && m.resources && ` · ${cores(m.resources.cpus)}, ${size(m.resources.memory_bytes)}`}
      {m.connected ? (
        <>
          {" "}
          · {m.connected_at ? t("machine.connected_when", { when: ago(m.connected_at) }) : t("machine.connected")}
          {slots && ` · ${t("machine.slots", { kinds: slots.kinds, used: slots.used, total: slots.total })}`}
          {!brief && m.cache && ` · ${t("machine.caches", { used: size(m.cache.bytes), max: size(m.cache.max_bytes) })}`}
        </>
      ) : (
        <> · {m.disconnected_at ? t("machine.disconnected_when", { when: ago(m.disconnected_at) }) : t("machine.disconnected_seen", { when: ago(m.contacted_at) })}</>
      )}
    </>
  );
}

/** What to paste on a runner's machine: in one go, it starts once registered, not when that failed. */
function registerCommand(token: string) {
  const image = "ghcr.io/forgust-dev/forgust-runner";
  return [
    "docker run --rm \\", // not words: a command
    "  -v forgust-runner:/etc/forgust-runner \\",
    `  ${image} \\`,
    `  register --url ${window.location.origin} \\`, // not words: a command
    `  --token ${token} &&`,
    "docker run -d --name forgust-runner \\", // not words: a command
    "  --restart unless-stopped --stop-timeout 3600 \\", // not words: a command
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
    'd=$(mktemp -d) && curl -fsSL \\', // not words: a command
    `  https://github.com/forgust-dev/forgust/releases/download/v${version}/forgust-runner-${version}-linux-$(uname -m).tar.gz \\`, // not words: a command
    '  | tar -xz -C "$d" &&',
    'sudo "$d/bin/forgust-runner" install \\', // not words: a command
    `  --url ${window.location.origin} \\`,
    `  --token ${token}`, // not words: a command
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
  const { t } = useTranslation("ci");
  const tags = tagsOf(form);
  return (
    <>
      {where}
      <Field label={t("name")} hint={t("runner_form.name_hint")}>
        <input value={form.description} onChange={(e) => setForm({ ...form, description: e.target.value })} placeholder={t("runner_form.name_example")} />
      </Field>
      {form.host ? (
        <Field
          label={t("tags")}
          hint={<Trans t={t} i18nKey="runner_form.host_tags" components={{ code: <code>runs-on: [{tags[0] ?? "bench"}]</code> }} />} // not words: code
        >
          <input
            value={form.tags}
            required
            {...AS_TYPED}
            onChange={(e) => setForm({ ...form, tags: e.target.value })}
            placeholder="bench" // not words: an example
          />
        </Field>
      ) : (
        <>
          <Field label={t("tags")} hint={t("runner_form.tags_hint")}>
            <input
              value={form.tags}
              {...AS_TYPED}
              onChange={(e) => setForm({ ...form, tags: e.target.value })}
              placeholder="docker, linux" // not words: an example
            />
          </Field>
          {/* without tags, it runs the jobs that have none: there is no other for it */}
          <label className="check">
            <input type="checkbox" checked={form.run_untagged || !tags.length} disabled={!tags.length} onChange={(e) => setForm({ ...form, run_untagged: e.target.checked })} /> {t("runner_form.untagged")}
          </label>
        </>
      )}
      <label className="check">
        <input type="checkbox" checked={form.protected_only} onChange={(e) => setForm({ ...form, protected_only: e.target.checked })} /> {t("runner_form.protected_only")}
      </label>
    </>
  );
}

/** Where a new runner's jobs run. On its machine itself, they can read each other's secrets: not
 *  for the instance's runners, which every project may use. */
function JobsRun({ host, instance, onChange }: { host: boolean; instance?: boolean; onChange: (host: boolean) => void }) {
  const { t } = useTranslation("ci");
  return (
    <FieldGroup label={t("runner_form.jobs_run")}>
      <Choices
        label={t("runner_form.jobs_run")}
        value={host ? "host" : "containers"}
        onChange={(v) => onChange(v === "host")}
        options={[
          { value: "containers", label: t("runner_form.containers"), hint: t("runner_form.containers_hint") },
          {
            value: "host",
            label: t("runner_form.host"),
            hint: t(instance ? "runner_form.host_instance" : "runner_form.host_hint"),
            disabled: instance,
          },
        ]}
      />
    </FieldGroup>
  );
}

const tagsOf = (f: RunnerForm) => f.tags.split(",").map((x) => x.trim()).filter(Boolean);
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
  const { t } = useTranslation(["ci", "common"]);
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
      toast.ok(t("runner.saved"));
      onSaved();
      close();
    } catch (err) {
      setError(err);
    }
  };
  return (
    <FormDialog open={r != null} onClose={close} title={r ? t("runner.edit_n", { id: r.id }) : t("runner.edit")}>
      {form && (
        <form className="stack" onSubmit={submit}>
          <ErrorBox error={error} />
          <RunnerFields form={form} setForm={setForm} />
          <Field label={t("runner_form.timeout")} hint={t("runner_form.timeout_hint")}>
            <input type="number" min={10} value={form.timeout} onChange={(e) => setForm({ ...form, timeout: e.target.value })} placeholder={t("runner_form.no_timeout")} style={{ maxWidth: 140 }} />
          </Field>
          <FormActions label={t("common:actions.save")} onCancel={close} />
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
  const { t } = useTranslation("ci");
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
      title: name ? t("runner.delete_named", { name, id: r.id }) : t("runner.delete_title", { id: r.id }),
      body: t("runner.delete_body"),
      action: t("runner.delete"),
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(`/runners/${r.id}`);
      toast.ok(t("runner.deleted"));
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
        title: t("runner.reset_title", { id: r.id }),
        body: t("runner.reset_body"),
        action: t("reset_token"),
        danger: true,
      }));
    if (!ok) return null;
    try {
      const made = await api.post<S["NewRunnerToken"]>(`/runners/${r.id}/reset_token`, {});
      onChanged();
      return made.token;
    } catch (e) {
      toast.error(e);
      return null;
    }
  };
  return { pause, remove, resetToken };
}

const STEPS = ["add_runner.step_settings", "add_runner.step_machine", "add_runner.step_connected"] as const;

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
  title,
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
  const { t } = useTranslation("ci");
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
    <FormDialog open={open} onClose={cancel} title={title ?? t("add_runner.title")} steps={{ names: STEPS.map((s) => t(s)), at }} keep={made != null && at < 2}>
      {at === 0 ? (
        <form className="stack" onSubmit={next}>
          <ErrorBox error={error} />
          <RunnerFields form={form} setForm={setForm} where={<JobsRun host={form.host} instance={instance ?? again?.r.kind === "instance"} onChange={(host) => setForm({ ...form, host })} />} />
          {form.host && (
            <div className="alert warn">
              <TriangleAlert size={15} aria-hidden />
              {t("add_runner.trust")}
            </div>
          )}
          <FormActions label={t("add_runner.next")} busy={busy} onCancel={cancel} />
        </form>
      ) : (
        <div className="stack">
          {at === 1 && (
            <>
              <span className="small">
                {t(form.host ? (again ? "add_runner.paste_host_again" : "add_runner.paste_host") : again ? "add_runner.paste_docker_again" : "add_runner.paste_docker")}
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
                <Trans t={t} i18nKey="add_runner.host_user" components={{ code: <code /> }} />
              ) : (
                t("add_runner.docker_socket")
              )}
            </span>
          )}
          {at === 2 && form.host && (
            <span className="small muted">
              {tagsOf(form).length === 1 ? (
                <Trans t={t} i18nKey="add_runner.takes_tag" components={{ code: <code>runs-on: [{tagsOf(form)[0]}]</code> }} /> // not words: code
              ) : (
                <Trans t={t} i18nKey="add_runner.takes_tags" values={{ tags: tagsOf(form).join(", ") }} components={{ code: <code /> }} />
              )}
            </span>
          )}
          <div className="modal-actions">
            {at === 1 ? (
              <>
                <button type="button" className="btn ghost" style={{ marginRight: "auto" }} title={t("add_runner.later_hint")} onClick={() => onClose(made!.id)}>
                  {t("add_runner.later")}
                </button>
                <button type="button" className="btn" onClick={() => setSettings(true)}>
                  {t("add_runner.back")}
                </button>
                <button type="button" className="btn primary" disabled>
                  {t("add_runner.next")}
                </button>
              </>
            ) : (
              <>
                <Link className="btn" to={runnerPath(loc.pathname, made!.id)} state={{ from: loc.pathname }}>
                  {t("add_runner.open")}
                </Link>
                <button type="button" className="btn primary" onClick={() => onClose(made!.id)}>
                  {t("add_runner.done")}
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
  const { t } = useTranslation("ci");
  const name = <b>{m?.name || t("add_runner.step_machine")}</b>;
  if (!m?.connected) {
    return (
      <>
        <Loader2 size={15} className="spin" aria-hidden /> {m ? <Trans t={t} i18nKey="add_runner.registered" components={{ name }} /> : t("add_runner.waiting")}
      </>
    );
  }
  const jobs = slotsOf(m)?.total;
  return (
    <>
      <CheckCircle2 size={15} aria-hidden /> <Trans t={t} i18nKey="add_runner.connected" components={{ name }} />{jobs && ` ${t("add_runner.takes", { count: jobs })}`}
    </>
  );
}

/** Runners at one level: `list` and `create` are API paths, `instance` says every project may use them. */
export function RunnersPanel({
  list,
  create,
  instance,
  title,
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
  const { t } = useTranslation(["ci", "common"]);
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
      title={title ?? t("runners.title")}
      description={note ?? t("runners.note")}
      actions={
        create && (
          <button className="btn small" onClick={() => add()}>
            <Plus size={14} /> {t("add_runner.title")}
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
              <EmptyRow>{t("runners.empty")}</EmptyRow>
            ) : (
              <div className="list">
                {rs.map((r) => (
                  <div className={"item wrap" + fresh.fresh(r.id)} key={r.id} style={{ alignItems: "flex-start" }}>
                    <Server size={16} className={runnerIcon(r)} style={{ marginTop: 3 }} />
                    <div className="grow stack" style={{ gap: 3 }}>
                      <span>
                        {r.can_manage ? (
                          <Link to={runnerPath(loc.pathname, r.id)} state={{ from: loc.pathname }}>
                            <strong>#{r.id}</strong> {runnerName(r) || <span className="faint">{t("runners.no_name")}</span>}
                          </Link>
                        ) : (
                          <>
                            <strong>#{r.id}</strong> {runnerName(r) || <span className="faint">{t("runners.no_name")}</span>}
                          </>
                        )}{" "}
                        <RunnerStatus r={r} /> <span className="badge">{t(`runner.kind.${r.kind as "project"}`, { defaultValue: r.kind })}</span>{" "}
                        {r.protected_only && (
                          <span className="badge">
                            <Lock size={10} /> {t("protected")}
                          </span>
                        )}
                      </span>
                      <span className="small muted">
                        {r.running_jobs > 0 && <strong>{t("runners.running", { count: r.running_jobs })} · </strong>}
                        {r.tags.length ? t("runners.tags", { tags: r.tags.join(", ") }) : t("runners.no_tags")}
                        {r.host ? ` · ${t("runners.no_docker")}` : r.run_untagged ? ` · ${t("runners.untagged")}` : ""}
                        {/* none once spent: its machine has a key */}
                        {r.token_last4 && ` · ${t("runners.token", { last: r.token_last4 })}`}
                        {/* its machine's line says it too */}
                        {!r.machine && r.contacted_at && ` · ${t("seen", { when: ago(r.contacted_at) })}`}
                        {awaited(r) && ` · ${t("runners.added", { when: ago(r.created_at) })}`}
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
                            {t("runners.show_command")}
                          </button>
                        ) : (
                          <button className="btn small" onClick={() => pause(r)}>
                            {t(r.paused ? "resume" : "pause")}
                          </button>
                        )}
                        <button className="icon-btn" title={t("common:actions.edit")} aria-label={t("runner.edit_label", { id: r.id })} onClick={() => setEditing(r)}>
                          <Pencil size={15} />
                        </button>
                        <button className="icon-btn" title={t("common:actions.delete")} aria-label={t("runner.delete_label", { id: r.id })} onClick={() => remove(r)}>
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
