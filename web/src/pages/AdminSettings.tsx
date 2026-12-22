import { useRef, useState, type FormEvent, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import { useMutation, useQuery, useQueryClient, type QueryKey } from "@tanstack/react-query";
import { api, bytes, timeAgo, type S } from "../api/client";
import { useReferenceHint, useSession } from "../session";
import { Card, ErrorBox, Field, FieldGroup, ListHead, PasswordInput, Q, Section } from "../components/ui";
import { Combobox, Select } from "../components/controls";
import { DateTimeField } from "../components/DateField";
import { EmptyRow, SaveRow, SettingSwitch, useHashSection, useSaved } from "../components/settings";
import { useProviders } from "../prefetch";
import { HostRules } from "../components/HostRules";
import { span } from "../components/charts";
import { adminPage } from "./adminPages";
import { RunnersPanel } from "./project/ci/Runners";

// The admin area's pages of settings, laid out as a project's (web/CLAUDE.md, Settings): a
// line on what the page is, then sections, each a title and a sentence with its settings
// beside them. A switch saves as it is flipped; a form of several fields has its Save.

/** The admin area's pages laid out as settings (the runners too): they bring their own head (Admin.tsx). */
export const ADMIN_SETTINGS_PAGES: ReadonlySet<string> = new Set(["settings", "runners", "dependency-updates", "security-scanning", "ai-review", "smart-view", "secret-storage"]);

/** A page of settings: its head (the menu names it; the line under it says what it is), and
 *  `#id` brings a section into view (the palette leads to one). */
export function SettingsPage({ sub, children }: { sub: ReactNode; children: ReactNode }) {
  const { pathname } = useLocation();
  useHashSection();
  return (
    <div className="stack settings-page">
      <ListHead title={adminPage(pathname)?.label ?? "Administration"} sub={sub} />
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

/** "1 project", "3 projects". */
const count = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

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

/** A note under a switch. */
const Note = ({ children }: { children: ReactNode }) => (
  <p className="small muted" style={{ margin: 0 }}>
    {children}
  </p>
);

// ------------------------------------------------------------------ the instance


export function InstanceSettings() {
  const q = useQuery({ queryKey: ["admin-settings"], queryFn: () => api.get<S["InstanceSettings"]>("/admin/settings") });
  return (
    <SettingsPage sub="Who can join, what a new project starts with, how long people stay signed in, AI assistants, new releases and the banner on every page.">
      <Q q={q}>{(s) => <InstanceSections s={s} />}</Q>
    </SettingsPage>
  );
}

function InstanceSections({ s }: { s: S["InstanceSettings"] }) {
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
  return (
    <>
      <Section id="sign-in" title="Sign-in" description="How people sign in: with a password or a passkey, or through your sign-in providers alone.">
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
              title: "Turn off password and passkey sign-in?",
              body: `People sign in through ${providers.data?.map((p) => p.display_name).join(" or ") || "a provider"} alone, with their second factor. Passwords stop working, on the web and over git (access tokens keep working), and so do sign-up and reset links. Whoever has no linked provider cannot sign in until an administrator links one. forgust admin local-sign-in on turns it back on.`,
              action: "Turn off",
            }}
          >
            Sign in with a password or a passkey
          </SettingSwitch>
          <Note>
            {!providers.data?.length
              ? "Off needs a sign-in provider, configured in forgust.toml."
              : s.local_sign_in
                ? "Off needs an administrator who signs in through a provider: link it under Your settings > Password & 2FA."
                : "Off: on the server, forgust admin local-sign-in on turns it back on, should the provider fail."}
          </Note>
        </div>
      </Section>
      <Section id="sign-up" title="Sign-up" description="Whether anyone can make an account here, and whether the addresses people add need confirming.">
        <div className="stack">
          {s.local_sign_in ? (
            <SettingSwitch checked={s.signup_enabled} onSave={(on) => put({ signup_enabled: on })}>
              Allow anyone to sign up
            </SettingSwitch>
          ) : (
            <Note>Nobody signs up while password sign-in is off: people come in through your providers.</Note>
          )}
          {/* it works only without email and with sign-up closed: greyed otherwise, the line saying why */}
          <SettingSwitch checked={s.auto_confirm_emails} onSave={(on) => put({ auto_confirm_emails: on })} disabled={emailEnabled || (s.signup_enabled && s.local_sign_in)}>
            Trust the email addresses people add
          </SettingSwitch>
          <Note>
            {emailEnabled
              ? "Only while this instance sends no email: now, a link confirms each address."
              : s.signup_enabled && s.local_sign_in
                ? "Only while sign-up is closed: anyone could add an address and have it trusted."
                : "They are confirmed at once, with no administrator: only while sign-up is closed, and for people whose own address is confirmed."}
          </Note>
        </div>
      </Section>
      <Section id="projects" title="Projects" description="Where people can make projects, and the branch a new one starts with.">
        <div className="stack">
          <SettingSwitch checked={s.allow_personal_projects} onSave={(on) => put({ allow_personal_projects: on })}>
            Allow personal projects
          </SettingSwitch>
          <form className="stack" onSubmit={branch.submit}>
            <ErrorBox error={branch.error} />
            <Field label="Default branch name for new projects">
              <input value={branch.value.default_branch_name} onChange={(e) => branch.set({ default_branch_name: e.target.value })} />
            </Field>
            <SaveRow dirty={branch.dirty} busy={branch.busy} saved={branch.saved} />
          </form>
        </div>
      </Section>
      <Section
        id="sessions"
        title="Sessions"
        description="How long a browser stays signed in. A shorter time applies at once to the sessions already open; people see theirs in their settings."
      >
        <form className="stack" onSubmit={sessions.submit}>
          <ErrorBox error={sessions.error} />
          <div className="row wrap fields">
            <Field label="Idle timeout (minutes)" hint={`Signed out after this long unused; 0: never.${sessions.value.session_idle_timeout_minutes > 0 ? ` ${span(sessions.value.session_idle_timeout_minutes * 60)}.` : ""}`}>
              <input
                type="number"
                min={0}
                max={43200}
                value={sessions.value.session_idle_timeout_minutes}
                onChange={(e) => sessions.set({ ...sessions.value, session_idle_timeout_minutes: Number(e.target.value) })}
              />
            </Field>
            <Field label="Maximum lifetime (hours)" hint={`From sign-in, however active. ${span(sessions.value.session_max_lifetime_hours * 3600)}.`}>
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
        title="MCP server"
        description={
          <>
            AI assistants connect to <code>/api/v4/mcp</code>, with a token or by signing in.
          </>
        }
      >
        <div className="stack">
          <SettingSwitch checked={s.mcp_enabled} onSave={(on) => put({ mcp_enabled: on })}>
            Let AI assistants connect
          </SettingSwitch>
          {/* an option of the server: shown once it is on, kept as it is while off */}
          {s.mcp_enabled && (
            <>
              <SettingSwitch checked={s.mcp_code_mode} onSave={(on) => put({ mcp_code_mode: on })}>
                Code mode
              </SettingSwitch>
              <Note>
                Assistants find endpoints with <code>search_api</code> and run scripts that call the API with <code>execute_api</code>, in a sandbox on this server
                (<code>/api/v4/mcp?tools=code</code> lists only those two). Clients signed in with OAuth read through the API and, once allowed to, change issues, merge
                requests, commits, pipelines and releases, never settings, members or credentials; one connected before code mode connects again to get it.
              </Note>
              <form className="stack" onSubmit={history.submit}>
                <ErrorBox error={history.error} />
                <Field label="Calls kept per assistant" hint="Each person sees their assistants' calls in their settings, for 7 days at most: 10 to 100,000.">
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
      <Section id="releases" title="Releases" description="Who sees the release this server runs, and whether it asks GitHub for the latest every 6 hours, to tell administrators.">
        <div className="stack">
          <SettingSwitch checked={s.show_version_signed_out} onSave={(on) => put({ show_version_signed_out: on })}>
            Show the version to people who are not signed in
          </SettingSwitch>
          <Note>On the sign-in pages and through the API. Whoever is signed in sees it either way.</Note>
          <SettingSwitch
            checked={s.update_check_enabled}
            onSave={async (on) => {
              await put({ update_check_enabled: on });
              qc.invalidateQueries({ queryKey: ["admin-update"] });
              // turned on, the check runs in the background: ask again once it has answered
              if (on) setTimeout(() => qc.invalidateQueries({ queryKey: ["admin-update"] }), 5000);
            }}
          >
            Check for new releases
          </SettingSwitch>
        </div>
      </Section>
      <Section
        id="install-card"
        title="Install card"
        description="The Overview of a public project shows the commands that install its packages, each once crates.io, npm or PyPI says the package is the project's. The server sends them the names public projects declare."
      >
        <SettingSwitch checked={s.install_card_enabled} onSave={(on) => put({ install_card_enabled: on })}>
          Ask the package registries
        </SettingSwitch>
      </Section>
      <BannerSection />
    </>
  );
}

const BANNER_TONES = [
  { value: "info", label: "Information" },
  { value: "warn", label: "Warning" },
];

/** `until` as its field shows it: local time, to the minute. */
const localTime = (d?: string | null) => (d ? new Date(new Date(d).getTime() - new Date().getTimezoneOffset() * 60000).toISOString().slice(0, 16) : "");

/** The banner every page shows. */
function BannerSection() {
  const q = useQuery({ queryKey: ["admin-banner"], queryFn: () => api.get<S["Banner"]>("/admin/banner") });
  return (
    <Section id="banner" title="Banner" description="One line of plain text on every page, signed out too.">
      <Q q={q}>{(b) => <BannerForm initial={b} />}</Q>
    </Section>
  );
}

function BannerForm({ initial }: { initial: S["Banner"] }) {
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
      <Field label="Message" hint="Empty: no banner.">
        <input value={v.text} maxLength={500} onChange={(e) => form.set({ ...v, text: e.target.value })} placeholder="e.g. Maintenance on Saturday 10:00–11:00 UTC" />
      </Field>
      <div className="grid2">
        <Field label="Tone">
          <Select value={v.tone} onChange={(tone) => form.set({ ...v, tone })} options={BANNER_TONES} label="Tone" />
        </Field>
        <FieldGroup label="Until" hint="Empty: until you remove it.">
          <DateTimeField value={v.until} onChange={(until) => form.set({ ...v, until })} />
        </FieldGroup>
      </div>
      <SaveRow dirty={form.dirty} busy={form.busy} saved={form.saved}>
        {initial.text && (
          <button type="button" className="btn" disabled={form.busy} onClick={() => form.act(async () => form.done(await send({ ...v, text: "", until: "" })))}>
            Remove the banner
          </button>
        )}
      </SaveRow>
    </form>
  );
}

// ------------------------------------------------------------------ runners

/** The instance's runners, with the line the other pages of Automation have. */
export function RunnersAdmin() {
  return (
    <SettingsPage sub="Forgust runners, each registered with the token Add a runner gives. The instance's own jobs run on them: dependency updates, security scans, SBOMs and AI reviews.">
      <RunnersPanel instance title="Instance runners" list="/admin/runners" create="/admin/runners" note="Shared runners: every project can use them unless it turns them off in its CI/CD settings." />
    </SettingsPage>
  );
}

// ------------------------------------------------------------------ dependency updates


export function DependencyUpdatesAdmin() {
  const q = useQuery({ queryKey: ["admin-renovate"], queryFn: () => api.get<S["AdminRenovateStatus"]>("/admin/renovate") });
  return (
    <SettingsPage
      sub={
        <>
          Renovate, run on the instance&apos;s Forgust runners for the projects that turn it on. These settings apply over the config file&apos;s <code>[renovate]</code>.
        </>
      }
     
    >
      <Q q={q}>{(s) => <DependencyUpdatesSections s={s} />}</Q>
    </SettingsPage>
  );
}

function DependencyUpdatesSections({ s }: { s: S["AdminRenovateStatus"] }) {
  const reference = useReferenceHint("admin");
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
      <Section id="projects" title="Projects" description="Projects turn dependency updates on in their settings; Renovate then opens merge requests as a bot of each one.">
        <div className="stack">
          <SettingSwitch checked={s.enabled} onSave={(on) => put({ enabled: on })}>
            Offer dependency updates to projects
          </SettingSwitch>
          <Note>
            {count(s.enabled_projects, "project uses", "projects use")} them · {count(s.active_runs, "run", "runs")} going on
          </Note>
        </div>
      </Section>
      <Section id="runs" title="Runs" description="The image Renovate runs in, the runners that take it, how many run at once and for how long.">
        <form className="stack" onSubmit={runs.submit}>
          <ErrorBox error={runs.error} />
          <Field label="Renovate image" hint="The version CI tests against is the default">
            <input className="mono" value={rv.image} onChange={(e) => runs.set({ ...rv, image: e.target.value })} />
          </Field>
          <Field label="Runner tags" hint="Comma-separated; the instance's Forgust runners only">
            <input value={rv.tags} onChange={(e) => runs.set({ ...rv, tags: e.target.value })} />
          </Field>
          <div className="row wrap fields">
            <Field label="Runs at once">
              <input type="number" min={1} max={100} value={rv.max_concurrent} onChange={(e) => runs.set({ ...rv, max_concurrent: Number(e.target.value) })} />
            </Field>
            <Minutes label="Timeout (minutes)" secs={rv.timeout_secs} min={5} max={1440} onChange={(timeout_secs) => runs.set({ ...rv, timeout_secs })} />
          </div>
          <SaveRow dirty={runs.dirty} busy={runs.busy} saved={runs.saved} />
        </form>
      </Section>
      <Section
        id="image-pull"
        title="Image pull credentials"
        description="When Renovate's image is in a private registry or a mirror: given to the runner (DOCKER_AUTH_CONFIG), masked."
      >
        <form className="stack" onSubmit={pull.submit}>
          <ErrorBox error={pull.error} />
          <Field label="Username">
            <input value={pull.value.image_pull_username} autoComplete="off" onChange={(e) => pull.set({ ...pull.value, image_pull_username: e.target.value })} />
          </Field>
          <Field label="Password" hint={`${s.image_pull_password_set ? "Set. Type a new one to replace it." : ""}${reference}`.trim() || undefined}>
            <PasswordInput value={pull.value.image_pull_password} autoComplete="new-password" onChange={(e) => pull.set({ ...pull.value, image_pull_password: e.target.value })} />
          </Field>
          <SaveRow dirty={pull.dirty} busy={pull.busy} saved={pull.saved}>
            {s.image_pull_password_set && (
              <button type="button" className="btn" disabled={pull.busy} onClick={() => pull.act(async () => pull.done(pullOf(await put({ image_pull_password: "" }))))}>
                Remove the credentials
              </button>
            )}
          </SaveRow>
        </form>
      </Section>
      <Section id="configuration" title="Configuration" description="What the onboarding merge request proposes, and what every run is given.">
        <form className="stack" onSubmit={config.submit}>
          <ErrorBox error={config.error} />
          <Field label="Onboarding config" hint='JSON the onboarding merge request proposes, e.g. {"extends": ["config:recommended"]}'>
            <textarea className="mono" rows={3} value={config.value.onboarding_config} onChange={(e) => config.set({ ...config.value, onboarding_config: e.target.value })} />
          </Field>
          <Field label="More variables" hint="One NAME=value per line, given to every run and shown in its job: no secrets">
            <textarea className="mono" rows={3} value={config.value.extra_env} onChange={(e) => config.set({ ...config.value, extra_env: e.target.value })} />
          </Field>
          <Field label="github.com token" hint={`${s.github_com_token_set ? "Set. Type a new one to replace it." : "For changelogs. Use a token with no scopes: every run has it."}${reference}`}>
            <PasswordInput value={config.value.github_com_token} autoComplete="new-password" onChange={(e) => config.set({ ...config.value, github_com_token: e.target.value })} />
          </Field>
          <SaveRow dirty={config.dirty} busy={config.busy} saved={config.saved}>
            {s.github_com_token_set && (
              <button type="button" className="btn" disabled={config.busy} onClick={() => config.act(() => put({ github_com_token: "" }))}>
                Remove the github.com token
              </button>
            )}
          </SaveRow>
        </form>
      </Section>
      <HostRules
        base="/admin/renovate/host_rules"
        empty="None. This instance's container registry needs none."
        section={{ id: "registries", description: "Credentials every project's runs use for a host; a project's own win for the same host." }}
      />
    </>
  );
}

// ------------------------------------------------------------------ security scanning


export function SecurityScanningAdmin() {
  const q = useQuery({ queryKey: ["admin-scanning"], queryFn: () => api.get<S["AdminScanning"]>("/admin/security/scanning") });
  return (
    <SettingsPage
      sub="Built-in scanners for code, secrets, dependencies, infrastructure files and container images, run on the instance's Forgust runners only, without projects' CI/CD variables."
     
    >
      <Q q={q}>{(a) => <ScanningSections a={a} />}</Q>
    </SettingsPage>
  );
}

function ScanningSections({ a }: { a: S["AdminScanning"] }) {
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
      <Section id="projects" title="Projects" description="Projects turn security scanning on in their settings; findings show in their Security tab.">
        <div className="stack">
          <SettingSwitch checked={s.enabled} onSave={(on) => put({ enabled: on })}>
            Offer security scanning to projects
          </SettingSwitch>
          <Note>
            {count(a.projects, "project", "projects")} scanned · {count(a.running, "scan", "scans")} running
          </Note>
        </div>
      </Section>
      <Section id="scanners" title="Scanners" description="The scanners' images, the runners that take them, how many scans run at once and for how long.">
        <form className="stack" onSubmit={scanners.submit}>
          <ErrorBox error={scanners.error} />
          <Field label="Code scanner image" hint="GitLab's Semgrep-based analyzer (MIT)">
            <input className="mono" value={sv.sast_image} onChange={(e) => scanners.set({ ...sv, sast_image: e.target.value })} />
          </Field>
          <Field label="Secrets scanner image" hint="GitLab's secrets analyzer (MIT, gitleaks inside)">
            <input className="mono" value={sv.secrets_image} onChange={(e) => scanners.set({ ...sv, secrets_image: e.target.value })} />
          </Field>
          <Field label="Trivy image" hint="Dependencies, containers and infrastructure files (Apache-2.0)">
            <input className="mono" value={sv.trivy_image} onChange={(e) => scanners.set({ ...sv, trivy_image: e.target.value })} />
          </Field>
          <Field label="Runner tags" hint="Comma-separated; empty: Forgust runners that take untagged jobs">
            <input value={sv.tags} onChange={(e) => scanners.set({ ...sv, tags: e.target.value })} />
          </Field>
          <div className="row wrap fields">
            <Field label="Scans at once">
              <input type="number" min={1} max={50} value={sv.max_concurrent} onChange={(e) => scanners.set({ ...sv, max_concurrent: Number(e.target.value) })} />
            </Field>
            <Minutes label="Timeout (minutes)" secs={sv.timeout_secs} min={1} max={1440} onChange={(timeout_secs) => scanners.set({ ...sv, timeout_secs })} />
          </div>
          <SaveRow dirty={scanners.dirty} busy={scanners.busy} saved={scanners.saved} />
        </form>
      </Section>
      <Section id="vulnerability-databases" title="Vulnerability databases" description="Trivy's databases, kept on this server: scans then need no access to ghcr.io.">
        <div className="stack">
          <SettingSwitch checked={s.mirror_vulnerability_dbs} onSave={(on) => put({ mirror_vulnerability_dbs: on })}>
            Keep Trivy&apos;s databases on this server, and scan with them
          </SettingSwitch>
          {/* its options, once it is on (kept and sent as they are while it is off) */}
          {s.mirror_vulnerability_dbs && (
            <>
              <Note>
                Copied from these sources every 6 hours (Admin &gt; Jobs runs it now), or imported from files with <code>forgust admin import-vulnerability-db</code>{" "}
                where the server cannot reach them.
              </Note>
              <form className="stack" onSubmit={sources.submit}>
                <ErrorBox error={sources.error} />
                <Field label="Vulnerability database source">
                  <input className="mono" value={src.trivy_db_source} onChange={(e) => sources.set({ ...src, trivy_db_source: e.target.value })} />
                </Field>
                <Field label="Java index source">
                  <input className="mono" value={src.trivy_java_db_source} onChange={(e) => sources.set({ ...src, trivy_java_db_source: e.target.value })} />
                </Field>
                <Field label="Infrastructure checks source">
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
                    <th>Database on this server</th>
                    <th>From</th>
                    <th className="num">Size</th>
                    <th>Stored</th>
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
                      <td className="ellipsis">{m.origin === "file" ? "a file" : m.origin}</td>
                      <td className="num">{bytes(m.size)}</td>
                      <td>{timeAgo(m.stored_at)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </Card>
          ) : (
            s.mirror_vulnerability_dbs && <EmptyRow>No database on this server yet.</EmptyRow>
          )}
        </div>
      </Section>
      <Section id="findings" title="Critical or high findings" description="The projects with open ones, to look at first.">
        {a.exposed.length === 0 ? (
          <EmptyRow>None.</EmptyRow>
        ) : (
          <Card>
            <table className="table small">
              <thead>
                <tr>
                  <th>Project</th>
                  <th className="num">Critical</th>
                  <th className="num">High</th>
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


/** The APIs the released reviewer image talks to (its `AI_REVIEW_PROVIDER`). */
// its name whole in the menu: the servers that speak its API are in the field's hint
const AI_PROVIDERS = [{ value: "openai", label: "OpenAI-compatible API" }];

export function AiReviewAdmin() {
  const q = useQuery({ queryKey: ["admin-ai-review"], queryFn: () => api.get<S["AdminAiReviewStatus"]>("/admin/ai_review") });
  return (
    <SettingsPage
      sub={
        <>
          A model reviews a merge request when someone who can push asks; a bot of the project posts its comments and never approves. These settings apply over the
          config file&apos;s <code>[ai_review]</code>.
        </>
      }
     
    >
      <Q q={q}>{(s) => <AiReviewSections s={s} />}</Q>
    </SettingsPage>
  );
}

function AiReviewSections({ s }: { s: S["AdminAiReviewStatus"] }) {
  const reference = useReferenceHint("admin");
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
      <Section id="projects" title="Projects" description="Projects turn AI review on in their settings; reviews run on the instance's Forgust runners.">
        <div className="stack">
          <SettingSwitch checked={s.enabled} disabled={!s.enabled && !ready} onSave={(on) => put({ enabled: on })}>
            Offer AI review to projects
          </SettingSwitch>
          <Note>
            {s.enabled || ready
              ? `${count(s.enabled_projects, "project uses", "projects use")} it · ${count(s.active_runs, "review", "reviews")} going on`
              : "Save an endpoint and a model first, under Model."}
          </Note>
        </div>
      </Section>
      <Section
        id="model"
        title="Model"
        description={
          <>
            Every reviewed merge request&apos;s changes are sent to {host ? <strong>{host}</strong> : "this endpoint"}: use one you trust with this code.
          </>
        }
      >
        <form className="stack" onSubmit={model.submit}>
          <ErrorBox error={model.error} />
          <Field label="Provider" hint="OpenAI, Ollama, vLLM, llama.cpp, LiteLLM and the other servers that speak OpenAI's API">
            <Select
              value={mv.provider}
              onChange={(provider) => model.set({ ...mv, provider })}
              // one a reviewer image of your own knows, set before or in the config file: kept
              options={AI_PROVIDERS.some((p) => p.value === mv.provider) ? AI_PROVIDERS : [...AI_PROVIDERS, { value: mv.provider, label: mv.provider }]}
              label="Provider"
            />
          </Field>
          <Field label="Endpoint" hint="The API's base, reached from the runners: https://api.openai.com/v1, http://vllm:8000/v1">
            <input className="mono" value={mv.base_url} placeholder="https://api.openai.com/v1" onChange={(e) => model.set({ ...mv, base_url: e.target.value })} />
          </Field>
          <Field label="API key" hint={`${s.api_key_set ? "Set. Type a new one to replace it." : "Sent as a bearer token, masked in the job; none for a local model."}${reference}`}>
            <PasswordInput value={mv.api_key} autoComplete="new-password" onChange={(e) => model.set({ ...mv, api_key: e.target.value })} />
          </Field>
          <Field label="Model">
            {models?.length ? (
              <Combobox value={mv.model} onChange={(m) => model.set({ ...mv, model: m })} options={models.map((m) => ({ value: m, label: m }))} label="Model" />
            ) : (
              <input className="mono" value={mv.model} placeholder="qwen2.5-coder:32b" onChange={(e) => model.set({ ...mv, model: e.target.value })} />
            )}
          </Field>
          <div className="row wrap" style={{ gap: 8, alignItems: "center" }}>
            <button type="button" className="btn" disabled={!mv.base_url.trim() || probe.isPending} onClick={() => probe.mutate()}>
              {probe.isPending ? "Asking the endpoint…" : "Fetch models"}
            </button>
            <span className="muted small">Asks the endpoint for its models with the key above (or the saved one): a test of both. Asked from the server, not the runners.</span>
          </div>
          <ErrorBox error={probe.error} />
          {models && (
            <div className={`alert ${models.length && (!mv.model || models.includes(mv.model)) ? "ok" : "warn"}`}>
              {!models.length
                ? "The endpoint answered, with no models."
                : !mv.model || models.includes(mv.model)
                  ? `The endpoint answered: ${count(models.length, "model", "models")}.`
                  : `The endpoint answered, but does not list ${mv.model}.`}
            </div>
          )}
          <Field label="Certificate authority" hint="PEM, when the endpoint's certificate comes from an in-house CA">
            <textarea className="mono" rows={3} value={mv.ca_pem} placeholder="-----BEGIN CERTIFICATE-----" onChange={(e) => model.set({ ...mv, ca_pem: e.target.value })} />
          </Field>
          <SaveRow dirty={model.dirty} busy={model.busy} saved={model.saved}>
            {s.api_key_set && (
              <button type="button" className="btn" disabled={model.busy} onClick={() => model.act(() => put({ api_key: "" }))}>
                Remove the API key
              </button>
            )}
          </SaveRow>
        </form>
      </Section>
      <Section id="reviews" title="Reviews" description="How many comments a review posts, how many reviews run at once and for how long.">
        <form className="stack" onSubmit={reviews.submit}>
          <ErrorBox error={reviews.error} />
          <div className="row wrap fields">
            <Field label="Comments per review">
              <input
                type="number"
                min={1}
                max={50}
                value={reviews.value.max_comments}
                onChange={(e) => reviews.set({ ...reviews.value, max_comments: Number(e.target.value) })}
              />
            </Field>
            <Field label="Reviews at once">
              <input
                type="number"
                min={1}
                max={50}
                value={reviews.value.max_concurrent}
                onChange={(e) => reviews.set({ ...reviews.value, max_concurrent: Number(e.target.value) })}
              />
            </Field>
            <Minutes label="Timeout (minutes)" secs={reviews.value.timeout_secs} min={1} max={120} onChange={(timeout_secs) => reviews.set({ ...reviews.value, timeout_secs })} />
          </div>
          <SaveRow dirty={reviews.dirty} busy={reviews.busy} saved={reviews.saved} />
        </form>
      </Section>
      <Section id="reviewer" title="Reviewer" description="The image a review runs in, the runners that take it, and the options it is given.">
        <form className="stack" onSubmit={reviewer.submit}>
          <ErrorBox error={reviewer.error} />
          <Field label="Reviewer image" hint="Empty: the one released with this server, which follows each upgrade. Or an image of your own that runs forgust-review with the same contract">
            <input className="mono" value={rv.image} placeholder={s.default_image} onChange={(e) => reviewer.set({ ...rv, image: e.target.value })} />
          </Field>
          <Field label="Runner tags" hint="Comma-separated; the instance's Forgust runners only">
            <input value={rv.tags} onChange={(e) => reviewer.set({ ...rv, tags: e.target.value })} />
          </Field>
          <Field
            label="Reviewer options"
            hint={
              <>
                One NAME=value per line, given to the job as AI_REVIEW_NAME and shown in its variables: no secrets. For example CONTEXT_TOKENS (the model&apos;s
                context, in tokens) or TEMPERATURE; the{" "}
                <a href="https://github.com/forgust-dev/forgust/tree/main/crates/forgust-reviewer#variables" target="_blank" rel="noreferrer">
                  reviewer&apos;s README
                </a>{" "}
                lists them.
              </>
            }
          >
            <textarea className="mono" rows={3} value={rv.options} placeholder="CONTEXT_TOKENS=32768" onChange={(e) => reviewer.set({ ...rv, options: e.target.value })} />
          </Field>
          <Field
            label="Secret options"
            hint={secretNames.length ? `Set: ${secretNames.join(", ")}. Typing replaces all of them.` : "Like the options, masked in the job: a second key, cloud credentials"}
          >
            <textarea className="mono" rows={2} value={rv.secrets} autoComplete="off" placeholder="NAME=value" onChange={(e) => reviewer.set({ ...rv, secrets: e.target.value })} />
          </Field>
          <SaveRow dirty={reviewer.dirty} busy={reviewer.busy} saved={reviewer.saved}>
            {secretNames.length > 0 && (
              <button type="button" className="btn" disabled={reviewer.busy} onClick={() => reviewer.act(() => put({ secret_options: {} }))}>
                Remove the secret options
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
  const q = useQuery({ queryKey: ["admin-smart-view"], queryFn: () => api.get<S["AdminSmartViewStatus"]>("/admin/smart_view") });
  return (
    <SettingsPage
      sub={
        <>
          The latest map of each project&apos;s default branch and open merge requests, made by the server itself, one commit at a time; nothing leaves the instance. These
          settings apply over the config file&apos;s <code>[smart_view]</code>.
        </>
      }
     
    >
      <Q q={q}>{(s) => <SmartViewSections s={s} />}</Q>
    </SettingsPage>
  );
}

function SmartViewSections({ s }: { s: S["AdminSmartViewStatus"] }) {
  const put = usePartSave<S["AdminSmartViewStatus"]>(["admin-smart-view"], "/admin/smart_view", (r) => r.settings);
  const limitsOf = (c: S["AdminSmartView"]) => ({ timeout_secs: c.timeout_secs, memory_mb: c.memory_mb });
  const limits = useSectionForm(limitsOf(s.settings), async (v) => limitsOf((await put(v)).settings));
  const lv = limits.value;
  return (
    <>
      <Section id="projects" title="Projects" description="Projects turn the Smart View on in their settings; each new commit is then mapped.">
        <div className="stack">
          <SettingSwitch checked={s.settings.enabled} onSave={(on) => put({ enabled: on })}>
            Offer the Smart View to projects
          </SettingSwitch>
          <Note>{count(s.enabled_projects, "project uses", "projects use")} it</Note>
        </div>
      </Section>
      <Section id="limits" title="Limits" description="Each commit is mapped in a process of its own, stopped past these: a repository can't take the server's time or memory.">
        <form className="stack" onSubmit={limits.submit}>
          <ErrorBox error={limits.error} />
          <div className="row wrap fields">
            <Minutes label="Time (minutes)" secs={lv.timeout_secs} min={1} max={120} onChange={(timeout_secs) => limits.set({ ...lv, timeout_secs })} />
            <Field label="Memory (MiB)" hint="256 to 65536">
              <input type="number" min={256} max={65536} value={lv.memory_mb} onChange={(e) => limits.set({ ...lv, memory_mb: Number(e.target.value) })} />
            </Field>
          </div>
          <SaveRow dirty={limits.dirty} busy={limits.busy} saved={limits.saved} />
        </form>
      </Section>
    </>
  );
}
