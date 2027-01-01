import { Fragment, useEffect, useRef, useState, type ChangeEvent, type ComponentType, type FormEvent } from "react";
import { Navigate, useLocation, useNavigate } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { useMutation, useQuery, useQueryClient } from "../../api/query";
import { CheckCircle2, CircleX, Loader2, Trash2 } from "lucide-react";
import { api, type S } from "../../api/client";
import { ago, moment, size } from "../../words";
import { AS_TYPED, Badge, Section, ErrorBox, Field, FieldGroup, Q, VisibilitySelect, ListHead, NotFound, Tile, QuotaBar, StorageKinds, useFormRun } from "../../components/ui";
import { SecretField } from "../../components/SecretField";
import { AvatarUpload } from "../../components/AvatarUpload";
import { Segmented, Select } from "../../components/controls";
import { MachineAccess } from "../../components/MachineAccess";
import { ApprovalRules, Webhooks } from "../../components/Webhooks";
import type { Ctx } from "./Project";
import { HostRules } from "../../components/HostRules";
import { useBranches } from "./Code";
import { immutableReleasesQuery } from "./immutableReleases";
import { fetchers } from "../../prefetch";
import { PlaceField } from "../../components/Members";
import { useSession } from "../../session";
import { StatusBadge } from "./ci/Status";
import { useConfirm, usePrompt } from "../../shell/dialog";
import { settingsItems } from "../../shell/navItems";
import { MenuPage, useMenuPage } from "../../shell/Phone";
import { movedTo, settingsPage, settingsPath, settingsTitle, SETTINGS_SECTIONS, type SettingsSlug } from "./settingsPages";
import { EmptyRow, ListSection, SaveRow, SettingSwitch, useSaved, useHashSection } from "../../components/settings";
import { FormActions, useJustAdded } from "../../components/FormDialog";
import { saveCiSettings, useCiSettings } from "./ciSettings";
import { chunk } from "../../lazy";
import { withWords } from "../../i18n";
const ci = chunk(withWords(["ci"], () => import("./ci/Settings")));
const CiSettings = ci.page((m) => m.CiSettings);

/** The code of a settings page that has its own, asked for before it renders (Project's `sectionCode`). */
export const settingsCode = (page: string): Promise<unknown> | undefined => (page === "ci_cd" ? ci.preload() : undefined);

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "settings");

/** Who may push or merge to a protected branch, or create a protected tag. */
const protectLevels = () => (["no_one", "developer", "maintainer"] as const).map((value) => ({ value, label: say(`protect.levels.${value}`) }));

/** Who a protection lets do something, in words: "Maintainers can push". */
const whoCan = (what: "push" | "then_merge" | "push_and_merge" | "create_tags", level: string) =>
  say(`protect.${what}.${level as "owner"}`, { defaultValue: say(`protect.${what}.any`, { level }) });

/** Each settings page, by its slug in `settingsPages.ts` (a page missing here does not compile). */
const PAGES: Record<SettingsSlug, ComponentType<{ ctx: Ctx }>> = {
  "": GeneralSettings,
  repository: RepositorySettings,
  merge_requests: MergeRequestSettings,
  ci_cd: CiSettings,
  automation: AutomationSettings,
  machine_access: MachineAccessSettings,
  integrations: IntegrationSettings,
};

/** A settings page of a project: `settings` (general, on a phone the list of them all) or `settings/<page>`. */
export function ProjectSettings({ ctx, page }: { ctx: Ctx; page: string }) {
  const { t } = useTranslation("nav");
  useHashSection();
  const { hash } = useLocation();
  const found = settingsPage(page);
  // an old link to a section that moved: follow it
  const moved = found && movedTo(SETTINGS_SECTIONS, found.slug, hash);
  const all = useMenuPage(moved ?? page, `${ctx.web}/-/${settingsPath("")}`);
  if (!found) return <NotFound />;
  if (moved != null) return <Navigate to={`${ctx.web}/-/settings/${moved}`} replace />;
  // an archived project's Owner has the general one alone
  if (all && ctx.p.can_admin) return <MenuPage title={t("menu.settings")} pages={settingsItems(ctx.p)} />;
  const Page = PAGES[found.slug];
  return <Page ctx={ctx} />;
}

function RepositorySettings({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["settings", "nav"]);
  return (
    <div className="stack settings-page">
      <ListHead title={settingsTitle("repository")} sub={t("repository.about")} />
      <ProtectedBranches ctx={ctx} />
      <ProtectedTags ctx={ctx} />
      <Section id="immutable-releases" title={t("nav:settings_sections.immutable_releases")} description={t("immutable.description")}>
        <ImmutableReleases ctx={ctx} />
      </Section>
      <Section id="push-rules" title={t("nav:settings_sections.push_rules")} description={t("push_rules.description")}>
        <PushRules ctx={ctx} />
      </Section>
      <Section
        id="locked-files"
        title={t("nav:settings_sections.locked_files")}
        description={<Trans t={t} i18nKey="locks.description" components={{ code: <code /> }} />}
      >
        <LockedFiles ctx={ctx} />
      </Section>
      <Mirrors ctx={ctx} />
    </div>
  );
}

function MergeRequestSettings({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["settings", "nav"]);
  const p = ctx.p;
  return (
    <div className="stack settings-page">
      <ListHead title={settingsTitle("merge_requests")} sub={t("merge_checks.sub")} />
      <Section id="merge-checks" title={t("nav:settings_sections.merge_checks")} description={t("merge_checks.description")}>
        <MergeChecks ctx={ctx} />
      </Section>
      <ApprovalRules projectId={p.id} />
    </div>
  );
}

/** The pipeline, merge trains and security findings a merge request must get past (CI settings, saved in part). */
function MergeChecks({ ctx }: { ctx: Ctx }) {
  const q = useCiSettings(ctx.p.id);
  return <Q q={q}>{(s) => <MergeChecksForm ctx={ctx} initial={s} />}</Q>;
}

function MergeChecksForm({ ctx, initial }: { ctx: Ctx; initial: S["ProjectCiSettings"] }) {
  const { t } = useTranslation("settings");
  const qc = useQueryClient();
  const form = useSaved({
    only_merge_if_pipeline_succeeds: initial.only_merge_if_pipeline_succeeds,
    merge_trains_enabled: initial.merge_trains_enabled,
    block_new_security_findings: initial.block_new_security_findings,
  });
  const s = form.value;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const save = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await saveCiSettings(qc, ctx.p.id, s);
      form.done();
    } catch (err) {
      setError(err);
    } finally {
      setBusy(false);
    }
  };
  return (
    <form className="stack" onSubmit={save}>
      <ErrorBox error={error} />
      <label className="check">
        <input
          type="checkbox"
          checked={s.only_merge_if_pipeline_succeeds}
          // merge trains test each merge request's pipeline: without this rule, they go too
          onChange={(e) => form.set({ ...s, only_merge_if_pipeline_succeeds: e.target.checked, merge_trains_enabled: e.target.checked && s.merge_trains_enabled })}
        />{" "}
        {t("merge_checks.pipeline")}
      </label>
      <label className="check">
        <input type="checkbox" checked={s.merge_trains_enabled} disabled={!s.only_merge_if_pipeline_succeeds} onChange={(e) => form.set({ ...s, merge_trains_enabled: e.target.checked })} />{" "}
        <span>
          {t("merge_checks.trains")}
          {!s.only_merge_if_pipeline_succeeds && <span className="muted"> {t("merge_checks.needs_pipeline")}</span>}
        </span>
      </label>
      <label className="check">
        <input type="checkbox" checked={s.block_new_security_findings} onChange={(e) => form.set({ ...s, block_new_security_findings: e.target.checked })} />
        <span>{t("merge_checks.findings")}</span>
      </label>
      <SaveRow dirty={form.dirty} busy={busy} saved={form.saved} />
    </form>
  );
}

function AutomationSettings({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["settings", "nav"]);
  return (
    <div className="stack settings-page">
      <ListHead title={settingsTitle("automation")} sub={t("automation.sub")} />
      <Section
        id="security-scanning"
        title={t("nav:settings_sections.security_scanning")}
        description={t("scanning.description")}
      >
        <SecurityScanning ctx={ctx} />
      </Section>
      <Section
        id="dependency-updates"
        title={t("nav:settings_sections.dependency_updates")}
        description={t("updates.description")}
      >
        <DependencyUpdates ctx={ctx} />
      </Section>
      <Section
        id="ai-review"
        title={t("nav:settings_sections.ai_review")}
        description={t("ai_review.description")}
      >
        <AiReview ctx={ctx} />
      </Section>
      <Section
        id="bot"
        title={t("nav:settings_sections.bot")}
        description={t("bot.description")}
      >
        <Bot ctx={ctx} />
      </Section>
      <Section
        id="smart-view"
        title={t("nav:settings_sections.smart_view")}
        description={t("smart_view.description")}
      >
        <SmartViewSetting ctx={ctx} />
      </Section>
    </div>
  );
}

function SmartViewSetting({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const key = ["smart-view-settings", ctx.p.id];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["SmartViewSettings"]>(`/projects/${ctx.p.id}/smart_view`) });
  // the Smart View's page links here when it is off
  const done = () => {
    qc.invalidateQueries({ queryKey: key });
    qc.invalidateQueries({ queryKey: ["map", ctx.p.id] });
  };
  return <Q q={q}>{(s) => <SmartViewSettingForm ctx={ctx} initial={s} onSaved={done} />}</Q>;
}

function SmartViewSettingForm({ ctx, initial, onSaved }: { ctx: Ctx; initial: S["SmartViewSettings"]; onSaved: () => void }) {
  const { t } = useTranslation("settings");
  if (!initial.available && !initial.enabled) return <div className="muted small">{t("smart_view.unavailable")}</div>;
  return (
    <div className="stack">
      <SettingSwitch
        checked={initial.enabled}
        onSave={async (on) => {
          await api.put(`/projects/${ctx.p.id}/smart_view`, { enabled: on });
          onSaved();
        }}
        confirmOff={{ title: t("smart_view.off_title"), body: t("smart_view.off_body"), action: t("smart_view.off") }}
      >
        {t("smart_view.enable")}
      </SettingSwitch>
      <p className="small muted" style={{ margin: 0 }}>
        <Trans t={t} i18nKey="smart_view.how" components={{ code: <code /> }} />
      </p>
    </div>
  );
}

function Bot({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const key = ["bot", ctx.p.id];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["BotStatus"]>(`/projects/${ctx.p.id}/bot`) });
  // the composer's commands come and go with the bot
  const saved = () => {
    qc.invalidateQueries({ queryKey: key });
    qc.invalidateQueries({ queryKey: ["bot-commands", ctx.p.id] });
  };
  return <Q q={q}>{(s) => <BotForm ctx={ctx} initial={s} onSaved={saved} />}</Q>;
}

function BotForm({ ctx, initial, onSaved }: { ctx: Ctx; initial: S["BotStatus"]; onSaved: () => void }) {
  const { t } = useTranslation("settings");
  if (!initial.available && !initial.enabled) return <div className="muted small">{t("bot.unavailable")}</div>;
  const config = <code>{initial.config_path}</code>;
  return (
    <div className="stack">
      <SettingSwitch
        checked={initial.enabled}
        onSave={async (on) => {
          await api.put(`/projects/${ctx.p.id}/bot`, { enabled: on });
          onSaved();
        }}
      >
        {t("bot.enable")}
      </SettingSwitch>
      {initial.enabled && (
        <>
          {initial.config_error && (
            <div className="alert error">
              <Trans t={t} i18nKey="bot.config_error" components={{ config, error: <>{initial.config_error}</> }} />
            </div>
          )}
          <p className="small muted" style={{ margin: 0 }}>
            <Trans
              t={t}
              i18nKey="bot.commands"
              components={{
                bot: <code>@{initial.username}</code>,
                commands: (
                  <>
                    {initial.commands.map((c, i) => (
                      <span key={c}>
                        {i > 0 && ", "}
                        <code>/{c}</code>
                      </span>
                    ))}
                  </>
                ),
                config,
              }}
            />
          </p>
          <p className="small muted" style={{ margin: 0 }}>
            {botLabels(initial.label_rules)} <Trans t={t} i18nKey="bot.label_rules" components={{ code: <code />, config }} />
          </p>
          <p className="small muted" style={{ margin: 0 }}>
            {t(initial.reviewers ? "bot.reviews" : "bot.no_reviews")} <Trans t={t} i18nKey="bot.reviewer_rules" components={{ code: <code /> }} />
          </p>
        </>
      )}
    </div>
  );
}

/** What the rules on the default branch label merge requests by. */
function botLabels(r: S["BotLabelRules"]): string {
  const by = [
    r.paths > 0 && say("bot.by_paths", { count: r.paths }),
    r.size && say("bot.by_size"),
    r.title > 0 && say("bot.by_title", { count: r.title }),
  ].filter(Boolean);
  if (by.length === 0) return say("bot.no_labels");
  return say("bot.labels", { list: by.join(", ") });
}

function AiReview({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const key = ["ai-review", ctx.p.id];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["AiReviewSettings"]>(`/projects/${ctx.p.id}/ai_review`) });
  return <Q q={q}>{(s) => <AiReviewForm ctx={ctx} initial={s} onSaved={() => qc.invalidateQueries({ queryKey: key })} />}</Q>;
}

function AiReviewForm({ ctx, initial, onSaved }: { ctx: Ctx; initial: S["AiReviewSettings"]; onSaved: () => void }) {
  const { t } = useTranslation("settings");
  const path = `/projects/${ctx.p.id}/ai_review`;
  // each switch sends its own alone: another may be on its way
  const save = async (change: S["AiReviewSettingsBody"]) => {
    await api.put(path, change);
    onSaved();
  };
  if (!initial.available && !initial.enabled) return <div className="muted small">{t("ai_review.unavailable")}</div>;
  return (
    <div className="stack">
      <SettingSwitch
        checked={initial.enabled}
        onSave={(on) => save({ enabled: on })}
      >
        {t("ai_review.enable")}
      </SettingSwitch>
      {initial.enabled && (
        <fieldset className="stack switches">
          <legend>{t("ai_review.auto.legend")}</legend>
          {(["describe", "labels"] as const).map((c) => (
            <Fragment key={c}>
              <SettingSwitch checked={initial[`auto_${c}`] !== "off"} onSave={(on) => save({ [`auto_${c}`]: on ? "suggest" : "off" })}>
                {t(`ai_review.auto.${c}`)}
              </SettingSwitch>
              {initial[`auto_${c}`] !== "off" && (
                <div className="switch-under">
                  <SettingSwitch checked={initial[`auto_${c}`] === "apply"} onSave={(on) => save({ [`auto_${c}`]: on ? "apply" : "suggest" })}>
                    {t(`ai_review.auto.apply_${c}`)}
                  </SettingSwitch>
                </div>
              )}
            </Fragment>
          ))}
          <SettingSwitch checked={initial.auto_review} onSave={(on) => save({ auto_review: on })}>
            {t("ai_review.auto.review")}
          </SettingSwitch>
          <p className="small muted" style={{ margin: 0 }}>
            {t("ai_review.auto.about")}
          </p>
        </fieldset>
      )}
      <p className="small muted" style={{ margin: 0 }}>
        <Trans
          t={t}
          i18nKey={initial.endpoint ? (initial.model ? "ai_review.sends_model" : "ai_review.sends") : initial.model ? "ai_review.sends_instance_model" : "ai_review.sends_instance"}
          components={{ endpoint: <strong>{initial.endpoint}</strong>, model: <code>{initial.model}</code> }}
        />{" "}
        <Trans t={t} i18nKey="ai_review.config" components={{ code: <code /> }} />
      </p>
    </div>
  );
}

function MachineAccessSettings({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("settings");
  const p = ctx.p;
  return (
    <div className="stack settings-page">
      <ListHead title={settingsTitle("machine_access")} sub={t("machine_access.project_sub")} />
      <MachineAccess
        description={t("machine_access.project_description")}
        place={{
          base: `/projects/${p.id}`,
          httpUrl: p.http_url,
          sshUrl: p.ssh_url,
          registry: p.registry,
          packages: p.packages?.python,
          apiUrl: `${window.location.origin}/api/v1/projects/${p.id}`,
          bots: true,
          jobTokens: `${ctx.web}/-/settings/ci_cd#job-token-access`,
        }}
      />
    </div>
  );
}

function IntegrationSettings({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["settings", "nav"]);
  const p = ctx.p;
  return (
    <div className="stack settings-page">
      <ListHead title={settingsTitle("integrations")} sub={t("integrations.about")} />
      <Webhooks base={`/projects/${p.id}`} title={t("nav:settings_sections.webhooks")} description={t("webhooks.project_description")} />
      <Section
        id="prometheus-metrics"
        title={t("nav:settings_sections.prometheus_metrics")}
        description={t("metrics.description")}
      >
        <MetricsExportSetting ctx={ctx} />
      </Section>
    </div>
  );
}

function MetricsExportSetting({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("settings");
  const qc = useQueryClient();
  const key = ["metrics-export", ctx.p.id];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["MetricsExport"]>(`/projects/${ctx.p.id}/analytics/metrics`) });
  return (
    <Q q={q}>
      {(m) => (
        <div className="stack">
          <SettingSwitch
            checked={m.enabled}
            onSave={async (on) => {
              await api.put(`/projects/${ctx.p.id}/analytics/metrics`, { enabled: on });
              qc.invalidateQueries({ queryKey: key });
            }}
          >
            {t("metrics.enable")}
          </SettingSwitch>
          <p className="small muted" style={{ margin: 0 }}>
            <Trans t={t} i18nKey="metrics.how" components={{ code: <code /> }} />
            {!m.available && ` ${t("metrics.off")}`}
          </p>
        </div>
      )}
    </Q>
  );
}

function GeneralSettings({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["settings", "nav", "common"]);
  const p = ctx.p;
  const qc = useQueryClient();
  const nav = useNavigate();
  const general = useSaved({ name: p.name, description: p.description, visibility: p.visibility, default_branch: p.default_branch ?? "" });
  const g = general.value;
  const [savingGeneral, setSavingGeneral] = useState(false);
  const [generalError, setGeneralError] = useState<unknown>(null);
  const saveGeneral = async (e: FormEvent) => {
    e.preventDefault();
    setSavingGeneral(true);
    setGeneralError(null);
    try {
      await api.put(`/projects/${p.id}`, { name: g.name, description: g.description, visibility: g.visibility, default_branch: g.default_branch || null });
      general.done();
      qc.invalidateQueries({ queryKey: ["project", p.id] });
    } catch (err) {
      setGeneralError(err);
    } finally {
      setSavingGeneral(false);
    }
  };
  const [path, setPath] = useState(p.path);
  // where to move it: a group at any depth or the mover's personal namespace, by name or path
  const [place, setPlace] = useState("");
  const { user } = useSession();
  const here = p.full_path.slice(0, p.full_path.lastIndexOf("/"));
  const prompt = usePrompt();
  const remove = async () => {
    const typed = await prompt({
      title: t("danger.delete_title", { path: p.full_path }),
      body: t("danger.delete_body"),
      action: t("danger.delete"),
      danger: true,
      input: { label: t("danger.type_path", { path: p.full_path }), match: p.full_path, mono: true },
    });
    if (typed === null) return;
    await run(async () => {
      await api.del(`/projects/${p.id}`);
      nav("/");
    }, t("danger.deleted"))();
  };
  const branches = useBranches(ctx, { later: true });
  const { run, msg, error } = useFormRun(() => qc.invalidateQueries({ queryKey: ["project", p.id] }));

  // archived, the settings are read-only: its Owner (the only one who sees this
  // page then) can still rename, move, delete or unarchive it
  const archived = p.archived;
  return (
    <div className="stack settings-page">
      <ListHead
        title={settingsTitle("")}
        sub={t(archived ? "general.sub_archived" : "general.sub")}
      />
      <ErrorBox error={error} />
      {msg && <div className="alert ok">{msg}</div>}
      {!archived && (
        <>
          <Section id="picture" title={t("nav:settings_sections.picture")} description={t("general.picture")}>
            <AvatarUpload
              preview={<Tile name={p.name} src={p.avatar_url} big />}
              path={`/projects/${p.id}/avatar`}
              hasOne={!!p.avatar_url}
              onChanged={() => qc.invalidateQueries({ queryKey: ["project", p.id] })}
              what={t("general.picture_where")}
            />
          </Section>
          <Section id="general" title={t("nav:settings.general")} description={t("general.description")}>
            <form className="stack" onSubmit={saveGeneral}>
              <ErrorBox error={generalError} />
              <Field label={t("general.name")}>
                <input value={g.name} onChange={(e) => general.set({ ...g, name: e.target.value })} />
              </Field>
              <Field label={t("common:create.description")}>
                <textarea rows={3} value={g.description} onChange={(e) => general.set({ ...g, description: e.target.value })} />
              </Field>
              <Field label={t("common:create.visibility")} hint={p.can_own ? undefined : t("general.visibility_owner")}>
                <VisibilitySelect disabled={!p.can_own} value={g.visibility} onChange={(v) => general.set({ ...g, visibility: v })} />
              </Field>
              <Field label={t("general.default_branch")}>
                <Select
                  value={g.default_branch}
                  onChange={(v) => general.set({ ...g, default_branch: v })}
                  options={(branches.data ?? [{ name: g.default_branch } as S["BranchDto"]]).map((b) => ({ value: b.name, label: b.name }))}
                />
              </Field>
              <SaveRow dirty={general.dirty} busy={savingGeneral} saved={general.saved} />
            </form>
          </Section>
        </>
      )}
      {/* its figures are for Maintainers, and an archived project has none */}
      {!archived && (
        <Section id="storage" title={t("nav:settings_sections.storage")} description={t("storage.description")}>
          <StorageUse ctx={ctx} />
        </Section>
      )}
      {p.can_own && (
        <Section id="path" title={t("nav:settings_sections.path")} description={t("place.description")}>
          <div className="stack">
            <form
              className="stack"
              onSubmit={run(async () => {
                const np = await api.post<S["ProjectDto"]>(`/projects/${p.id}/path`, { path });
                nav(`/${np.full_path}/-/${settingsPath("")}`, { replace: true });
              }, t("place.path_changed"))}
            >
              <Field
                label={t("place.path")}
                hint={
                  p.redirects.length > 0
                    ? t("place.path_hint_redirects", { list: p.redirects.join(", ") })
                    : t("place.path_hint")
                }
              >
                <input value={path} {...AS_TYPED} onChange={(e) => setPath(e.target.value)} />
              </Field>
              <div>
                <button className="btn" disabled={!path.trim() || path === p.path}>
                  {t("place.change_path")}
                </button>
              </div>
            </form>
            <form
              className="stack"
              onSubmit={run(async () => {
                const to = place.trim();
                const id = user?.namespace_id && to.toLowerCase() === user.username.toLowerCase() ? user.namespace_id : (await fetchers.pathResolve(to)).id;
                const np = await api.post<S["ProjectDto"]>(`/projects/${p.id}/transfer`, { namespace_id: id });
                nav(`/${np.full_path}/-/${settingsPath("")}`, { replace: true });
              }, t("place.moved"))}
            >
              <Field label={t("place.move_to")} hint={t("place.move_hint")}>
                <PlaceField
                  value={place}
                  onChange={setPlace}
                  leaveOut={(to) => to === here}
                  personal={user ? { path: user.username, name: user.name || user.username, avatar: user.avatar_url ?? null } : undefined}
                />
              </Field>
              <div>
                <button className="btn" disabled={!place.trim()}>
                  {t("place.move")}
                </button>
              </div>
            </form>
          </div>
        </Section>
      )}
      {p.can_own && (
        <Section id="danger-zone" title={t("nav:settings_sections.danger_zone")} description={t("danger.description")} danger>
          <div className="danger-rows">
            {archived ? (
              <div className="danger-row">
                <div className="grow">
                  <strong>{t("danger.unarchive_title")}</strong>
                  <p className="small muted">{t("danger.unarchive_body")}</p>
                </div>
                <button
                  className="btn"
                  onClick={run(async () => {
                    await api.post(`/projects/${p.id}/unarchive`);
                    // every page's permissions change with it (settings, pushing, the banner)
                    await qc.invalidateQueries();
                  }, t("danger.unarchived"))}
                >
                  {t("danger.unarchive")}
                </button>
              </div>
            ) : (
              <div className="danger-row">
                <div className="grow">
                  <strong>{t("danger.archive_title")}</strong>
                  <p className="small muted">{t("danger.archive_text")}</p>
                </div>
                <button
                  className="btn"
                  onClick={run(
                    async () => {
                      await api.post(`/projects/${p.id}/archive`);
                      nav(`/${p.full_path}`);
                    },
                    t("danger.archived"),
                    {
                      title: t("danger.archive_ask", { path: p.full_path }),
                      body: t("danger.archive_body"),
                      action: t("danger.archive"),
                    },
                  )}
                >
                  {t("danger.archive")}
                </button>
              </div>
            )}
            <div className="danger-row">
              <div className="grow">
                <strong>{t("danger.delete_this")}</strong>
                <p className="small muted">{t("danger.delete_text")}</p>
              </div>
              <button className="btn danger" onClick={remove}>
                {t("danger.delete")}
              </button>
            </div>
          </div>
        </Section>
      )}
    </div>
  );
}

/** The form of a protection. The name of a rule there is (`named`) fills in what that rule says, to
 *  change it; a name typed past it (`release`, then `release/*`) gives back what the form had. */
function useRuleForm<F extends { name: string }>(blank: F, rules: F[] | undefined) {
  const [form, setForm] = useState(blank);
  const [before, setBefore] = useState<F | null>(null);
  const set = (next: F) => {
    // closed: nothing to give back
    if (!next.name) setBefore(null);
    setForm(next);
  };
  const named = (name: string) => {
    const own = before ?? form;
    const rule = rules?.find((r) => r.name === name);
    setBefore(rule ? own : null);
    const from = rule ?? own;
    // the form's own fields, not the rule's id
    const next = { ...blank };
    for (const k of Object.keys(blank) as (keyof F)[]) next[k] = from[k];
    setForm({ ...next, name });
  };
  return [form, set, named] as const;
}

function ProtectedBranches({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["settings", "nav"]);
  const qc = useQueryClient();
  const confirm = useConfirm();
  const key = ["protected", ctx.p.id];
  const list = useQuery({ queryKey: key, queryFn: () => api.get<S["ProtectedBranchDto"][]>(`/projects/${ctx.p.id}/protected_branches`) });
  const blank = {
    name: "",
    push_access_level: "maintainer",
    merge_access_level: "maintainer",
    allow_force_push: false,
    allow_deploy_keys: false,
    code_owner_approval_required: false,
  };
  const [form, setForm, named] = useRuleForm(blank, list.data);
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const [error, setError] = useState<unknown>(null);
  const close = () => {
    setAdding(false);
    setForm(blank);
    setError(null);
  };
  const add = useMutation({
    mutationFn: () => api.post(`/projects/${ctx.p.id}/protected_branches`, form),
    onSuccess: () => {
      fresh.mark(form.name);
      close();
      qc.invalidateQueries({ queryKey: key });
    },
    onError: setError,
  });
  const del = useMutation({ mutationFn: (id: number) => api.del(`/projects/${ctx.p.id}/protected_branches/${id}`), onSuccess: () => qc.invalidateQueries({ queryKey: key }) });
  return (
    <ListSection
      id="protected-branches"
      title={t("nav:settings_sections.protected_branches")}
      description={t("branches.description")}
      add={t("branches.add")}
      adding={adding}
      onClose={close}
      onAdd={() => setAdding(true)}
      form={
      <form
        className="stack"
        aria-label={t("branches.add")}
        onSubmit={(e) => {
          e.preventDefault();
          add.mutate();
        }}
      >
        <ErrorBox error={error} />
        <div className="grid2">
          <Field
            label={t("branches.name")}
            hint={<Trans t={t} i18nKey="branches.name_hint" components={{ code: <code /> }} />}
          >
            <input value={form.name} {...AS_TYPED} onChange={(e) => named(e.target.value)} />
          </Field>
          <Field label={t("branches.allowed")}>
            <Select value={form.push_access_level} onChange={(v) => setForm({ ...form, push_access_level: v })} options={protectLevels()} />
          </Field>
          <Field label={t("branches.allowed_merge")}>
            <Select value={form.merge_access_level} onChange={(v) => setForm({ ...form, merge_access_level: v })} options={protectLevels()} />
          </Field>
        </div>
        <div className="row wrap" style={{ gap: 20 }}>
          <label className="check">
            <input type="checkbox" checked={form.allow_force_push} onChange={(e) => setForm({ ...form, allow_force_push: e.target.checked })} />
            {t("branches.allow_force")}
          </label>
          <label className="check">
            <input type="checkbox" checked={form.allow_deploy_keys} onChange={(e) => setForm({ ...form, allow_deploy_keys: e.target.checked })} />
            {t("branches.allow_keys")}
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={form.code_owner_approval_required}
              onChange={(e) => setForm({ ...form, code_owner_approval_required: e.target.checked })}
            />
            {t("branches.require_owners")}
          </label>
        </div>
        <FormActions label={t("protect.protect")} disabled={!form.name} busy={add.isPending} onCancel={close} />
      </form>
      }
    >
      <Q q={list}>
        {(rules) =>
          rules.length === 0 ? (
            <EmptyRow>{t("branches.empty")}</EmptyRow>
          ) : (
            <div className="list" aria-label={t("nav:settings_sections.protected_branches")}>
              {rules.map((r) => (
                <div className={"item" + fresh.fresh(r.name)} key={r.id}>
                  <div className="grow" style={{ minWidth: 0 }}>
                    <code>{r.name}</code>
                    <div className="small muted">
                      {[
                        r.merge_access_level === r.push_access_level
                          ? whoCan("push_and_merge", r.push_access_level)
                          : `${whoCan("push", r.push_access_level)}, ${whoCan("then_merge", r.merge_access_level)}`,
                        t(r.allow_force_push ? "branches.force" : "branches.no_force"),
                        r.allow_deploy_keys && t("branches.keys_push"),
                        r.code_owner_approval_required && t("branches.owners_approve"),
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                    </div>
                  </div>
                  <button
                    className="btn small danger"
                    aria-label={t("protect.unprotect_name", { name: r.name })}
                    onClick={async () => {
                      const ok = await confirm({
                        title: t(r.name.includes("*") ? "branches.unprotect_pattern" : "branches.unprotect", { name: r.name }),
                        body: t("branches.unprotect_body"),
                        action: t("protect.unprotect"),
                        danger: true,
                      });
                      if (ok) del.mutate(r.id);
                    }}
                  >
                    {t("protect.unprotect")}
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

function PushRules({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const key = ["push-rule", ctx.p.id];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["PushRules"]>(`/projects/${ctx.p.id}/push_rule`) });
  return <Q q={q}>{(r) => <PushRulesForm ctx={ctx} initial={r} onSaved={() => qc.invalidateQueries({ queryKey: key })} />}</Q>;
}

function PushRulesForm({ ctx, initial, onSaved }: { ctx: Ctx; initial: S["PushRules"]; onSaved: () => void }) {
  const { t } = useTranslation("settings");
  const rules = useSaved(initial);
  const r = rules.value;
  const setR = rules.set;
  const [error, setError] = useState<unknown>(null);
  const save = useMutation({
    mutationFn: () => api.put(`/projects/${ctx.p.id}/push_rule`, r),
    onSuccess: () => {
      setError(null);
      rules.done();
      onSaved();
    },
    onError: setError,
  });
  const text = (k: "commit_message_regex" | "commit_message_negative_regex" | "author_email_regex" | "branch_name_regex") => ({
    value: r[k],
    onChange: (e: ChangeEvent<HTMLInputElement>) => setR({ ...r, [k]: e.target.value }),
    className: "mono",
  });
  // the patterns are folded unless one is set
  const patterns = !!(initial.commit_message_regex || initial.commit_message_negative_regex || initial.author_email_regex || initial.branch_name_regex);
  return (
    <form
      className="stack"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate();
      }}
    >
      <ErrorBox error={error} />
      <label className="check">
        <input type="checkbox" checked={r.prevent_secrets} onChange={(e) => setR({ ...r, prevent_secrets: e.target.checked })} />
        {t("push_rules.secrets")}
      </label>
      <label className="check">
        <input type="checkbox" checked={r.reject_unsigned_commits} onChange={(e) => setR({ ...r, reject_unsigned_commits: e.target.checked })} />
        {t("push_rules.signed")}
      </label>
      {r.reject_unsigned_commits && <p className="small muted">{t("push_rules.signed_hint")}</p>}
      <div style={{ maxWidth: 260 }}>
        <Field label={t("push_rules.max_size")} hint={t("push_rules.max_size_hint")}>
          <input type="number" min={0} value={r.max_file_size_mb} onChange={(e) => setR({ ...r, max_file_size_mb: Math.max(0, Number(e.target.value) || 0) })} />
        </Field>
      </div>
      <details className="more-rules" open={patterns}>
        <summary>{t("push_rules.advanced")}</summary>
        <div className="grid2">
          <Field label={t("push_rules.message")} hint={t("push_rules.regex_example", { example: "^(feat|fix|docs): " })}>
            <input {...text("commit_message_regex")} />
          </Field>
          <Field label={t("push_rules.not_message")} hint={t("example", { example: "(?i)wip|fixup!" })}>
            <input {...text("commit_message_negative_regex")} />
          </Field>
          <Field label={t("push_rules.email")} hint={t("example", { example: "@example\\.com$" })}>
            <input {...text("author_email_regex")} />
          </Field>
          <Field label={t("push_rules.branch")} hint={t("example", { example: "^(main|feature/.+|fix/.+)$" })}>
            <input {...text("branch_name_regex")} />
          </Field>
        </div>
      </details>
      <SaveRow dirty={rules.dirty} busy={save.isPending} saved={rules.saved} label={t("push_rules.save")} />
    </form>
  );
}

const everyHours = (h: number) => (h === 1 ? say("interval.hour") : h === 24 ? say("interval.day") : h === 168 ? say("interval.week") : say("interval.hours", { hours: h }));
const INTERVALS = [1, 6, 12, 24, 168];
/** The intervals, and the one a project already has if it is none of them. */
const intervals = (hours: number) =>
  (INTERVALS.includes(hours) ? INTERVALS : [...INTERVALS, hours]).map((h) => ({ value: String(h), label: everyHours(h) }));

function DependencyUpdates({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const key = ["renovate", ctx.p.id];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["RenovateStatus"]>(`/projects/${ctx.p.id}/renovate`) });
  return <Q q={q}>{(s) => <DependencyUpdatesForm ctx={ctx} initial={s} onSaved={() => qc.invalidateQueries({ queryKey: key })} />}</Q>;
}

function DependencyUpdatesForm({ ctx, initial, onSaved }: { ctx: Ctx; initial: S["RenovateStatus"]; onSaved: () => void }) {
  const { t } = useTranslation("settings");
  // the switch saves as it flips; its options, shown once it is on, have their own Save
  const form = useSaved({ interval_hours: initial.interval_hours, onboarding: initial.onboarding });
  const { interval_hours: hours, onboarding } = form.value;
  const enabled = initial.enabled;
  const setHours = (v: number) => form.set({ ...form.value, interval_hours: v });
  const setOnboarding = (v: boolean) => form.set({ ...form.value, onboarding: v });
  const [error, setError] = useState<unknown>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const done = (m: string | null) => {
    setError(null);
    setMsg(m);
    onSaved();
  };
  const url = `/projects/${ctx.p.id}/renovate`;
  // on or off, with the options as saved
  const turn = async (on: boolean) => {
    await api.put(url, { enabled: on, interval_hours: initial.interval_hours, onboarding: initial.onboarding });
    done(t(on ? "updates.on" : "updates.off"));
  };
  const save = useMutation({
    mutationFn: () => api.put(url, { enabled: true, interval_hours: hours, onboarding }),
    onSuccess: () => {
      form.done();
      done(null);
    },
    onError: setError,
  });
  const runNow = useMutation({
    mutationFn: () => api.post<S["RenovateRunStarted"]>(`/projects/${ctx.p.id}/renovate/run`, {}),
    onSuccess: (r) => done(r.pipeline_iid != null ? t("updates.started", { pipeline: r.pipeline_iid }) : t("updates.nothing")),
    onError: setError,
  });
  if (!initial.available) return <div className="muted small">{t("updates.unavailable")}</div>;
  const last = initial.last_run;
  return (
    <>
    <div className="stack">
      <ErrorBox error={error} />
      {msg && <div className="alert ok">{msg}</div>}
      <SettingSwitch checked={enabled} onSave={turn}>
        {t("updates.enable")}
      </SettingSwitch>
      {/* its options, once it is on (kept as they are while it is off) */}
      {enabled && (
        <form
          className="stack"
          onSubmit={(e) => {
            e.preventDefault();
            save.mutate();
          }}
        >
        <div className="grid2">
          <Field label={t("updates.runs")}>
            <Select value={String(hours)} onChange={(v) => setHours(Number(v))} options={intervals(hours)} />
          </Field>
          <Field label={t("updates.config")}>
            <Select
              value={onboarding ? "onboarding" : "defaults"}
              onChange={(v) => setOnboarding(v === "onboarding")}
              options={[
                { value: "onboarding", label: t("updates.onboarding") },
                { value: "defaults", label: t("updates.defaults") },
              ]}
            />
          </Field>
        </div>
          <SaveRow dirty={form.dirty} busy={save.isPending} saved={form.saved} />
        </form>
      )}
      {initial.enabled && (
        <div className="list" aria-label={t("updates.status")}>
          <div className="item">
            <span className="grow small">
              <Trans t={t} i18nKey="updates.runs_as" components={{ user: <strong>@{initial.bot_username}</strong>, image: <code>{initial.image}</code> }} />
            </span>
          </div>
          <div className="item">
            <span className="grow small">
              {last ? (
                <>
                  {t("updates.last_run", { when: ago(last.created_at) })}{" "}
                  <StatusBadge status={last.status} to={`${ctx.web}/-/pipelines/${last.pipeline_iid}`} />
                </>
              ) : (
                t("updates.no_run")
              )}
              {initial.next_run_at && <span className="muted"> · {t("updates.next_run", { when: moment(initial.next_run_at) })}</span>}
            </span>
            <button type="button" className="btn small" disabled={runNow.isPending} onClick={() => runNow.mutate()}>
              {t("run_now")}
            </button>
          </div>
        </div>
      )}
    </div>
    {enabled && <HostRules base={`/projects/${ctx.p.id}/renovate/host_rules`} empty={t("updates.no_registry")} />}
    </>
  );
}

function SecurityScanning({ ctx }: { ctx: Ctx }) {
  const qc = useQueryClient();
  const key = ["scanning", ctx.p.id];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["ScanningStatus"]>(`/projects/${ctx.p.id}/security/scanning`) });
  return <Q q={q}>{(s) => <SecurityScanningForm ctx={ctx} initial={s} onSaved={() => qc.invalidateQueries({ queryKey: key })} />}</Q>;
}

function SecurityScanningForm({ ctx, initial, onSaved }: { ctx: Ctx; initial: S["ScanningStatus"]; onSaved: () => void }) {
  const { t } = useTranslation("settings");
  // sorted, here and as they are ticked, so ticking one off and on again changes nothing
  // the switch saves as it flips; its options, shown once it is on, have their own Save
  const form = useSaved({ scanners: [...initial.scanners].sort(), interval_hours: initial.interval_hours, sbom_on_tags: initial.sbom_on_tags });
  const { scanners, interval_hours: hours, sbom_on_tags: sbom } = form.value;
  const enabled = initial.enabled;
  const setScanners = (v: string[]) => form.set({ ...form.value, scanners: [...v].sort() });
  const setHours = (v: number) => form.set({ ...form.value, interval_hours: v });
  const setSbom = (v: boolean) => form.set({ ...form.value, sbom_on_tags: v });
  const [error, setError] = useState<unknown>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const done = (m: string | null) => {
    setError(null);
    setMsg(m);
    onSaved();
  };
  const url = `/projects/${ctx.p.id}/security/scanning`;
  // on or off, with the options as saved
  const turn = async (on: boolean) => {
    await api.put(url, { enabled: on, scanners: initial.scanners, interval_hours: initial.interval_hours, sbom_on_tags: initial.sbom_on_tags });
    done(t(on ? "scanning.on" : "scanning.off"));
  };
  const save = useMutation({
    mutationFn: () => api.put(url, { enabled: true, scanners, interval_hours: hours, sbom_on_tags: sbom }),
    onSuccess: () => {
      form.done();
      done(null);
    },
    onError: setError,
  });
  const runNow = useMutation({
    mutationFn: () => api.post(`/projects/${ctx.p.id}/security/scanning/run`, {}),
    onSuccess: () => done(t("scanning.started")),
    onError: setError,
  });
  if (!initial.instance_enabled) return <div className="muted small">{t("scanning.unavailable")}</div>;
  return (
    <div className="stack">
      <ErrorBox error={error} />
      {msg && <div className="alert ok">{msg}</div>}
      <SettingSwitch checked={enabled} onSave={turn}>
        {t("scanning.enable")}
      </SettingSwitch>
      {/* its scanners and schedule, once it is on (kept as they are while it is off) */}
      {enabled && (
        <form
          className="stack"
          onSubmit={(e) => {
            e.preventDefault();
            save.mutate();
          }}
        >
          <FieldGroup label={t("scanning.scanners")} hint={t("scanning.scanners_hint")}>
            <div className="stack" style={{ gap: 6 }}>
              {initial.available.map((sc) => (
                <label key={sc} className="check">
                  <input type="checkbox" checked={scanners.includes(sc)} onChange={(e) => setScanners(e.target.checked ? [...scanners, sc] : scanners.filter((x) => x !== sc))} />{" "}
                  {t(`scanning.scanner.${sc as "sast"}`, { defaultValue: sc })}
                </label>
              ))}
            </div>
          </FieldGroup>
          <Field label={t("scanning.interval")} hint={t("scanning.interval_hint")}>
            <Select value={String(hours)} onChange={(v) => setHours(Number(v))} options={intervals(hours)} />
          </Field>
          <label className="check">
            <input type="checkbox" checked={sbom} onChange={(e) => setSbom(e.target.checked)} /> {t("scanning.sbom")}
          </label>
          <SaveRow dirty={form.dirty} busy={save.isPending} saved={form.saved} />
        </form>
      )}
      {initial.enabled && (
        <div className="list" aria-label={t("scanning.status")}>
          <div className="item">
            <span className="grow small">
              {initial.run_as && (
                <>
                  <Trans t={t} i18nKey="scanning.runs_as" components={{ user: <strong>@{initial.run_as}</strong> }} /> ·{" "}
                </>
              )}
              {initial.last_pipeline_iid != null ? (
                <>
                  {t("scanning.last_scan")} <StatusBadge status={initial.last_status ?? "created"} to={`${ctx.web}/-/pipelines/${initial.last_pipeline_iid}`} />
                </>
              ) : (
                t("scanning.no_scan")
              )}
              {initial.next_run_at && <span className="muted"> · {t("scanning.next", { when: moment(initial.next_run_at) })}</span>}
            </span>
            <button type="button" className="btn small" disabled={runNow.isPending} onClick={() => runNow.mutate()}>
              {t("run_now")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

function LockedFiles({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("settings");
  const qc = useQueryClient();
  const confirm = useConfirm();
  const key = ["lfs-locks", ctx.p.id];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["LfsLock"][]>(`/projects/${ctx.p.id}/lfs_locks`) });
  const [error, setError] = useState<unknown>(null);
  const unlock = useMutation({
    mutationFn: (id: number) => api.del(`/projects/${ctx.p.id}/lfs_locks/${id}`),
    onSuccess: () => qc.invalidateQueries({ queryKey: key }),
    onError: setError,
  });
  return (
    <div className="stack">
      <ErrorBox error={error} />
      <Q q={q}>
        {(locks) => (
          <div className="list">
            {locks.length === 0 && (
              <div className="item muted">
                <span>
                  <Trans
                    t={t}
                    i18nKey="locks.empty"
                    components={{
                      command: <code>git lfs lock &lt;path&gt;</code>, // not words: a command
                    }}
                  />
                </span>
              </div>
            )}
            {locks.map((l) => (
              <div className="item" key={l.id}>
                <code className="grow">{l.path}</code>
                <span className="small faint">
                  @{l.owner_username}, {ago(l.created_at)}
                </span>
                <button
                  className="btn small danger"
                  aria-label={t("locks.unlock_file", { path: l.path })}
                  onClick={async () => {
                    const ok = await confirm({
                      title: t("locks.unlock_title", { path: l.path }),
                      body: t("locks.unlock_body", { name: l.owner_username }),
                      action: t("locks.unlock"),
                      danger: true,
                    });
                    if (ok) unlock.mutate(l.id);
                  }}
                >
                  {t("locks.unlock")}
                </button>
              </div>
            ))}
          </div>
        )}
      </Q>
    </div>
  );
}

/** What a project keeps, the largest first: a bar per kind, of the whole, in one grey (no kind
 *  is a state); the kinds that hold nothing in one line. Its quotas above, if any. */
function StorageUse({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("settings");
  const q = useQuery({ queryKey: ["storage", ctx.p.id], queryFn: () => api.get<S["ProjectStorageUse"]>(`/projects/${ctx.p.id}/storage`) });
  // the storage banner links here: once the numbers are in, show them
  return (
    <Q q={q}>
      {(u) => {
        const total = u.total_bytes;
        const kinds = [
          { name: t("storage.kind.repository"), few: t("storage.in.repository"), bytes: Math.max(0, u.repository_bytes) },
          { name: t("storage.kind.uploads"), few: t("storage.in.uploads"), bytes: u.uploads_bytes, note: u.uploads_count > 0 ? t("storage.files", { count: u.uploads_count }) : undefined },
          { name: t("storage.kind.artifacts"), few: t("storage.in.artifacts"), bytes: u.artifacts_bytes },
          { name: t("storage.kind.lfs"), few: t("storage.in.lfs"), bytes: u.lfs_bytes },
          { name: t("storage.kind.images"), few: t("storage.in.images"), bytes: u.registry_bytes },
          { name: t("storage.kind.packages"), few: t("storage.in.packages"), bytes: u.packages_bytes },
        ];
        const held = kinds.filter((k) => k.bytes > 0);
        const empty = kinds.filter((k) => k.bytes <= 0).map((k) => k.few);
        return (
          <div className="stack">
            {u.quota && <QuotaBar label={t("storage.quota")} used={u.quota.used} quota={u.quota.quota} />}
            {u.namespace && <QuotaBar label={t("storage.shared_quota", { name: u.namespace.name })} used={u.namespace.used} quota={u.namespace.quota} />}
            {total <= 0 || held.length === 0 ? (
              <p className="muted" style={{ margin: 0 }}>
                {t("storage.empty")}
              </p>
            ) : (
              <>
                <p style={{ margin: 0 }}>
                  <Trans t={t} i18nKey="storage.stored" values={{ size: size(total) }} components={{ strong: <strong />, muted: <span className="muted" /> }} />
                </p>
                <StorageKinds parts={held} total={total} />
                {empty.length > 0 && (
                  <p className="small muted" style={{ margin: 0 }}>
                    {t("storage.nothing_in", { what: empty.length === 1 ? empty[0] : t("storage.or", { list: empty.slice(0, -1).join(", "), last: empty.at(-1) }) })}
                  </p>
                )}
              </>
            )}
            {(u.quota || u.namespace) && (
              <p className="small muted" style={{ margin: 0 }}>
                {t("storage.when_full")}
              </p>
            )}
          </div>
        );
      }}
    </Q>
  );
}

function ProtectedTags({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["settings", "nav"]);
  const qc = useQueryClient();
  const confirm = useConfirm();
  const key = ["protected-tags", ctx.p.id];
  const list = useQuery({ queryKey: key, queryFn: () => api.get<S["ProtectedTagDto"][]>(`/projects/${ctx.p.id}/protected_tags`) });
  const blank = { name: "", create_access_level: "maintainer", allow_deploy_keys: false };
  const [form, setForm, named] = useRuleForm(blank, list.data);
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const [error, setError] = useState<unknown>(null);
  const close = () => {
    setAdding(false);
    setForm(blank);
    setError(null);
  };
  const add = useMutation({
    mutationFn: () => api.post(`/projects/${ctx.p.id}/protected_tags`, form),
    onSuccess: () => {
      fresh.mark(form.name);
      close();
      qc.invalidateQueries({ queryKey: key });
    },
    onError: setError,
  });
  const del = useMutation({ mutationFn: (id: number) => api.del(`/projects/${ctx.p.id}/protected_tags/${id}`), onSuccess: () => qc.invalidateQueries({ queryKey: key }) });
  return (
    <ListSection
      id="protected-tags"
      title={t("nav:settings_sections.protected_tags")}
      description={t("tags.description")}
      add={t("tags.add")}
      adding={adding}
      onClose={close}
      onAdd={() => setAdding(true)}
      form={
      <form
        className="stack"
        aria-label={t("tags.add")}
        onSubmit={(e) => {
          e.preventDefault();
          add.mutate();
        }}
      >
        <ErrorBox error={error} />
        <div className="grid2">
          <Field label={t("tags.name")} hint={t("tags.name_hint")}>
            <input value={form.name} {...AS_TYPED} onChange={(e) => named(e.target.value)} />
          </Field>
          <Field label={t("tags.allowed")}>
            <Select value={form.create_access_level} onChange={(v) => setForm({ ...form, create_access_level: v })} options={protectLevels()} />
          </Field>
        </div>
        <label className="check">
          <input type="checkbox" checked={form.allow_deploy_keys} onChange={(e) => setForm({ ...form, allow_deploy_keys: e.target.checked })} />
          {t("tags.allow_keys")}
        </label>
        <FormActions label={t("tags.protect")} disabled={!form.name} busy={add.isPending} onCancel={close} />
      </form>
      }
    >
      <Q q={list}>
        {(rules) => (
          <div className="list" aria-label={t("nav:settings_sections.protected_tags")}>
            {rules.length === 0 && <div className="item muted">{t("tags.empty")}</div>}
            {rules.map((r) => (
              <div className={"item" + fresh.fresh(r.name)} key={r.id}>
                <div className="grow" style={{ minWidth: 0 }}>
                  <code>{r.name}</code>
                  <div className="small muted">
                    {[whoCan("create_tags", r.create_access_level), r.allow_deploy_keys && t("tags.keys_create")].filter(Boolean).join(" · ")}
                  </div>
                </div>
                <button
                  className="btn small danger"
                  aria-label={t("protect.unprotect_name", { name: r.name })}
                  onClick={async () => {
                    const ok = await confirm({
                      title: t(r.name.includes("*") ? "tags.unprotect_pattern" : "tags.unprotect", { name: r.name }),
                      body: t("tags.unprotect_body"),
                      action: t("protect.unprotect"),
                      danger: true,
                    });
                    if (ok) del.mutate(r.id);
                  }}
                >
                  {t("protect.unprotect")}
                </button>
              </div>
            ))}
          </div>
        )}
      </Q>
    </ListSection>
  );
}

function ImmutableReleases({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("settings");
  const qc = useQueryClient();
  const q = useQuery(immutableReleasesQuery(ctx.p.id));
  return (
    <Q q={q}>
      {(s) => (
        <div className="stack">
          <SettingSwitch
            checked={s.enabled}
            onSave={async (enabled) => {
              const saved = await api.put<S["ImmutableReleases"]>(`/projects/${ctx.p.id}/immutable_releases`, { enabled });
              qc.setQueryData(immutableReleasesQuery(ctx.p.id).queryKey, saved);
            }}
          >
            {t("immutable.enable")}
          </SettingSwitch>
          <p className="small muted" style={{ margin: 0 }}>
            {t("immutable.existing")}
          </p>
        </div>
      )}
    </Q>
  );
}

const MIRROR_INTERVALS = ["15", "60", "360", "1440"] as const;
/** How often a pull mirror looks, in a sentence: "every hour". */
const mirrorEvery = (minutes: number | string) => say(`mirrors.every.${String(minutes) as "15"}`, { defaultValue: say("mirrors.every.minutes", { minutes }) });

/** A mirror that has yet to say how its first update went. */
const firstAwaited = (m: S["MirrorDto"]) => m.enabled && !m.last_success_at && !m.last_error;

type MirrorForm = { direction: "pull" | "push"; url: string; username: string; token: string; only_protected: boolean; trigger_pipelines: boolean; interval_minutes: string };
const NEW_MIRROR: MirrorForm = { direction: "push", url: "", username: "", token: "", only_protected: false, trigger_pipelines: false, interval_minutes: "60" };

/** A mirror's first update, in the window that adds it: under way, gone through, or why it did not,
 *  to correct it (Back), try again or leave it there. `empty`: this repository has nothing to send. */
function FirstUpdate({ m, form, empty, onClose, onAgain, onBack }: { m?: S["MirrorDto"]; form: MirrorForm; empty: boolean; onClose: () => void; onAgain: () => void; onBack: () => void }) {
  const { t } = useTranslation(["settings", "common"]);
  const pull = form.direction === "pull";
  const address = (m?.url ?? form.url.trim()).replace(/^https?:\/\//, "").replace(/\.git$/, "");
  const there = <b>{address}</b>;
  const works = !!m?.last_success_at;
  const why = works ? null : m?.last_error;
  // the server's words for a refusal, said of the address; its others as they are, without the address
  const denied = why?.startsWith("the remote refused the credentials");
  const token = !!form.token.trim();
  // its buttons come with its news: the keyboard goes to the one to press
  const next = useRef<HTMLButtonElement>(null);
  useEffect(() => next.current?.focus(), [works, why]);
  return (
    <div className="stack">
      <div role="status" className={`alert ${why ? "error" : works ? "ok" : "muted"}`}>
        {why ? <CircleX size={15} aria-hidden /> : works ? <CheckCircle2 size={15} aria-hidden /> : <Loader2 size={15} className="spin" aria-hidden />}{" "}
        {denied ? (
          <>
            <Trans t={t} i18nKey={token ? "mirrors.token_refused" : "mirrors.token_asked"} components={{ host: <b>{address.split("/")[0]}</b> }} />
          </>
        ) : why ? (
          t("mirrors.first_failed", { error: why.replace(/^unable to access '[^']*': /, "") })
        ) : pull ? (
          <Trans t={t} i18nKey={works ? "mirrors.pulled" : "mirrors.pulling"} components={{ there }} />
        ) : !works ? (
          <Trans t={t} i18nKey={form.only_protected ? "mirrors.pushing_protected" : "mirrors.pushing"} components={{ there }} />
        ) : empty ? (
          t("mirrors.nothing")
        ) : (
          <Trans t={t} i18nKey={form.only_protected ? "mirrors.pushed_protected" : "mirrors.pushed"} components={{ there }} />
        )}
      </div>
      {(!why || denied) && (
        <span className="small muted">
          {why
            ? t(token ? (pull ? "mirrors.check_token_read" : "mirrors.check_token_write") : pull ? "mirrors.give_token_read" : "mirrors.give_token_write")
            : !works
              ? t("mirrors.takes_time")
              : pull
                ? t("mirrors.looks", { every: mirrorEvery(form.interval_minutes) })
                : t("mirrors.follows")}
        </span>
      )}
      <div className="modal-actions">
        {why ? (
          <>
            <button type="button" className="btn ghost" style={{ marginRight: "auto" }} onClick={onClose}>
              {t("common:actions.cancel")}
            </button>
            <button type="button" className="btn" onClick={onAgain}>
              {t("mirrors.again")}
            </button>
            <button ref={next} type="button" className="btn primary" onClick={onBack}>
              {t("mirrors.back")}
            </button>
          </>
        ) : (
          <button ref={next} type="button" className={works ? "btn primary" : "btn"} onClick={onClose}>
            {t(works ? "mirrors.done" : "mirrors.close")}
          </button>
        )}
      </div>
    </div>
  );
}

function Mirrors({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["settings", "nav", "common"]);
  const qc = useQueryClient();
  const confirm = useConfirm();
  const key = ["mirrors", ctx.p.id];
  const base = `/projects/${ctx.p.id}/mirrors`;
  // updates run in the background: after starting one, look again for a while
  const [pollUntil, setPollUntil] = useState(0);
  const list = useQuery({
    queryKey: key,
    queryFn: () => api.get<S["MirrorDto"][]>(base),
    refetchInterval: (q) => (q.state.data?.some(firstAwaited) ? 1000 : Date.now() < pollUntil ? 2000 : false),
  });
  const [form, setForm] = useState<MirrorForm>(NEW_MIRROR);
  const [adding, setAdding] = useState(false);
  // the one the window made, and whether it is at its second step: how its first update goes
  const [made, setMade] = useState<number | null>(null);
  const [sent, setSent] = useState(false);
  const mine = list.data?.find((m) => m.id === made);
  const works = !!mine?.last_success_at;
  const refused = !works && !!mine?.last_error;
  // what was agreed to: asked again only once it changed
  const agreed = useRef("");
  const fresh = useJustAdded();
  const [error, setError] = useState<unknown>(null);
  const close = () => {
    // refused, it never worked: nothing is left of it, a read-only repository least of all
    if (refused && !add.isPending) act.mutate(() => api.del(`${base}/${made}`));
    setAdding(false);
    setSent(false);
    setMade(null);
    setForm(NEW_MIRROR);
    setError(null);
    agreed.current = "";
  };
  const done = (list: S["MirrorDto"][]) => {
    setPollUntil(Date.now() + 30_000);
    qc.setQueryData(key, list);
    qc.invalidateQueries({ queryKey: ["project", ctx.p.id] });
  };
  const add = useMutation({
    mutationFn: async () => {
      // corrected, or tried again: in place of the one that was refused
      if (made != null) {
        await api.del(`${base}/${made}`);
        setMade(null);
      }
      return api.post<S["MirrorDto"][]>(base, { ...form, interval_minutes: Number(form.interval_minutes) });
    },
    onMutate: () => setError(null),
    onSuccess: (l) => {
      // the newest one: the server writes an address its own way
      const id = Math.max(...l.map((m) => m.id));
      fresh.mark(id);
      if (adding) {
        setMade(id);
        setSent(true);
      }
      done(l);
    },
    onError: (e) => {
      setSent(false);
      setError(e);
      void list.refetch();
    },
  });
  // what came with the first pull: a project that was empty has branches
  useEffect(() => {
    if (works) void qc.invalidateQueries({ queryKey: ["project", ctx.p.id] });
  }, [works, qc, ctx.p.id]);
  // each button passes its own request
  const act = useMutation({ mutationFn: (call: () => Promise<S["MirrorDto"][]>) => call(), onSuccess: done, onError: setError });
  const pulling = list.data?.some((m) => m.direction === "pull" && m.id !== made);
  const submit = async () => {
    const pull = form.direction === "pull";
    const what = [form.direction, form.url.trim(), form.only_protected].join(" ");
    const ok = agreed.current === what || (await confirm({
      title: t(pull ? "mirrors.pull_ask" : "mirrors.push_ask"),
      body: pull
        ? t("mirrors.pull_body")
        : form.only_protected
          ? t("mirrors.push_protected_body")
          : t("mirrors.push_body"),
      action: t(pull ? "mirrors.pull_do" : "mirrors.push_do"),
      danger: pull ? !ctx.p.empty_repo : !form.only_protected,
    }));
    if (!ok) return;
    agreed.current = what;
    add.mutate();
  };
  return (
    <ListSection
      id="mirroring"
      title={t("nav:settings_sections.mirroring")}
      description={t("mirrors.description")}
      add={t("mirrors.add")}
      adding={adding}
      onClose={close}
      onAdd={() => setAdding(true)}
      steps={{ names: [t("mirrors.step_settings"), t("mirrors.step_update")], at: sent ? 1 : 0 }}
      keep={refused || add.isPending}
      form={
      sent ? (
        <FirstUpdate m={add.isPending ? undefined : mine} form={form} empty={ctx.p.empty_repo} onClose={close} onAgain={() => add.mutate()} onBack={() => setSent(false)} />
      ) : (
      <form
        className="stack"
        aria-label={t("mirrors.new")}
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <ErrorBox error={error} />
        <Segmented
          label={t("mirrors.direction")}
          value={form.direction}
          onChange={(direction) => setForm({ ...form, direction })}
          options={[
            { value: "push", label: t("mirrors.push_to") },
            { value: "pull", label: t("mirrors.pull_from"), disabled: pulling, hint: pulling ? t("mirrors.already_pull") : undefined },
          ]}
        />
        <Field
          label={t("mirrors.address")}
          hint={`${t("mirrors.address_hint")}${ctx.p.object_format === "sha256" ? ` ${t("mirrors.sha256_hint")}` : ""}`}
        >
          <input value={form.url} {...AS_TYPED} onChange={(e) => setForm({ ...form, url: e.target.value })} placeholder="https://github.com/owner/repository.git" />
        </Field>
        <div className="grid2">
          <Field label={t("mirrors.username")} hint={t("mirrors.username_hint")}>
            <input value={form.username} autoComplete="off" {...AS_TYPED} onChange={(e) => setForm({ ...form, username: e.target.value })} />
          </Field>
          <SecretField label={t("mirrors.token")} hint={t(form.direction === "push" ? "mirrors.token_push_hint" : "mirrors.token_pull_hint")} whose="projects" autoComplete="off" value={form.token} onChange={(e) => setForm({ ...form, token: e.target.value })} />
        </div>
        {form.direction === "pull" ? (
          <div className="row wrap">
            <Select label={t("mirrors.how_often")} value={form.interval_minutes} onChange={(v) => setForm({ ...form, interval_minutes: v })} options={MIRROR_INTERVALS.map((value) => ({ value, label: value === "15" ? t("interval.minutes", { minutes: value }) : everyHours(Number(value) / 60) }))} style={{ maxWidth: 220 }} />
            <label className="check grow">
              <input type="checkbox" checked={form.trigger_pipelines} onChange={(e) => setForm({ ...form, trigger_pipelines: e.target.checked })} />
              {t("mirrors.run_pipelines")}
            </label>
          </div>
        ) : (
          <label className="check">
            <input type="checkbox" checked={form.only_protected} onChange={(e) => setForm({ ...form, only_protected: e.target.checked })} />
            <span>
              {t("mirrors.only_protected")} <span className="faint small">· {t("mirrors.nothing_deleted")}</span>
            </span>
          </label>
        )}
        <FormActions label={t("common:pager.next")} disabled={!form.url.trim()} busy={add.isPending} onCancel={close} />
      </form>
      )
      }
    >
      {!adding && <ErrorBox error={error} />}
      <Q q={list}>
        {(mirrors) =>
          mirrors.length === 0 ? (
            <EmptyRow>{t("mirrors.empty")}</EmptyRow>
          ) : (
            <div className="list">
              {mirrors.map((m) => (
                <div className={"item mirror-row" + fresh.fresh(m.id)} key={m.id}>
                  <Badge>{t(m.direction === "pull" ? "mirrors.pull" : "mirrors.push")}</Badge>
                  <div className="grow" style={{ minWidth: 0 }}>
                    <div className="mono small ellipsis">{m.url}</div>
                    <div className="small">
                      {!m.enabled ? (
                        <span className="faint">{t("mirrors.paused")}</span>
                      ) : m.last_error ? (
                        <span className="error-text" title={m.last_error}>
                          {t("mirrors.failed", { when: m.last_update_at ? ago(m.last_update_at) : "", error: m.last_error })}
                        </span>
                      ) : m.last_success_at ? (
                        <span className="faint">{t("mirrors.updated", { when: ago(m.last_success_at) })}</span>
                      ) : (
                        <span className="faint">{t("mirrors.waiting")}</span>
                      )}
                      <span className="faint">
                        {m.direction === "pull" ? ` · ${mirrorEvery(m.interval_minutes)}` : ""}
                        {m.only_protected ? ` · ${t("mirrors.protected")}` : ""}
                        {m.trigger_pipelines ? ` · ${t("mirrors.pipelines")}` : ""}
                        {m.has_token ? "" : ` · ${t("mirrors.no_token")}`}
                      </span>
                    </div>
                  </div>
                  <div className="mirror-actions">
                    <button className="btn small" disabled={!m.enabled} onClick={() => act.mutate(() => api.post(`${base}/${m.id}/update`, {}))}>
                      {t("mirrors.update_now")}
                    </button>
                    <button className="btn small" onClick={() => act.mutate(() => api.put(`${base}/${m.id}`, { enabled: !m.enabled }))}>
                      {t(m.enabled ? "mirrors.pause" : "mirrors.resume")}
                    </button>
                    <button
                      className="icon-btn"
                      title={t("common:actions.delete")}
                      aria-label={t("mirrors.delete_url", { url: m.url })}
                      onClick={async () => {
                        const ok = await confirm({
                          title: t(m.direction === "pull" ? "mirrors.delete_pull_title" : "mirrors.delete_push_title", { url: m.url }),
                          body: t(m.direction === "pull" ? "mirrors.delete_pull_body" : "mirrors.delete_push_body"),
                          action: t("mirrors.delete"),
                          danger: true,
                        });
                        if (ok) act.mutate(() => api.del(`${base}/${m.id}`));
                      }}
                    >
                      <Trash2 size={15} />
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )
        }
      </Q>
    </ListSection>
  );
}
