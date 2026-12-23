import { useState, type FormEvent } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Eye, EyeOff, KeyRound, Pencil, Plus, Trash2 } from "lucide-react";
import { Link } from "react-router-dom";
import { api, timeAgo, type S } from "../../../api/client";
import { AS_TYPED, Commands, Section, ErrorBox, Field, FieldGroup, Q, ListHead } from "../../../components/ui";
import { RunnersPanel } from "./Runners";
import { EmptyRow, ListSection, SettingSwitch } from "../../../components/settings";
import { FormActions, FormDialog, useJustAdded } from "../../../components/FormDialog";
import { saveCiSettings, useCiSettings } from "../ciSettings";
import { Select } from "../../../components/controls";
import { useToast } from "../../../shell/toast";
import { useConfirm } from "../../../shell/dialog";
import { useSession } from "../../../session";
import type { Ctx } from "../Project";

// ---------------------------------------------------------------- variables

type VarForm = { key: string; value: string; source: string; variable_type: string; protected: boolean; masked: boolean; description: string };
const EMPTY: VarForm = { key: "", value: "", source: "value", variable_type: "env_var", protected: false, masked: false, description: "" };

/** CI/CD variables of a project (`/projects/:id`) or group (`/groups/:id`). */
export function VariablesPanel({ base }: { base: string }) {
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const q = useQuery({ queryKey: ["variables", base], queryFn: () => api.get<S["VariableDto"][]>(`${base}/variables`) });
  const [form, setForm] = useState<VarForm | null>(null);
  const [editing, setEditing] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [shown, setShown] = useState<Record<string, boolean>>({});
  const secretStorage = useSession().secretStorage.variables;
  const fresh = useJustAdded();
  const close = () => {
    setForm(null);
    setError(null);
  };
  const save = async (e: FormEvent) => {
    e.preventDefault();
    if (!form) return;
    setError(null);
    try {
      // masked values are write-only: an empty value keeps the stored one
      const keeps = editing && form.masked && form.source === "value" && !form.value;
      const body = { ...form, value: keeps ? undefined : form.value };
      await api.post(`${base}/variables`, body);
      toast.ok(`Saved ${form.key}`);
      fresh.mark(form.key);
      close();
      qc.invalidateQueries({ queryKey: ["variables", base] });
    } catch (err) {
      setError(err);
    }
  };
  const remove = async (key: string) => {
    if (!(await confirm({ title: `Delete the variable ${key}?`, body: "Jobs that start from now on no longer get it.", action: "Delete variable", danger: true }))) return;
    try {
      await api.del(`${base}/variables/${encodeURIComponent(key)}`);
      toast.ok(`Deleted ${key}`);
      qc.invalidateQueries({ queryKey: ["variables", base] });
    } catch (e) {
      toast.error(e);
    }
  };
  return (
    <Section
      id="variables"
      title="Variables"
      description="Values given to jobs as environment variables."
      actions={
        <button
          className="btn small"
          onClick={() => {
            setEditing(false);
            setForm({ ...EMPTY });
          }}
        >
          <Plus size={14} /> Add a variable
        </button>
      }
    >
      <div className="stack">
        <p className="muted small" style={{ margin: 0 }}>
          Values are encrypted at rest. <strong>Protected</strong> variables only reach pipelines of protected branches and tags;{" "}
          <strong>masked</strong> ones are hidden in job logs and cannot be read back here.
        </p>
        <FormDialog open={form != null} onClose={close} title={editing ? "Edit the variable" : "Add a variable"}>
        {form && (
          <form className="stack" onSubmit={save}>
            <ErrorBox error={error} />
            <div className="grid2">
              <Field label="Key">
                <input value={form.key} disabled={editing} onChange={(e) => setForm({ ...form, key: e.target.value.toUpperCase().replace(/[^A-Z0-9_]/g, "_") })} style={{ fontFamily: "var(--mono)" }} required />
              </Field>
              <Field label="Type">
                <Select
                  value={form.variable_type}
                  onChange={(v) => setForm({ ...form, variable_type: v })}
                  options={[
                    { value: "env_var", label: "Variable" },
                    { value: "file", label: "File", hint: "The job gets a path to a file with the value" },
                  ]}
                />
              </Field>
            </div>
            {(secretStorage || form.source === "reference") && (
              <Field label="Source">
                <Select
                  value={form.source}
                  onChange={(v) => setForm({ ...form, source: v, value: "", masked: form.masked || v === "reference" })}
                  options={[
                    { value: "value", label: "A value kept here" },
                    { value: "reference", label: "Secret storage", hint: "Jobs read it when they start, with the rights it gives them" },
                  ]}
                />
              </Field>
            )}
            {form.source === "reference" ? (
              <Field label="Reference" hint="The mount, the path and the field: secret/my-app/db#password. A workflow can name the same path: only the secret storage's role decides which branches may read it">
                <input className="mono" value={form.value} {...AS_TYPED} onChange={(e) => setForm({ ...form, value: e.target.value })} required />
              </Field>
            ) : (
              <Field label="Value" hint={editing && form.masked ? "Leave empty to keep the current value" : undefined}>
                <textarea rows={3} value={form.value} onChange={(e) => setForm({ ...form, value: e.target.value })} style={{ fontFamily: "var(--mono)", fontSize: 13 }} />
              </Field>
            )}
            <Field label="Description">
              <input value={form.description} onChange={(e) => setForm({ ...form, description: e.target.value })} />
            </Field>
            <div className="row wrap" style={{ gap: 18 }}>
              <label className="check">
                <input type="checkbox" checked={form.protected} onChange={(e) => setForm({ ...form, protected: e.target.checked })} /> Protected
              </label>
              <label className="check">
                <input type="checkbox" checked={form.masked} disabled={form.source === "reference"} onChange={(e) => setForm({ ...form, masked: e.target.checked })} />{" "}
                {form.source === "reference" ? "Masked (always, from the secret storage)" : "Masked (8+ characters, one line, no spaces)"}
              </label>
            </div>
            <FormActions label={editing ? "Save" : "Add variable"} onCancel={close} />
          </form>
        )}
        </FormDialog>
        <Q q={q}>
          {(list) =>
            list.length === 0 ? (
              <EmptyRow>No variables yet.</EmptyRow>
            ) : (
              <div className="list">
                {list.map((v) => (
                  <div className={"item" + fresh.fresh(v.key)} key={v.key}>
                    <KeyRound size={15} className="faint" />
                    <div className="grow" style={{ minWidth: 0 }}>
                      <code>{v.key}</code>{" "}
                      {v.protected && <span className="badge">protected</span>} {v.masked && <span className="badge">masked</span>}{" "}
                      {v.variable_type === "file" && <span className="badge">file</span>} {v.source === "reference" && <span className="badge">Secret storage</span>}
                      {v.description && <div className="small muted ellipsis">{v.description}</div>}
                    </div>
                    <span className="mono small ellipsis" style={{ maxWidth: 260 }}>
                      {v.source === "reference" ? v.value : v.masked ? "••••••••" : shown[v.key] ? v.value : "••••"}
                    </span>
                    {!v.masked && (
                      <button className="icon-btn" aria-label={shown[v.key] ? `Hide ${v.key}` : `Reveal ${v.key}`} onClick={() => setShown({ ...shown, [v.key]: !shown[v.key] })}>
                        {shown[v.key] ? <EyeOff size={15} /> : <Eye size={15} />}
                      </button>
                    )}
                    <button
                      className="icon-btn"
                      title="Edit"
                      aria-label={`Edit ${v.key}`}
                      onClick={() => {
                        setEditing(true);
                        setForm({ key: v.key, value: v.value ?? "", source: v.source, variable_type: v.variable_type, protected: v.protected, masked: v.masked, description: v.description });
                      }}
                    >
                      <Pencil size={15} />
                    </button>
                    <button className="icon-btn" title="Delete" aria-label={`Delete ${v.key}`} onClick={() => remove(v.key)}>
                      <Trash2 size={15} />
                    </button>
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

// ---------------------------------------------------------------- runners

/** What happens to older pipelines (a job's timeout and clone depth are its workflow's). */
function Pipelines({ ctx }: { ctx: Ctx }) {
  const q = useCiSettings(ctx.p.id);
  return (
    <Section id="pipelines" title="Pipelines" description="What happens to older pipelines. A job's timeout and clone depth are set in its workflow.">
      <Q q={q}>{(s) => <PipelinesForm ctx={ctx} initial={s} />}</Q>
    </Section>
  );
}

/** One switch, saved as it flips. */
function PipelinesForm({ ctx, initial }: { ctx: Ctx; initial: S["ProjectCiSettings"] }) {
  const qc = useQueryClient();
  return (
    <SettingSwitch checked={initial.auto_cancel_redundant} onSave={(on) => saveCiSettings(qc, ctx.p.id, { auto_cancel_redundant: on })}>
      Cancel older pipelines of a branch when a pipeline for a newer commit starts, unless one of their jobs has started
    </SettingSwitch>
  );
}

/** The instance's runners for this project: one switch, beside the runners it adds. */
function SharedRunners({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const q = useCiSettings(ctx.p.id);
  if (!q.data) return null;
  return (
    <SettingSwitch checked={q.data.instance_runners_enabled} onSave={(on) => saveCiSettings(qc, ctx.p.id, { instance_runners_enabled: on })}>
      Use the instance&apos;s shared runners
    </SettingSwitch>
  );
}

function JobTokenAllowlist({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const q = useQuery({ queryKey: ["allowlist", ctx.p.id], queryFn: () => api.get<S["AllowedProject"][]>(`/projects/${ctx.p.id}/job_token_allowlist`) });
  const [path, setPath] = useState("");
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const close = () => {
    setAdding(false);
    setPath("");
  };
  const add = async (e: FormEvent) => {
    e.preventDefault();
    try {
      await api.post(`/projects/${ctx.p.id}/job_token_allowlist`, { project: path });
      fresh.mark(path.trim());
      close();
      qc.invalidateQueries({ queryKey: ["allowlist", ctx.p.id] });
    } catch (err) {
      toast.error(err);
    }
  };
  const remove = async (a: S["AllowedProject"]) => {
    const ok = await confirm({
      title: `Remove the project ${a.full_path}?`,
      body: "Its jobs can no longer read this project with their CI_JOB_TOKEN.",
      action: "Remove project",
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(`/projects/${ctx.p.id}/job_token_allowlist/${a.project_id}`);
      qc.invalidateQueries({ queryKey: ["allowlist", ctx.p.id] });
    } catch (err) {
      toast.error(err);
    }
  };
  const ci = useCiSettings(ctx.p.id);
  return (
    <ListSection
      id="job-token-access"
      title="Job token access"
      description="Other projects whose CI job tokens may reach this one."
      add="Add a project"
      adding={adding}
      onClose={close}
      onAdd={() => setAdding(true)}
      form={
        <form className="stack" aria-label="Allow a project" onSubmit={add}>
          <Field label="Project path">
            <input placeholder="group/project" value={path} {...AS_TYPED} onChange={(e) => setPath(e.target.value)} />
          </Field>
          <FormActions label="Add project" disabled={!path.trim()} onCancel={close} />
        </form>
      }
    >
        {ci.data && (
          <SettingSwitch checked={ci.data.job_token_scope_enabled} onSave={(on) => saveCiSettings(qc, ctx.p.id, { job_token_scope_enabled: on })}>
            Only the projects listed here can use their job tokens to access this project
          </SettingSwitch>
        )}
        <p className="muted small" style={{ margin: 0 }}>
          Jobs of these projects can read this one with <code>CI_JOB_TOKEN</code> (clone, artifacts), within what their pipeline's user can see.
        </p>
        <Q q={q}>
          {(list) =>
            list.length === 0 ? (
              <EmptyRow>No other project: only this project's own jobs can use its job token.</EmptyRow>
            ) : (
              <div className="list">
                {list.map((a) => (
                  <div className={"item" + fresh.fresh(a.full_path)} key={a.project_id}>
                    <span className="grow">{a.full_path}</span>
                    <button className="btn small danger" aria-label={`Remove ${a.full_path}`} onClick={() => void remove(a)}>
                      Remove
                    </button>
                  </div>
                ))}
              </div>
            )
          }
        </Q>
    </ListSection>
  );
}

export function CiSettings({ ctx }: { ctx: Ctx }) {
  return (
    <div className="stack settings-page">
      <ListHead title="CI/CD settings" sub="Pipelines, runners, variables, environments and Pages of this project." />
      <Pipelines ctx={ctx} />
      <RunnersPanel
        list={`/projects/${ctx.p.id}/runners`}
        create={`/projects/${ctx.p.id}/runners`}
        note="Project runners, plus the runners of its groups and the instance's shared runners. A new runner here serves this project only."
      >
        <SharedRunners ctx={ctx} />
      </RunnersPanel>
      <VariablesPanel base={`/projects/${ctx.p.id}`} />
      <ProtectedEnvironments ctx={ctx} />
      <Section
        id="pages"
        title="Pages"
        description={
          <>
            A static site built by CI: a job of the default branch with <code>pages: true</code> publishes the <code>public/</code> folder of its artifacts (
            <code>{"pages: { publish: dir }"}</code> another one).
          </>
        }
      >
        <PagesSite ctx={ctx} />
      </Section>
      <CoverageBadge ctx={ctx} />
      <JobTokenAllowlist ctx={ctx} />
    </div>
  );
}

/** The coverage badge of the default branch, its address and its Markdown, for a README. */
function CoverageBadge({ ctx }: { ctx: Ctx }) {
  const branch = ctx.p.default_branch ?? "main";
  const site = `${window.location.origin}${ctx.web}`;
  const image = `${site}/badges/${branch.split("/").map(encodeURIComponent).join("/")}/coverage.svg`;
  return (
    <Section
      id="coverage-badge"
      title="Coverage badge"
      description={
        <>
          For a README: a branch&apos;s coverage in its latest successful pipeline, the average of what its jobs read from their logs with the <code>coverage</code> keyword
          (or one job&apos;s, with <code>?job=&lt;name&gt;</code>).
        </>
      }
    >
      {/* whole, in a box with Copy: an address cut in a field could not be checked */}
      <div className="stack">
        <img src={image} alt={`Coverage of ${branch}`} height={20} style={{ alignSelf: "flex-start" }} />
        <FieldGroup label="Image">
          <Commands text={image} />
        </FieldGroup>
        <FieldGroup label="Markdown">
          <Commands text={`[![coverage](${image})](${site}/-/pipelines)`} />
        </FieldGroup>
      </div>
    </Section>
  );
}

/** Who may deploy to matching environments (jobs of others fail). */
function ProtectedEnvironments({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const key = ["protected-envs", ctx.p.id];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["ProtectedEnvironment"][]>(`/projects/${ctx.p.id}/protected_environments`) });
  const [name, setName] = useState("");
  const [level, setLevel] = useState("maintainer");
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const [error, setError] = useState<unknown>(null);
  const close = () => {
    setAdding(false);
    setName("");
    setError(null);
  };
  const add = async (e: FormEvent) => {
    e.preventDefault();
    try {
      await api.post(`/projects/${ctx.p.id}/protected_environments`, { name, deploy_access_level: level });
      fresh.mark(name.trim());
      close();
      qc.invalidateQueries({ queryKey: key });
    } catch (err) {
      setError(err);
    }
  };
  const del = async (pe: S["ProtectedEnvironment"]) => {
    const ok = await confirm({
      title: `Unprotect the ${pe.name.includes("*") ? "environments" : "environment"} ${pe.name}?`,
      body: "Its rule goes: whoever can run the project's pipelines can deploy to it and stop it.",
      action: "Unprotect",
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(`/projects/${ctx.p.id}/protected_environments/${pe.id}`);
      qc.invalidateQueries({ queryKey: key });
    } catch (err) {
      toast.error(err);
    }
  };
  const levelName = (l: number) => (l >= 50 ? "Owners" : l >= 40 ? "Maintainers" : "Developers and Maintainers");
  return (
    <ListSection
      id="protected-environments"
      title="Protected environments"
      description="Only these roles may deploy to (or stop) matching environments; others' jobs fail."
      add="Protect an environment"
      adding={adding}
      onClose={close}
      onAdd={() => setAdding(true)}
      form={
      <form className="stack" aria-label="Protect an environment" onSubmit={add}>
        <ErrorBox error={error} />
        <div className="grid2">
        <Field label="Environment or pattern">
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="production or review/*" />
        </Field>
        <Field label="Allowed to deploy">
          <Select
            value={level}
            onChange={setLevel}
            options={[
              { value: "developer", label: "Developers + Maintainers" },
              { value: "maintainer", label: "Maintainers" },
              { value: "owner", label: "Owners" },
            ]}
          />
        </Field>
        </div>
        <FormActions label="Protect" disabled={!name.trim()} onCancel={close} />
      </form>
      }
    >
      <Q q={q}>
        {(list) => (
          <div className="list">
            {list.length === 0 && <div className="item muted">No protected environments.</div>}
            {list.map((pe) => (
              <div className={"item" + fresh.fresh(pe.name)} key={pe.id}>
                <div className="grow" style={{ minWidth: 0 }}>
                  <code>{pe.name}</code>
                  <div className="small muted">Only {levelName(pe.deploy_access_level)} can deploy to it or stop it</div>
                </div>
                <button className="btn small danger" aria-label={`Unprotect ${pe.name}`} onClick={() => void del(pe)}>
                  Unprotect
                </button>
              </div>
            ))}
          </div>
        )}
      </Q>
    </ListSection>
  );
}

/** The project's static site, published by its Pages job. */
function PagesSite({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const q = useQuery({ queryKey: ["pages", ctx.p.id], queryFn: () => api.get<S["PagesInfo"]>(`/projects/${ctx.p.id}/pages`) });
  return (
    <Q q={q}>
      {(s) =>
        !s.enabled ? (
          <p className="small muted" style={{ margin: 0 }}>
            This instance does not serve sites: an administrator sets <code>pages.domain</code> (a wildcard DNS name) to turn them on.
          </p>
        ) : (
          <div className="stack">
            {s.deployment ? (
              <>
                <p style={{ margin: 0 }}>
                  {s.public ? (
                    <a href={s.url ?? "#"} target="_blank" rel="noreferrer">
                      {s.url}
                    </a>
                  ) : (
                    <span className="mono">{s.url}</span>
                  )}
                </p>
                <p className="small muted" style={{ margin: 0 }}>
                  Published from <code>{s.deployment.publish}/</code> of <Link to={`${ctx.web}/-/jobs/${s.deployment.build_id}`}>job #{s.deployment.build_id}</Link> (pipeline #{s.deployment.pipeline_iid}),{" "}
                  {timeAgo(s.deployment.created_at)}. Its artifacts are kept while it is the site.
                  {!s.public && " Only public projects' sites are served: this one is not reachable."}
                </p>
                <div>
                  <button
                    className="btn small danger"
                    onClick={async () => {
                      if (!(await confirm({ title: "Take the site down?", body: "The next Pages job publishes it again.", action: "Take the site down", danger: true }))) return;
                      try {
                        await api.del(`/projects/${ctx.p.id}/pages`);
                        toast.ok("Site removed");
                        qc.invalidateQueries({ queryKey: ["pages", ctx.p.id] });
                      } catch (e) {
                        toast.error(e);
                      }
                    }}
                  >
                    Remove the site
                  </button>
                </div>
              </>
            ) : (
              <p className="small muted" style={{ margin: 0 }}>
                Not published yet. Once a Pages job passes, the site is at <span className="mono">{s.url}</span>
                {!s.public && " (public projects only)"}.
              </p>
            )}
          </div>
        )
      }
    </Q>
  );
}
