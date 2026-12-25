import { useState, type FormEvent } from "react";
import { Trans, useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "../../../api/query";
import { Eye, EyeOff, KeyRound, Pencil, Plus, Trash2 } from "lucide-react";
import { Link } from "react-router-dom";
import { api, encPath, type S } from "../../../api/client";
import { ago } from "../../../words";
import { AS_TYPED, Commands, Section, ErrorBox, Field, FieldGroup, Q, ListHead } from "../../../components/ui";
import { RunnersPanel } from "./Runners";
import { EmptyRow, ListSection, SettingSwitch } from "../../../components/settings";
import { FormActions, FormDialog, useJustAdded } from "../../../components/FormDialog";
import { saveCiSettings, useCiSettings } from "../ciSettings";
import { Select } from "../../../components/controls";
import { useToast } from "../../../shell/toast";
import { useConfirm } from "../../../shell/dialog";
import { useSession } from "../../../session";
import { settingsTitle } from "../settingsPages";
import type { Ctx } from "../Project";

// ---------------------------------------------------------------- variables

type VarForm = { key: string; value: string; source: string; variable_type: string; protected: boolean; masked: boolean; description: string };
const EMPTY: VarForm = { key: "", value: "", source: "value", variable_type: "env_var", protected: false, masked: false, description: "" };

/** CI/CD variables of a project (`/projects/:id`) or group (`/groups/:id`). */
export function VariablesPanel({ base }: { base: string }) {
  const { t } = useTranslation(["ci", "common"]);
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
      toast.ok(t("var.saved", { key: form.key }));
      fresh.mark(form.key);
      close();
      qc.invalidateQueries({ queryKey: ["variables", base] });
    } catch (err) {
      setError(err);
    }
  };
  const remove = async (key: string) => {
    if (!(await confirm({ title: t("var.delete_title", { key }), body: t("var.delete_body"), action: t("var.delete"), danger: true }))) return;
    try {
      await api.del(`${base}/variables/${encodeURIComponent(key)}`);
      toast.ok(t("var.deleted", { key }));
      qc.invalidateQueries({ queryKey: ["variables", base] });
    } catch (e) {
      toast.error(e);
    }
  };
  return (
    <Section
      id="variables"
      title={t("variables.title")}
      description={t("var.hint")}
      actions={
        <button
          className="btn small"
          onClick={() => {
            setEditing(false);
            setForm({ ...EMPTY });
          }}
        >
          <Plus size={14} /> {t("variables.add")}
        </button>
      }
    >
      <div className="stack">
        <p className="muted small" style={{ margin: 0 }}>
          <Trans t={t} i18nKey="var.about" components={{ strong: <strong /> }} />
        </p>
        <FormDialog open={form != null} onClose={close} title={editing ? t("var.edit") : t("variables.add")}>
        {form && (
          <form className="stack" onSubmit={save}>
            <ErrorBox error={error} />
            <div className="grid2">
              <Field label={t("var.key")}>
                <input value={form.key} disabled={editing} onChange={(e) => setForm({ ...form, key: e.target.value.toUpperCase().replace(/[^A-Z0-9_]/g, "_") })} style={{ fontFamily: "var(--mono)" }} required />
              </Field>
              <Field label={t("var.type")}>
                <Select
                  value={form.variable_type}
                  onChange={(v) => setForm({ ...form, variable_type: v })}
                  options={[
                    { value: "env_var", label: t("var.variable") },
                    { value: "file", label: t("var.file"), hint: t("var.file_hint") },
                  ]}
                />
              </Field>
            </div>
            {(secretStorage || form.source === "reference") && (
              <Field label={t("var.source")}>
                <Select
                  value={form.source}
                  onChange={(v) => setForm({ ...form, source: v, value: "", masked: form.masked || v === "reference" })}
                  options={[
                    { value: "value", label: t("var.kept_here") },
                    { value: "reference", label: t("secret_storage"), hint: t("var.storage_hint") },
                  ]}
                />
              </Field>
            )}
            {form.source === "reference" ? (
              <Field label={t("var.reference")} hint={t("var.reference_hint")}>
                <input className="mono" value={form.value} {...AS_TYPED} onChange={(e) => setForm({ ...form, value: e.target.value })} required />
              </Field>
            ) : (
              <Field label={t("var.value")} hint={editing && form.masked ? t("var.keep_value") : undefined}>
                <textarea className="mono" rows={3} value={form.value} onChange={(e) => setForm({ ...form, value: e.target.value })} />
              </Field>
            )}
            <Field label={t("common:create.description")}>
              <input value={form.description} onChange={(e) => setForm({ ...form, description: e.target.value })} />
            </Field>
            <div className="row wrap" style={{ gap: 18 }}>
              <label className="check">
                <input type="checkbox" checked={form.protected} onChange={(e) => setForm({ ...form, protected: e.target.checked })} /> {t("var.protected")}
              </label>
              <label className="check">
                <input type="checkbox" checked={form.masked} disabled={form.source === "reference"} onChange={(e) => setForm({ ...form, masked: e.target.checked })} />{" "}
                {t(form.source === "reference" ? "var.masked_always" : "var.masked")}
              </label>
            </div>
            <FormActions label={editing ? t("common:actions.save") : t("var.submit")} onCancel={close} />
          </form>
        )}
        </FormDialog>
        <Q q={q}>
          {(list) =>
            list.length === 0 ? (
              <EmptyRow>{t("var.none")}</EmptyRow>
            ) : (
              <div className="list">
                {list.map((v) => (
                  <div className={"item var-row" + fresh.fresh(v.key)} key={v.key}>
                    <KeyRound size={15} className="faint" />
                    <div className="grow" style={{ minWidth: 0 }}>
                      <code>{v.key}</code>{" "}
                      {v.protected && <span className="badge">{t("var.protected_mark")}</span>} {v.masked && <span className="badge">{t("var.masked_mark")}</span>}{" "}
                      {v.variable_type === "file" && <span className="badge">{t("var.file_mark")}</span>} {v.source === "reference" && <span className="badge">{t("secret_storage")}</span>}
                      {v.description && <div className="small muted ellipsis">{v.description}</div>}
                    </div>
                    {/* on a phone: shown, on a line of its own; hidden, its dots leave the row to its name */}
                    <span className={`var-value mono small${shown[v.key] || v.source === "reference" ? "" : " hide-narrow"}`}>
                      {v.source === "reference" ? v.value : v.masked ? "••••••••" : shown[v.key] ? v.value : "••••"}
                    </span>
                    {!v.masked && (
                      <button className="icon-btn" aria-label={t(shown[v.key] ? "var.hide" : "var.reveal", { key: v.key })} onClick={() => setShown({ ...shown, [v.key]: !shown[v.key] })}>
                        {shown[v.key] ? <EyeOff size={15} /> : <Eye size={15} />}
                      </button>
                    )}
                    <button
                      className="icon-btn"
                      title={t("common:actions.edit")}
                      aria-label={t("var.edit_key", { key: v.key })}
                      onClick={() => {
                        setEditing(true);
                        setForm({ key: v.key, value: v.value ?? "", source: v.source, variable_type: v.variable_type, protected: v.protected, masked: v.masked, description: v.description });
                      }}
                    >
                      <Pencil size={15} />
                    </button>
                    <button className="icon-btn" title={t("common:actions.delete")} aria-label={t("var.delete_key", { key: v.key })} onClick={() => remove(v.key)}>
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
  const { t } = useTranslation("ci");
  const q = useCiSettings(ctx.p.id);
  return (
    <Section id="pipelines" title={t("pipelines_title")} description={t("settings.pipelines_hint")}>
      <Q q={q}>{(s) => <PipelinesForm ctx={ctx} initial={s} />}</Q>
    </Section>
  );
}

/** One switch, saved as it flips. */
function PipelinesForm({ ctx, initial }: { ctx: Ctx; initial: S["ProjectCiSettings"] }) {
  const { t } = useTranslation("ci");
  const qc = useQueryClient();
  return (
    <SettingSwitch checked={initial.auto_cancel_redundant} onSave={(on) => saveCiSettings(qc, ctx.p.id, { auto_cancel_redundant: on })}>
      {t("settings.auto_cancel")}
    </SettingSwitch>
  );
}

/** The instance's runners for this project: one switch, beside the runners it adds. */
function SharedRunners({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("ci");
  const qc = useQueryClient();
  const q = useCiSettings(ctx.p.id);
  if (!q.data) return null;
  return (
    <SettingSwitch checked={q.data.instance_runners_enabled} onSave={(on) => saveCiSettings(qc, ctx.p.id, { instance_runners_enabled: on })}>
      {t("settings.shared_runners")}
    </SettingSwitch>
  );
}

function JobTokenAllowlist({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("ci");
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
      title: t("token_access.remove_title", { path: a.full_path }),
      body: t("token_access.remove_body"),
      action: t("token_access.remove_action"),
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
      title={t("token_access.title")}
      description={t("token_access.hint")}
      add={t("token_access.add")}
      adding={adding}
      onClose={close}
      onAdd={() => setAdding(true)}
      form={
        <form className="stack" aria-label={t("token_access.form")} onSubmit={add}>
          <Field label={t("token_access.path")}>
            <input placeholder={t("token_access.example")} value={path} {...AS_TYPED} onChange={(e) => setPath(e.target.value)} />
          </Field>
          <FormActions label={t("token_access.submit")} disabled={!path.trim()} onCancel={close} />
        </form>
      }
    >
        {ci.data && (
          <SettingSwitch checked={ci.data.job_token_scope_enabled} onSave={(on) => saveCiSettings(qc, ctx.p.id, { job_token_scope_enabled: on })}>
            {t("token_access.only_listed")}
          </SettingSwitch>
        )}
        <p className="muted small" style={{ margin: 0 }}>
          <Trans t={t} i18nKey="token_access.about" components={{ code: <code /> }} />
        </p>
        <Q q={q}>
          {(list) =>
            list.length === 0 ? (
              <EmptyRow>{t("token_access.none")}</EmptyRow>
            ) : (
              <div className="list">
                {list.map((a) => (
                  <div className={"item" + fresh.fresh(a.full_path)} key={a.project_id}>
                    <span className="grow">{a.full_path}</span>
                    <button className="btn small danger" aria-label={t("token_access.remove_label", { path: a.full_path })} onClick={() => void remove(a)}>
                      {t("token_access.remove")}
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
  const { t } = useTranslation("ci");
  return (
    <div className="stack settings-page">
      <ListHead title={settingsTitle("ci_cd")} sub={t("settings.sub")} />
      <Pipelines ctx={ctx} />
      <RunnersPanel
        list={`/projects/${ctx.p.id}/runners`}
        create={`/projects/${ctx.p.id}/runners`}
        note={t("settings.runners_note")}
      >
        <SharedRunners ctx={ctx} />
      </RunnersPanel>
      <VariablesPanel base={`/projects/${ctx.p.id}`} />
      <ProtectedEnvironments ctx={ctx} />
      <Section
        id="pages"
        title={t("pages.title")}
        description={<Trans t={t} i18nKey="pages.hint" components={{ code: <code />, dir: <code>{"pages: { publish: dir }"}</code> }} />} // not words: code
      >
        <PagesSite ctx={ctx} />
      </Section>
      <ReadmeBadge ctx={ctx} kind="pipeline" />
      <ReadmeBadge ctx={ctx} kind="coverage" />
      <JobTokenAllowlist ctx={ctx} />
    </div>
  );
}

/** A badge of the default branch, its address and its Markdown, for a README. */
function ReadmeBadge({ ctx, kind }: { ctx: Ctx; kind: "pipeline" | "coverage" }) {
  const { t } = useTranslation("ci");
  const branch = ctx.p.default_branch ?? "main";
  const site = `${window.location.origin}${ctx.web}`;
  const image = `${site}/badges/${encPath(branch)}/${kind}.svg`;
  return (
    <Section
      id={`${kind}-badge`}
      title={t(`${kind}_badge.title`)}
      description={
        <Trans t={t} i18nKey={`${kind}_badge.hint`} components={{ code: <code />, workflow: <code>?workflow=&lt;name&gt;</code>, job: <code>?job=&lt;name&gt;</code> }} />
      }
    >
      {/* whole, in a box with Copy: an address cut in a field could not be checked */}
      <div className="stack">
        <img src={image} alt={t(`${kind}_badge.alt`, { branch })} height={20} style={{ alignSelf: "flex-start" }} />
        <FieldGroup label={t("image")}>
          <Commands text={image} />
        </FieldGroup>
        <FieldGroup label={t("markdown")}>
          <Commands text={`[![${kind}](${image})](${site}/-/pipelines)`} />
        </FieldGroup>
      </div>
    </Section>
  );
}

/** Who may deploy to matching environments (jobs of others fail). */
function ProtectedEnvironments({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("ci");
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
      title: t(pe.name.includes("*") ? "protected_envs.unprotect_many_title" : "protected_envs.unprotect_title", { name: pe.name }),
      body: t("protected_envs.unprotect_body"),
      action: t("protected_envs.unprotect"),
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
  const whoOnly = (l: number) => t(l >= 50 ? "protected_envs.only_owners" : l >= 40 ? "protected_envs.only_maintainers" : "protected_envs.only_developers");
  return (
    <ListSection
      id="protected-environments"
      title={t("protected_envs.title")}
      description={t("protected_envs.hint")}
      add={t("protected_envs.add")}
      adding={adding}
      onClose={close}
      onAdd={() => setAdding(true)}
      form={
      <form className="stack" aria-label={t("protected_envs.add")} onSubmit={add}>
        <ErrorBox error={error} />
        <div className="grid2">
        <Field label={t("protected_envs.name")}>
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder={t("protected_envs.example")} />
        </Field>
        <Field label={t("protected_envs.allowed")}>
          <Select
            value={level}
            onChange={setLevel}
            options={[
              { value: "developer", label: t("protected_envs.developers") },
              { value: "maintainer", label: t("protected_envs.maintainers") },
              { value: "owner", label: t("protected_envs.owners") },
            ]}
          />
        </Field>
        </div>
        <FormActions label={t("protected_envs.protect")} disabled={!name.trim()} onCancel={close} />
      </form>
      }
    >
      <Q q={q}>
        {(list) => (
          <div className="list">
            {list.length === 0 && <div className="item muted">{t("protected_envs.none")}</div>}
            {list.map((pe) => (
              <div className={"item" + fresh.fresh(pe.name)} key={pe.id}>
                <div className="grow" style={{ minWidth: 0 }}>
                  <code>{pe.name}</code>
                  <div className="small muted">{whoOnly(pe.deploy_access_level)}</div>
                </div>
                <button className="btn small danger" aria-label={t("protected_envs.unprotect_name", { name: pe.name })} onClick={() => void del(pe)}>
                  {t("protected_envs.unprotect")}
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
  const { t } = useTranslation("ci");
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const q = useQuery({ queryKey: ["pages", ctx.p.id], queryFn: () => api.get<S["PagesInfo"]>(`/projects/${ctx.p.id}/pages`) });
  return (
    <Q q={q}>
      {(s) =>
        !s.enabled ? (
          <p className="small muted" style={{ margin: 0 }}>
            <Trans t={t} i18nKey="pages.off" components={{ code: <code /> }} />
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
                  <Trans
                    t={t}
                    i18nKey="pages.published"
                    values={{ job: s.deployment.build_id, pipeline: s.deployment.pipeline_iid, when: ago(s.deployment.created_at) }}
                    components={{ dir: <code>{s.deployment.publish}/</code>, a: <Link to={`${ctx.web}/-/jobs/${s.deployment.build_id}`} /> }}
                  />
                  {!s.public && ` ${t("pages.private")}`}
                </p>
                <div>
                  <button
                    className="btn small danger"
                    onClick={async () => {
                      if (!(await confirm({ title: t("pages.down_title"), body: t("pages.down_body"), action: t("pages.down"), danger: true }))) return;
                      try {
                        await api.del(`/projects/${ctx.p.id}/pages`);
                        toast.ok(t("pages.removed"));
                        qc.invalidateQueries({ queryKey: ["pages", ctx.p.id] });
                      } catch (e) {
                        toast.error(e);
                      }
                    }}
                  >
                    {t("pages.remove")}
                  </button>
                </div>
              </>
            ) : (
              <p className="small muted" style={{ margin: 0 }}>
                <Trans t={t} i18nKey={s.public ? "pages.not_yet" : "pages.not_yet_private"} components={{ url: <span className="mono">{s.url}</span> }} />
              </p>
            )}
          </div>
        )
      }
    </Q>
  );
}
