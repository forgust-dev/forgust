import { useRef, useState, type FormEvent, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { queryOptions, type QueryKey, useAhead, useMutation, useQuery, useQueryClient } from "../api/query";
import { api, type S } from "../api/client";
import { ago, size } from "../words";
import { useSession } from "../session";
import { Card, ErrorBox, Field, FieldGroup, ListHead, Q, Section } from "../components/ui";
import { Combobox, Select } from "../components/controls";
import { DateTimeField } from "../components/DateField";
import { EmptyRow, SaveRow, SettingSwitch, useHashSection, useSaved } from "../components/settings";
import { useProviders } from "../prefetch";
import { HostRules } from "../components/HostRules";
import { ImageInput } from "../components/ImageInput";
import { SecretField } from "../components/SecretField";
import { span } from "../components/charts";
import { adminTitle } from "./adminPages";
import { RunnersPanel } from "./project/ci/Runners";

// The admin area's pages of settings, laid out as a project's (web/CLAUDE.md, Settings): a
// line on what the page is, then sections, each a title and a sentence with its settings
// beside them. A switch saves as it is flipped; a form of several fields has its Save.

/** The admin area's pages laid out as settings (the runners too): they bring their own head (Admin.tsx). */
export const ADMIN_SETTINGS_PAGES: ReadonlySet<string> = new Set(["settings", "runners", "dependency-updates", "security-scanning", "ai-review", "smart-view", "secret-storage"]);

/** A page of settings: its head (the menu names it; the line under it says what it is), and
 *  `#id` brings a section into view (the palette leads to one). */
export function SettingsPage({ sub, children }: { sub: ReactNode; children: ReactNode }) {
  useTranslation(); // adminTitle, again as the language changes
  const { pathname } = useLocation();
  useHashSection();
  return (
    <div className="stack settings-page">
      <ListHead title={adminTitle(pathname)} sub={sub} />
      {children}
    </div>
  );
}

/**
 * Saves a part of settings the server takes whole: merged into what it answered last (the
 * query's cache, which takes its new answer), one save after the other, so that two sections
 * saved at once do not undo each other. `whole` takes the settings out of an answer.
 */
function usePartSave<R>(key: QueryKey, url: string, whole: (r: R) => object = (r) => r as object) {
  const qc = useQueryClient();
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  return (part: object): Promise<R> => {
    const next = queue.current.then(async () => {
      const r = await api.put<R>(url, { ...whole(qc.getQueryData<R>(key) as R), ...part });
      qc.setQueryData(key, r);
      return r;
    });
    queue.current = next.catch(() => undefined);
    return next;
  };
}

/** A section's form: its values (`useSaved`), and `save`, which answers what the server has of
 *  them now. `act` runs another action of the section (a Remove), with its error shown. */
function useSectionForm<T>(initial: T, save: (v: T) => Promise<T>) {
  const form = useSaved(initial);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const act = async (f: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await f();
    } catch (err) {
      setError(err);
    } finally {
      setBusy(false);
    }
  };
  const submit = (e: FormEvent) => {
    e.preventDefault();
    return act(async () => form.done(await save(form.value)));
  };
  return { ...form, busy, error, act, submit };
}

const splitTags = (t: string) =>
  t
    .split(",")
    .map((x) => x.trim())
    .filter(Boolean);

/** `NAME=value` lines, one a variable. */
const envLines = (m: Record<string, string>) =>
  Object.entries(m)
    .map(([k, v]) => `${k}=${v}`)
    .join("\n");

const parseEnvLines = (text: string) => {
  const out: Record<string, string> = {};
  for (const line of text.split("\n").map((l) => l.trim()).filter(Boolean)) {
    const i = line.indexOf("=");
    if (i > 0) out[line.slice(0, i).trim()] = line.slice(i + 1);
  }
  return out;
};

/** A minutes field over a value in seconds. Numbers sit side by side (`row wrap`): a grid's
 *  second column would hold them apart. */
function Minutes({ label, secs, min, max, onChange }: { label: string; secs: number; min: number; max: number; onChange: (secs: number) => void }) {
  return (
    <Field label={label}>
      <input type="number" min={min} max={max} value={Math.round(secs / 60)} onChange={(e) => onChange(Number(e.target.value) * 60)} />
    </Field>
  );
}

/** A note under a switch, as close to it as a field's hint (the sections' rows are 14 px apart). */
const Note = ({ children }: { children: ReactNode }) => (
  <p className="small muted" style={{ margin: "-10px 0 0" }}>
    {children}
  </p>
);

// ------------------------------------------------------------------ the instance


export function InstanceSettings() {
  const { t } = useTranslation("admin");
  const q = useQuery({ queryKey: ["admin-settings"], queryFn: () => api.get<S["InstanceSettings"]>("/admin/settings") });
  useAhead(bannerQuery);
  return (
    <SettingsPage sub={t("instance.about")}>
      <Q q={q}>{(s) => <InstanceSections s={s} />}</Q>
    </SettingsPage>
  );
}

function InstanceSections({ s }: { s: S["InstanceSettings"] }) {
  const { t } = useTranslation("admin");
  const qc = useQueryClient();
  const { emailEnabled } = useSession();
  // password sign-in only from its own switch: never sent back as another section's tab last read it
  const put = usePartSave<S["InstanceSettings"]>(["admin-settings"], "/admin/settings", ({ local_sign_in: _, ...rest }) => rest);
  const providers = useProviders();
  const branch = useSectionForm({ default_branch_name: s.default_branch_name }, async (v) => ({ default_branch_name: (await put(v)).default_branch_name }));
  const history = useSectionForm({ mcp_calls_kept: s.mcp_calls_kept }, async (v) => ({ mcp_calls_kept: (await put(v)).mcp_calls_kept }));
  const sessions = useSectionForm(
    { session_idle_timeout_minutes: s.session_idle_timeout_minutes, session_max_lifetime_hours: s.session_max_lifetime_hours },
    async (v) => {
      const r = await put(v);
      return { session_idle_timeout_minutes: r.session_idle_timeout_minutes, session_max_lifetime_hours: r.session_max_lifetime_hours };
    },
  );
  // "GitHub or GitLab"; none: "a provider"
  const names = (providers.data ?? []).map((p) => p.display_name).reduce((list, last) => (list ? t("instance.or", { list, last }) : last), "");
  return (
    <>
      <Section id="sign-in" title={t("instance.sign_in")} description={t("instance.sign_in_about")}>
        <div className="stack">
          <SettingSwitch
            checked={s.local_sign_in}
            disabled={s.local_sign_in && !providers.data?.length}
            onSave={async (on) => {
              await put({ local_sign_in: on });
              // the sign-in page and your settings follow
              await qc.invalidateQueries({ queryKey: ["setup"] });
            }}
            confirmOff={{
              title: t("instance.local_off_title"),
              body: t("instance.local_off_body", { providers: names || t("instance.a_provider") }),
              action: t("instance.turn_off"),
            }}
          >
            {t("instance.local_sign_in")}
          </SettingSwitch>
          <Note>
            {!providers.data?.length
              ? t("instance.needs_provider")
              : s.local_sign_in
                ? t("instance.needs_admin")
                : t("instance.local_is_off")}
          </Note>
        </div>
      </Section>
      <Section id="sign-up" title={t("instance.sign_up")} description={t("instance.sign_up_about")}>
        <div className="stack">
          {s.local_sign_in ? (
            <SettingSwitch checked={s.signup_enabled} onSave={(on) => put({ signup_enabled: on })}>
              {t("instance.allow_sign_up")}
            </SettingSwitch>
          ) : (
            <Note>{t("instance.no_sign_up")}</Note>
          )}
          {/* it works only without email and with sign-up closed: greyed otherwise, the line saying why */}
          <SettingSwitch checked={s.auto_confirm_emails} onSave={(on) => put({ auto_confirm_emails: on })} disabled={emailEnabled || (s.signup_enabled && s.local_sign_in)}>
            {t("instance.trust")}
          </SettingSwitch>
          <Note>
            {emailEnabled
              ? t("instance.trust_sends")
              : s.signup_enabled && s.local_sign_in
                ? t("instance.trust_open")
                : t("instance.trust_about")}
          </Note>
        </div>
      </Section>
      <Section id="projects" title={t("words.projects")} description={t("instance.projects_about")}>
        <div className="stack">
          <SettingSwitch checked={s.allow_personal_projects} onSave={(on) => put({ allow_personal_projects: on })}>
            {t("instance.personal")}
          </SettingSwitch>
          <form className="stack" onSubmit={branch.submit}>
            <ErrorBox error={branch.error} />
            <Field label={t("instance.branch")}>
              <input value={branch.value.default_branch_name} onChange={(e) => branch.set({ default_branch_name: e.target.value })} />
            </Field>
            <SaveRow dirty={branch.dirty} busy={branch.busy} saved={branch.saved} />
          </form>
        </div>
      </Section>
      <Section
        id="sessions"
        title={t("instance.sessions")}
        description={t("instance.sessions_about")}
      >
        <form className="stack" onSubmit={sessions.submit}>
          <ErrorBox error={sessions.error} />
          <div className="row wrap fields">
            <Field label={t("instance.idle")} hint={sessions.value.session_idle_timeout_minutes > 0 ? t("instance.idle_hint_for", { span: span(sessions.value.session_idle_timeout_minutes * 60) }) : t("instance.idle_hint")}>
              <input
                type="number"
                min={0}
                max={43200}
                value={sessions.value.session_idle_timeout_minutes}
                onChange={(e) => sessions.set({ ...sessions.value, session_idle_timeout_minutes: Number(e.target.value) })}
              />
            </Field>
            <Field label={t("instance.lifetime")} hint={t("instance.lifetime_hint", { span: span(sessions.value.session_max_lifetime_hours * 3600) })}>
              <input
                type="number"
                min={1}
                max={8760}
                value={sessions.value.session_max_lifetime_hours}
                onChange={(e) => sessions.set({ ...sessions.value, session_max_lifetime_hours: Number(e.target.value) })}
              />
            </Field>
          </div>
          <SaveRow dirty={sessions.dirty} busy={sessions.busy} saved={sessions.saved} />
        </form>
      </Section>
      <Section
        id="mcp"
        title={t("instance.mcp")}
        description={
          <Trans t={t} i18nKey="instance.mcp_about" components={{ code: <code /> }} />
        }
      >
        <div className="stack">
          <SettingSwitch checked={s.mcp_enabled} onSave={(on) => put({ mcp_enabled: on })}>
            {t("instance.mcp_on")}
          </SettingSwitch>
          {/* an option of the server: shown once it is on, kept as it is while off */}
          {s.mcp_enabled && (
            <>
              <SettingSwitch checked={s.mcp_code_mode} onSave={(on) => put({ mcp_code_mode: on })}>
                {t("instance.code_mode")}
              </SettingSwitch>
              <Note>
                <Trans t={t} i18nKey="instance.code_mode_about" components={{ code: <code /> }} />
              </Note>
              <form className="stack" onSubmit={history.submit}>
                <ErrorBox error={history.error} />
                <Field label={t("instance.calls")} hint={t("instance.calls_hint")}>
                  <input
                    type="number"
                    min={10}
                    max={100000}
                    value={history.value.mcp_calls_kept}
                    onChange={(e) => history.set({ mcp_calls_kept: Number(e.target.value) })}
                  />
                </Field>
                <SaveRow dirty={history.dirty} busy={history.busy} saved={history.saved} />
              </form>
            </>
          )}
        </div>
      </Section>
      <Section id="releases" title={t("instance.releases")} description={t("instance.releases_about")}>
        <div className="stack">
          <SettingSwitch checked={s.show_version_signed_out} onSave={(on) => put({ show_version_signed_out: on })}>
            {t("instance.show_version")}
          </SettingSwitch>
          <Note>{t("instance.show_version_hint")}</Note>
          <SettingSwitch
            checked={s.update_check_enabled}
            onSave={async (on) => {
              await put({ update_check_enabled: on });
              qc.invalidateQueries({ queryKey: ["admin-update"] });
              // turned on, the check runs in the background: ask again once it has answered
              if (on) setTimeout(() => qc.invalidateQueries({ queryKey: ["admin-update"] }), 5000);
            }}
          >
            {t("instance.check_releases")}
          </SettingSwitch>
        </div>
      </Section>
      <Section
        id="install-card"
        title={t("instance.install")}
        description={t("instance.install_about")}
      >
        <SettingSwitch checked={s.install_card_enabled} onSave={(on) => put({ install_card_enabled: on })}>
          {t("instance.install_on")}
        </SettingSwitch>
      </Section>
      <BannerSection />
    </>
  );
}

/** `until` as its field shows it: local time, to the minute. */
const localTime = (d?: string | null) => (d ? new Date(new Date(d).getTime() - new Date().getTimezoneOffset() * 60000).toISOString().slice(0, 16) : "");

const bannerQuery = queryOptions({ queryKey: ["admin-banner"], queryFn: () => api.get<S["Banner"]>("/admin/banner") });

/** The banner every page shows. */
function BannerSection() {
  const { t } = useTranslation("admin");
  const q = useQuery(bannerQuery);
  return (
    <Section id="banner" title={t("banner.title")} description={t("banner.about")}>
      <Q q={q}>{(b) => <BannerForm initial={b} />}</Q>
    </Section>
  );
}

function BannerForm({ initial }: { initial: S["Banner"] }) {
  const { t } = useTranslation("admin");
  const qc = useQueryClient();
  type V = { text: string; tone: string; until: string };
  const send = async (v: V) => {
    // the end of a day is its last second, not the start of its last minute
    const until = v.until.endsWith("T23:59") ? `${v.until}:59` : v.until;
    const b = { text: v.text, tone: v.tone, until: until ? new Date(until).toISOString() : null };
    await api.put("/admin/banner", b);
    qc.setQueryData(["admin-banner"], b);
    qc.invalidateQueries({ queryKey: ["banner"] });
    return v;
  };
  const form = useSectionForm<V>({ text: initial.text, tone: initial.tone, until: localTime(initial.until) }, send);
  const v = form.value;
  return (
    <form className="stack" onSubmit={form.submit}>
      <ErrorBox error={form.error} />
      <Field label={t("banner.message")} hint={t("banner.message_hint")}>
        <input value={v.text} maxLength={500} onChange={(e) => form.set({ ...v, text: e.target.value })} placeholder={t("banner.example")} />
      </Field>
      <div className="grid2">
        <Field label={t("banner.tone")}>
          <Select value={v.tone} onChange={(tone) => form.set({ ...v, tone })} options={[{ value: "info", label: t("banner.info") }, { value: "warn", label: t("words.warning") }]} label={t("banner.tone")} />
        </Field>
        <FieldGroup label={t("banner.until")} hint={t("banner.until_hint")}>
          <DateTimeField value={v.until} onChange={(until) => form.set({ ...v, until })} />
        </FieldGroup>
      </div>
      <SaveRow dirty={form.dirty} busy={form.busy} saved={form.saved}>
        {initial.text && (
          <button type="button" className="btn" disabled={form.busy} onClick={() => form.act(async () => form.done(await send({ ...v, text: "", until: "" })))}>
            {t("banner.remove")}
          </button>
        )}
      </SaveRow>
    </form>
  );
}

// ------------------------------------------------------------------ runners

/** The instance's runners, with the line the other pages of Automation have. */
export function RunnersAdmin() {
  const { t } = useTranslation("admin");
  return (
    <SettingsPage sub={t("runners.about")}>
      <RunnersPanel instance title={t("runners.title")} list="/admin/runners" create="/admin/runners" note={t("runners.note")} />
    </SettingsPage>
  );
}

// ------------------------------------------------------------------ dependency updates


export function DependencyUpdatesAdmin() {
  const { t } = useTranslation("admin");
  const q = useQuery({ queryKey: ["admin-renovate"], queryFn: () => api.get<S["AdminRenovateStatus"]>("/admin/renovate") });
  return (
    <SettingsPage
      sub={
        <Trans t={t} i18nKey="updates.about" components={{ code: <code /> }} />
      }
     
    >
      <Q q={q}>{(s) => <DependencyUpdatesSections s={s} />}</Q>
    </SettingsPage>
  );
}

function DependencyUpdatesSections({ s }: { s: S["AdminRenovateStatus"] }) {
  const { t } = useTranslation("admin");
  const put = usePartSave<S["AdminRenovateStatus"]>(["admin-renovate"], "/admin/renovate");
  const runs = useSectionForm({ image: s.image, tags: s.tags.join(", "), max_concurrent: s.max_concurrent, timeout_secs: s.timeout_secs }, async (v) => {
    const r = await put({ ...v, tags: splitTags(v.tags) });
    return { image: r.image, tags: r.tags.join(", "), max_concurrent: r.max_concurrent, timeout_secs: r.timeout_secs };
  });
  const pullOf = (r: S["AdminRenovateStatus"]) => ({ image_pull_username: r.image_pull_username ?? "", image_pull_password: "" });
  const pull = useSectionForm(pullOf(s), async (v) => pullOf(await put({ image_pull_username: v.image_pull_username, image_pull_password: v.image_pull_password || undefined })));
  const configOf = (r: S["AdminRenovateStatus"]) => ({ onboarding_config: r.onboarding_config ?? "", extra_env: envLines(r.extra_env), github_com_token: "" });
  const config = useSectionForm(configOf(s), async (v) =>
    configOf(await put({ onboarding_config: v.onboarding_config || null, extra_env: parseEnvLines(v.extra_env), github_com_token: v.github_com_token || undefined })),
  );
  const rv = runs.value;
  return (
    <>
      <Section id="projects" title={t("words.projects")} description={t("updates.projects_about")}>
        <div className="stack">
          <SettingSwitch checked={s.enabled} onSave={(on) => put({ enabled: on })}>
            {t("updates.offer")}
          </SettingSwitch>
          {s.enabled && !s.github_com_token_set && <div className="alert warn">{t("updates.no_github")}</div>}
          <Note>
            {t("form.using_them", { count: s.enabled_projects })} · {t("overview.updates_runs", { count: s.active_runs })}
          </Note>
        </div>
      </Section>
      <Section id="runs" title={t("updates.runs")} description={t("updates.runs_about")}>
        <form className="stack" onSubmit={runs.submit}>
          <ErrorBox error={runs.error} />
          <Field label={t("updates.image")} hint={t("updates.image_hint")}>
            <ImageInput value={rv.image} renovate onChange={(image) => runs.set({ ...rv, image })} />
          </Field>
          <Field label={t("form.runner_tags")} hint={t("form.runner_tags_hint")}>
            <input value={rv.tags} onChange={(e) => runs.set({ ...rv, tags: e.target.value })} />
          </Field>
          <div className="row wrap fields">
            <Field label={t("updates.at_once")}>
              <input type="number" min={1} max={100} value={rv.max_concurrent} onChange={(e) => runs.set({ ...rv, max_concurrent: Number(e.target.value) })} />
            </Field>
            <Minutes label={t("form.timeout")} secs={rv.timeout_secs} min={5} max={1440} onChange={(timeout_secs) => runs.set({ ...rv, timeout_secs })} />
          </div>
          <SaveRow dirty={runs.dirty} busy={runs.busy} saved={runs.saved} />
        </form>
      </Section>
      <Section
        id="image-pull"
        title={t("updates.pull")}
        description={t("updates.pull_use")}
      >
        <form className="stack" onSubmit={pull.submit}>
          <ErrorBox error={pull.error} />
          <Field label={t("words.username")}>
            <input value={pull.value.image_pull_username} autoComplete="off" onChange={(e) => pull.set({ ...pull.value, image_pull_username: e.target.value })} />
          </Field>
          <SecretField label={t("words.password")} hint={s.image_pull_password_set ? t("form.secret_set") : ""} whose="admin" value={pull.value.image_pull_password} onChange={(e) => pull.set({ ...pull.value, image_pull_password: e.target.value })} />
          <SaveRow dirty={pull.dirty} busy={pull.busy} saved={pull.saved}>
            {s.image_pull_password_set && (
              <button type="button" className="btn" disabled={pull.busy} onClick={() => pull.act(async () => pull.done(pullOf(await put({ image_pull_password: "" }))))}>
                {t("updates.remove_pull")}
              </button>
            )}
          </SaveRow>
        </form>
      </Section>
      <Section id="configuration" title={t("updates.config")} description={t("updates.config_about")}>
        <form className="stack" onSubmit={config.submit}>
          <ErrorBox error={config.error} />
          <Field label={t("updates.onboarding")} hint={t("updates.onboarding_hint")}>
            <textarea className="mono" rows={3} value={config.value.onboarding_config} onChange={(e) => config.set({ ...config.value, onboarding_config: e.target.value })} />
          </Field>
          <Field label={t("updates.env")} hint={t("updates.env_hint")}>
            <textarea className="mono" rows={3} value={config.value.extra_env} onChange={(e) => config.set({ ...config.value, extra_env: e.target.value })} />
          </Field>
          <SecretField label={t("updates.github")} hint={s.github_com_token_set ? t("form.secret_set") : t("updates.github_hint")} whose="admin" value={config.value.github_com_token} onChange={(e) => config.set({ ...config.value, github_com_token: e.target.value })} />
          <SaveRow dirty={config.dirty} busy={config.busy} saved={config.saved}>
            {s.github_com_token_set && (
              <button type="button" className="btn" disabled={config.busy} onClick={() => config.act(() => put({ github_com_token: "" }))}>
                {t("updates.remove_github")}
              </button>
            )}
          </SaveRow>
        </form>
      </Section>
      <HostRules
        base="/admin/renovate/host_rules"
        empty={t("updates.no_rules")}
        section={{ id: "registries", description: t("updates.rules_about") }}
      />
    </>
  );
}

// ------------------------------------------------------------------ security scanning


export function SecurityScanningAdmin() {
  const { t } = useTranslation("admin");
  const q = useQuery({ queryKey: ["admin-scanning"], queryFn: () => api.get<S["AdminScanning"]>("/admin/security/scanning") });
  return (
    <SettingsPage
      sub={t("scanning.about")}
     
    >
      <Q q={q}>{(a) => <ScanningSections a={a} />}</Q>
    </SettingsPage>
  );
}

function ScanningSections({ a }: { a: S["AdminScanning"] }) {
  const { t } = useTranslation("admin");
  const put = usePartSave<S["AdminScanning"]>(["admin-scanning"], "/admin/security/scanning", (r) => r.settings);
  const s = a.settings;
  const scannersOf = (c: S["SecurityScanningConfig"]) => ({
    sast_image: c.sast_image,
    secrets_image: c.secrets_image,
    trivy_image: c.trivy_image,
    tags: c.tags.join(", "),
    max_concurrent: c.max_concurrent,
    timeout_secs: c.timeout_secs,
  });
  const scanners = useSectionForm(scannersOf(s), async (v) => scannersOf((await put({ ...v, tags: splitTags(v.tags) })).settings));
  const sourcesOf = (c: S["SecurityScanningConfig"]) => ({ trivy_db_source: c.trivy_db_source, trivy_java_db_source: c.trivy_java_db_source, trivy_checks_source: c.trivy_checks_source });
  const sources = useSectionForm(sourcesOf(s), async (v) => sourcesOf((await put(v)).settings));
  const sv = scanners.value;
  const src = sources.value;
  return (
    <>
      <Section id="projects" title={t("words.projects")} description={t("scanning.projects_about")}>
        <div className="stack">
          <SettingSwitch checked={s.enabled} onSave={(on) => put({ enabled: on })}>
            {t("scanning.offer")}
          </SettingSwitch>
          <Note>
            {t("scanning.scanned", { count: a.projects })} · {t("scanning.running", { count: a.running })}
          </Note>
        </div>
      </Section>
      <Section id="scanners" title={t("scanning.scanners")} description={t("scanning.scanners_about")}>
        <form className="stack" onSubmit={scanners.submit}>
          <ErrorBox error={scanners.error} />
          <Field label={t("scanning.code")} hint={t("scanning.code_hint")}>
            <ImageInput value={sv.sast_image} onChange={(sast_image) => scanners.set({ ...sv, sast_image })} />
          </Field>
          <Field label={t("scanning.secrets")} hint={t("scanning.secrets_hint")}>
            <ImageInput value={sv.secrets_image} onChange={(secrets_image) => scanners.set({ ...sv, secrets_image })} />
          </Field>
          <Field label={t("scanning.trivy")} hint={t("scanning.trivy_hint")}>
            <ImageInput value={sv.trivy_image} onChange={(trivy_image) => scanners.set({ ...sv, trivy_image })} />
          </Field>
          <Field label={t("form.runner_tags")} hint={t("scanning.tags_hint")}>
            <input value={sv.tags} onChange={(e) => scanners.set({ ...sv, tags: e.target.value })} />
          </Field>
          <div className="row wrap fields">
            <Field label={t("scanning.at_once")}>
              <input type="number" min={1} max={50} value={sv.max_concurrent} onChange={(e) => scanners.set({ ...sv, max_concurrent: Number(e.target.value) })} />
            </Field>
            <Minutes label={t("form.timeout")} secs={sv.timeout_secs} min={1} max={1440} onChange={(timeout_secs) => scanners.set({ ...sv, timeout_secs })} />
          </div>
          <SaveRow dirty={scanners.dirty} busy={scanners.busy} saved={scanners.saved} />
        </form>
      </Section>
      <Section id="vulnerability-databases" title={t("scanning.dbs")} description={t("scanning.dbs_about")}>
        <div className="stack">
          <SettingSwitch checked={s.mirror_vulnerability_dbs} onSave={(on) => put({ mirror_vulnerability_dbs: on })}>
            {t("scanning.mirror")}
          </SettingSwitch>
          {/* its options, once it is on (kept and sent as they are while it is off) */}
          {s.mirror_vulnerability_dbs && (
            <>
              <Note>
                <Trans t={t} i18nKey="scanning.mirror_about" components={{ code: <code /> }} />
              </Note>
              <form className="stack" onSubmit={sources.submit}>
                <ErrorBox error={sources.error} />
                <Field label={t("scanning.db_source")}>
                  <input className="mono" value={src.trivy_db_source} onChange={(e) => sources.set({ ...src, trivy_db_source: e.target.value })} />
                </Field>
                <Field label={t("scanning.java_source")}>
                  <input className="mono" value={src.trivy_java_db_source} onChange={(e) => sources.set({ ...src, trivy_java_db_source: e.target.value })} />
                </Field>
                <Field label={t("scanning.checks_source")}>
                  <input className="mono" value={src.trivy_checks_source} onChange={(e) => sources.set({ ...src, trivy_checks_source: e.target.value })} />
                </Field>
                <SaveRow dirty={sources.dirty} busy={sources.busy} saved={sources.saved} />
              </form>
            </>
          )}
          {a.mirrors.length > 0 ? (
            <Card>
              <table className="table small">
                <thead>
                  <tr>
                    <th>{t("scanning.database")}</th>
                    <th>{t("scanning.from")}</th>
                    <th className="num">{t("words.size")}</th>
                    <th>{t("scanning.stored")}</th>
                  </tr>
                </thead>
                <tbody>
                  {a.mirrors.map((m) => (
                    <tr key={m.name}>
                      <td>
                        <code title={m.digest}>
                          {m.name}:{m.tag}
                        </code>
                      </td>
                      <td className="ellipsis">{m.origin === "file" ? t("scanning.a_file") : m.origin}</td>
                      <td className="num">{size(m.size)}</td>
                      <td>{ago(m.stored_at)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </Card>
          ) : (
            s.mirror_vulnerability_dbs && <EmptyRow>{t("scanning.no_database")}</EmptyRow>
          )}
        </div>
      </Section>
      <Section id="findings" title={t("scanning.findings")} description={t("scanning.findings_about")}>
        {a.exposed.length === 0 ? (
          <EmptyRow>{t("scanning.no_findings")}</EmptyRow>
        ) : (
          <Card>
            <table className="table small">
              <thead>
                <tr>
                  <th>{t("words.project")}</th>
                  <th className="num">{t("scanning.critical")}</th>
                  <th className="num">{t("scanning.high")}</th>
                </tr>
              </thead>
              <tbody>
                {a.exposed.map((x) => (
                  <tr key={x.project_id}>
                    <td>
                      <Link to={`/${x.full_path}/-/security`}>{x.full_path}</Link>
                    </td>
                    <td className="num">{x.critical}</td>
                    <td className="num">{x.high}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </Card>
        )}
      </Section>
    </>
  );
}

// ------------------------------------------------------------------ AI review



export function AiReviewAdmin() {
  const { t } = useTranslation("admin");
  const q = useQuery({ queryKey: ["admin-ai-review"], queryFn: () => api.get<S["AdminAiReviewStatus"]>("/admin/ai_review") });
  return (
    <SettingsPage
      sub={
        <Trans t={t} i18nKey="ai.about" components={{ code: <code /> }} />
      }
     
    >
      <Q q={q}>{(s) => <AiReviewSections s={s} />}</Q>
    </SettingsPage>
  );
}

function AiReviewSections({ s }: { s: S["AdminAiReviewStatus"] }) {
  const { t } = useTranslation("admin");
  const put = usePartSave<S["AdminAiReviewStatus"]>(["admin-ai-review"], "/admin/ai_review");
  const modelOf = (r: S["AdminAiReviewStatus"]) => ({ provider: r.provider, base_url: r.base_url, api_key: "", model: r.model, ca_pem: r.ca_pem ?? "" });
  const model = useSectionForm(modelOf(s), async (v) =>
    modelOf(await put({ provider: v.provider, base_url: v.base_url, model: v.model, ca_pem: v.ca_pem || null, api_key: v.api_key || undefined })),
  );
  const reviewsOf = (r: S["AdminAiReviewStatus"]) => ({ max_comments: r.max_comments, max_concurrent: r.max_concurrent, timeout_secs: r.timeout_secs });
  const reviews = useSectionForm(reviewsOf(s), async (v) => reviewsOf(await put(v)));
  const reviewerOf = (r: S["AdminAiReviewStatus"]) => ({ image: r.image ?? "", tags: r.tags.join(", "), options: envLines(r.options ?? {}), secrets: "" });
  const reviewer = useSectionForm(reviewerOf(s), async (v) =>
    reviewerOf(
      await put({
        image: v.image,
        tags: splitTags(v.tags),
        options: parseEnvLines(v.options),
        // all of them: what is typed replaces what is stored
        secret_options: v.secrets.trim() ? parseEnvLines(v.secrets) : undefined,
      }),
    ),
  );
  const mv = model.value;
  // the APIs the released reviewer image talks to (its `AI_REVIEW_PROVIDER`), their names whole in
  // the menu: the servers that speak them are in the field's hint
  const providers = [{ value: "openai", label: t("ai.openai") }];
  // listing the endpoint's models tests the endpoint and the key before saving
  const probe = useMutation({
    mutationFn: () => api.post<S["AdminAiReviewModels"]>("/admin/ai_review/models", { base_url: mv.base_url, api_key: mv.api_key || undefined, ca_pem: mv.ca_pem || null }),
    onSuccess: (r) => {
      if (!mv.model && r.models.length === 1) model.set({ ...mv, model: r.models[0] });
    },
  });
  const models = probe.data?.models;
  let host = "";
  try {
    host = mv.base_url ? new URL(mv.base_url).host : "";
  } catch {
    // not a URL yet
  }
  // the server turns it on only with an endpoint and a model saved
  const ready = s.base_url.trim() !== "" && s.model.trim() !== "";
  const secretNames = s.secret_option_names ?? [];
  const rv = reviewer.value;
  return (
    <>
      <Section id="projects" title={t("words.projects")} description={t("ai.projects_about")}>
        <div className="stack">
          <SettingSwitch checked={s.enabled} disabled={!s.enabled && !ready} onSave={(on) => put({ enabled: on })}>
            {t("ai.offer")}
          </SettingSwitch>
          <Note>
            {s.enabled || ready
              ? `${t("form.using_it", { count: s.enabled_projects })} · ${t("ai.going_on", { count: s.active_runs })}`
              : t("ai.not_ready")}
          </Note>
        </div>
      </Section>
      <Section
        id="model"
        title={t("ai.model")}
        description={
          host ? <Trans t={t} i18nKey="ai.sent_to" values={{ host }} components={{ strong: <strong /> }} /> : t("ai.sent_to_endpoint")
        }
      >
        <form className="stack" onSubmit={model.submit}>
          <ErrorBox error={model.error} />
          <Field label={t("ai.provider")} hint={t("ai.provider_hint")}>
            <Select
              value={mv.provider}
              onChange={(provider) => model.set({ ...mv, provider })}
              // one a reviewer image of your own knows, set before or in the config file: kept
              options={providers.some((p) => p.value === mv.provider) ? providers : [...providers, { value: mv.provider, label: mv.provider }]}
              label={t("ai.provider")}
            />
          </Field>
          <Field label={t("ai.endpoint")} hint={t("ai.endpoint_hint")}>
            <input className="mono" value={mv.base_url} placeholder="https://api.openai.com/v1" onChange={(e) => model.set({ ...mv, base_url: e.target.value })} />
          </Field>
          <SecretField label={t("ai.key")} hint={s.api_key_set ? t("ai.key_set") : t("ai.key_hint")} whose="admin" value={mv.api_key} onChange={(e) => model.set({ ...mv, api_key: e.target.value })} />
          <Field label={t("ai.model")}>
            {models?.length ? (
              <Combobox value={mv.model} onChange={(m) => model.set({ ...mv, model: m })} options={models.map((m) => ({ value: m, label: m }))} label={t("ai.model")} />
            ) : (
              <input className="mono" value={mv.model} placeholder="qwen2.5-coder:32b" onChange={(e) => model.set({ ...mv, model: e.target.value })} />
            )}
          </Field>
          <div className="row wrap" style={{ gap: 8, alignItems: "center" }}>
            <button type="button" className="btn" disabled={!mv.base_url.trim() || probe.isPending} onClick={() => probe.mutate()}>
              {probe.isPending ? t("ai.asking") : t("ai.fetch")}
            </button>
            <span className="muted small">{t("ai.fetch_hint")}</span>
          </div>
          <ErrorBox error={probe.error} />
          {models && (
            <div className={`alert ${models.length && (!mv.model || models.includes(mv.model)) ? "ok" : "warn"}`}>
              {!models.length
                ? t("ai.no_models")
                : !mv.model || models.includes(mv.model)
                  ? t("ai.models", { count: models.length })
                  : t("ai.not_listed", { model: mv.model })}
            </div>
          )}
          <Field label={t("ai.ca")} hint={t("ai.ca_hint")}>
            <textarea
              className="mono"
              rows={3}
              value={mv.ca_pem}
              placeholder="-----BEGIN CERTIFICATE-----" // not words: an example
              onChange={(e) => model.set({ ...mv, ca_pem: e.target.value })}
            />
          </Field>
          <SaveRow dirty={model.dirty} busy={model.busy} saved={model.saved}>
            {s.api_key_set && (
              <button type="button" className="btn" disabled={model.busy} onClick={() => model.act(() => put({ api_key: "" }))}>
                {t("ai.remove_key")}
              </button>
            )}
          </SaveRow>
        </form>
      </Section>
      <Section id="reviews" title={t("ai.reviews")} description={t("ai.reviews_about")}>
        <form className="stack" onSubmit={reviews.submit}>
          <ErrorBox error={reviews.error} />
          <div className="row wrap fields">
            <Field label={t("ai.comments")}>
              <input
                type="number"
                min={1}
                max={50}
                value={reviews.value.max_comments}
                onChange={(e) => reviews.set({ ...reviews.value, max_comments: Number(e.target.value) })}
              />
            </Field>
            <Field label={t("ai.at_once")}>
              <input
                type="number"
                min={1}
                max={50}
                value={reviews.value.max_concurrent}
                onChange={(e) => reviews.set({ ...reviews.value, max_concurrent: Number(e.target.value) })}
              />
            </Field>
            <Minutes label={t("form.timeout")} secs={reviews.value.timeout_secs} min={1} max={120} onChange={(timeout_secs) => reviews.set({ ...reviews.value, timeout_secs })} />
          </div>
          <SaveRow dirty={reviews.dirty} busy={reviews.busy} saved={reviews.saved} />
        </form>
      </Section>
      <Section id="reviewer" title={t("ai.reviewer")} description={t("ai.reviewer_about")}>
        <form className="stack" onSubmit={reviewer.submit}>
          <ErrorBox error={reviewer.error} />
          <Field label={t("ai.image")} hint={t("ai.image_hint")}>
            <ImageInput value={rv.image} placeholder={s.default_image} onChange={(image) => reviewer.set({ ...rv, image })} />
          </Field>
          <Field label={t("form.runner_tags")} hint={t("form.runner_tags_hint")}>
            <input value={rv.tags} onChange={(e) => reviewer.set({ ...rv, tags: e.target.value })} />
          </Field>
          <Field
            label={t("ai.options")}
            hint={
              <Trans
                t={t}
                i18nKey="ai.options_hint"
                components={{ a: <a href="https://github.com/forgust-dev/forgust/tree/main/crates/forgust-reviewer#variables" target="_blank" rel="noreferrer" /> }}
              />
            }
          >
            <textarea className="mono" rows={3} value={rv.options} placeholder="CONTEXT_TOKENS=32768" onChange={(e) => reviewer.set({ ...rv, options: e.target.value })} />
          </Field>
          <Field
            label={t("ai.secrets")}
            hint={secretNames.length ? t("ai.secrets_set", { names: secretNames.join(", ") }) : t("ai.secrets_hint")}
          >
            <textarea className="mono" rows={2} value={rv.secrets} autoComplete="off" placeholder="NAME=value" onChange={(e) => reviewer.set({ ...rv, secrets: e.target.value })} />
          </Field>
          <SaveRow dirty={reviewer.dirty} busy={reviewer.busy} saved={reviewer.saved}>
            {secretNames.length > 0 && (
              <button type="button" className="btn" disabled={reviewer.busy} onClick={() => reviewer.act(() => put({ secret_options: {} }))}>
                {t("ai.remove_secrets")}
              </button>
            )}
          </SaveRow>
        </form>
      </Section>
    </>
  );
}

// ------------------------------------------------------------------ the Smart View


export function SmartViewAdmin() {
  const { t } = useTranslation("admin");
  const q = useQuery({ queryKey: ["admin-smart-view"], queryFn: () => api.get<S["AdminSmartViewStatus"]>("/admin/smart_view") });
  return (
    <SettingsPage
      sub={
        <Trans t={t} i18nKey="smart_view.about" components={{ code: <code /> }} />
      }
     
    >
      <Q q={q}>{(s) => <SmartViewSections s={s} />}</Q>
    </SettingsPage>
  );
}

function SmartViewSections({ s }: { s: S["AdminSmartViewStatus"] }) {
  const { t } = useTranslation("admin");
  const put = usePartSave<S["AdminSmartViewStatus"]>(["admin-smart-view"], "/admin/smart_view", (r) => r.settings);
  const limitsOf = (c: S["AdminSmartView"]) => ({ timeout_secs: c.timeout_secs, memory_mb: c.memory_mb });
  const limits = useSectionForm(limitsOf(s.settings), async (v) => limitsOf((await put(v)).settings));
  const lv = limits.value;
  return (
    <>
      <Section id="projects" title={t("words.projects")} description={t("smart_view.projects_about")}>
        <div className="stack">
          <SettingSwitch checked={s.settings.enabled} onSave={(on) => put({ enabled: on })}>
            {t("smart_view.offer")}
          </SettingSwitch>
          <Note>{t("form.using_it", { count: s.enabled_projects })}</Note>
        </div>
      </Section>
      <Section id="limits" title={t("smart_view.limits")} description={t("smart_view.limits_about")}>
        <form className="stack" onSubmit={limits.submit}>
          <ErrorBox error={limits.error} />
          <div className="row wrap fields">
            <Minutes label={t("smart_view.time")} secs={lv.timeout_secs} min={1} max={120} onChange={(timeout_secs) => limits.set({ ...lv, timeout_secs })} />
            <Field label={t("smart_view.memory")} hint={t("smart_view.memory_hint")}>
              <input type="number" min={256} max={65536} value={lv.memory_mb} onChange={(e) => limits.set({ ...lv, memory_mb: Number(e.target.value) })} />
            </Field>
          </div>
          <SaveRow dirty={limits.dirty} busy={limits.busy} saved={limits.saved} />
        </form>
      </Section>
    </>
  );
}
