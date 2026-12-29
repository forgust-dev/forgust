import { useState, type FormEvent } from "react";
import { Link, Navigate, useLocation, useNavigate } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "../api/query";
import { ArrowRight, AtSign, CalendarDays, FolderGit2, Network, Plus, Users } from "lucide-react";
import { fetchers, keys } from "../prefetch";
import { api, type S } from "../api/client";
import { menu } from "../locales/en/nav.json";
import { ago, size } from "../words";
import { Avatar, Badge, Section, Empty, ErrorBox, Field, LevelSelect, NotFound, Q, VISIBILITY_OPTIONS, VisibilitySelect, ListHead, SearchField, Tile, QuotaBar, UserLink, useFormRun, levelMark } from "../components/ui";
import { AS_TYPED, Select } from "../components/controls";
import { SaveRow, SettingSwitch, useHashSection, useSaved } from "../components/settings";
import { usePrompt } from "../shell/dialog";
import { KeepNav, useSetNav } from "../shell/nav";
import { groupSettingsItems } from "../shell/navItems";
import { MenuPage, useMenuPage } from "../shell/Phone";
import { groupSettingsPage, groupSettingsSections, movedTo, settingsPath, settingsTitle } from "./project/settingsPages";
import { Members, PlaceField } from "../components/Members";
import { GroupRow, ProjectRow, ProjectStateBadges } from "./Dashboard";
import { VisibilityBadge } from "../components/visibility";
import { AvatarUpload } from "../components/AvatarUpload";
import { chunk } from "../lazy";
import { withWords } from "../i18n";

// what one of its pages alone shows loads with that page's first visit: a group opens sooner without it
const analytics = chunk(withWords(["analytics", "ci", "code", "mergeRequests", "smartView"], () => import("./project/Analytics")));
const Analytics = analytics.page((m) => m.Analytics);
const variables = chunk(() => import("./project/ci/Settings"));
const VariablesPanel = variables.page((m) => m.VariablesPanel);
const runners = chunk(() => import("./project/ci/Runners"));
const RunnersPanel = runners.page((m) => m.RunnersPanel);
const machines = chunk(() => import("../components/MachineAccess"));
const MachineAccess = machines.page((m) => m.MachineAccess);
const webhooks = chunk(() => import("../components/Webhooks"));
const Webhooks = webhooks.page((m) => m.Webhooks);

/** Which, by what follows `/-/` in the page's address: asked for before it renders. */
export const sectionCode = (rest: string): Promise<unknown> =>
  Promise.all((/^analytics(\/|$)/.test(rest) ? [analytics] : rest === "settings/ci_cd" ? [variables, runners] : rest === "settings/machine_access" ? [machines] : rest === "settings/integrations" ? [webhooks] : []).map((c) => c.preload()));
type AnalyticsTab = import("./project/Analytics").AnalyticsTab;

export function GroupPage({ id, rest }: { id: number; fullPath: string; rest: string }) {
  const { t } = useTranslation("group");
  const g = useQuery({ queryKey: keys.group(id), queryFn: () => fetchers.group(id) });
  return (
    <div className="page">
      {g.isLoading && <KeepNav />}
      <Q q={g}>
        {(group) => {
          const [tab, ...more] = rest.split("/");
          return (
            <>
              <GroupNav group={group} tab={tab} more={more} />
              {tab === "" && (
                // as a project's page: the name, what it is under it, its facts in cards beside the list
                <div className="page-head repo-head">
                  <div className="row wrap" style={{ gap: 12 }}>
                    <Tile name={group.name} src={group.avatar_url} group big />
                    <h1 style={{ margin: 0 }}>{group.name}</h1>
                    <VisibilityBadge v={group.visibility} />
                    {group.is_org && <span className="pill">{t("head.organization")}</span>}
                    <span className="grow" />
                    {group.access_level !== "none" && <Badge>{levelMark(group.access_level)}</Badge>}
                  </div>
                  {group.description && <p className="repo-desc">{group.description}</p>}
                </div>
              )}
              {tab === "" && (
                <div className="repo-layout group-layout">
                  <div className="repo-main">
                    <Overview group={group} />
                  </div>
                  <GroupAbout group={group} />
                </div>
              )}
              {tab === "analytics" &&
                (group.kind === "group" && more.length <= 1 && ["", "ci", "projects"].includes(more[0] ?? "") ? (
                  <Analytics scope={{ api: `/groups/${id}`, web: `/${group.full_path}` }} tab={(more[0] || "health") as AnalyticsTab} />
                ) : (
                  <NotFound />
                ))}
              {tab === "members" && (
                <Members
                  base={`/groups/${id}`}
                  canManage={group.can_admin || group.access_level === "maintainer"}
                  kind="group"
                  path={group.full_path}
                  sub={t("head.members_sub", { group: group.name })}
                />
              )}
              {tab === "settings" && (group.can_admin && more.length <= 1 ? <GroupSettings group={group} page={more[0] ?? ""} /> : <NotFound />)}
              {!["", "analytics", "members", "settings"].includes(tab) && <NotFound />}
            </>
          );
        }}
      </Q>
    </div>
  );
}

function GroupNav({ group, tab, more }: { group: S["GroupDetail"]; tab: string; more: string[] }) {
  // what the menu calls them, in English: the breadcrumbs say it as the menu does (Shell.tsx)
  const crumbs: { label: string; to?: string }[] = tab === "members" ? [{ label: menu.members }] : tab === "analytics" ? [{ label: menu.analytics }] : [];
  if (tab === "settings") {
    // its pages under Settings, as a project's
    const page = more.length === 1 ? groupSettingsPage(group, more[0]) : undefined;
    crumbs.push({ label: menu.settings, to: `/${group.full_path}/-/settings` });
    if (page) crumbs.push({ label: page.label });
  }
  useSetNav({ kind: "group", group, crumbs }, [group, tab, more.join("/")]);
  return null;
}

const useSubgroups = (group: S["GroupDetail"]) =>
  useQuery({ queryKey: ["subgroups", group.id], queryFn: () => api.get<S["GroupDto"][]>(`/groups/${group.id}/subgroups`), enabled: group.kind === "group" });
const useGroupProjects = (group: S["GroupDetail"]) =>
  useQuery({ queryKey: ["group-projects", group.id], queryFn: () => api.get<S["ProjectDto"][]>(`/groups/${group.id}/projects`) });

/**
 * How each project is doing, as on its own page: the latest pipeline of its
 * default branch, and its open merge requests. One request for the list (the
 * server reports on its first, most active projects).
 */
function useProjectStates(group: S["GroupDetail"]) {
  const q = useQuery({
    queryKey: ["group-project-states", group.id],
    queryFn: () => api.get<S["ProjectState"][]>(`/groups/${group.id}/project_states`),
    retry: false,
    staleTime: 30_000,
  });
  const byId = new Map((q.data ?? []).map((s) => [s.project_id, s]));
  return (p: S["ProjectDto"]) => <ProjectStateBadges p={p} st={byId.get(p.id)} />;
}

/** The group's facts, as a project's right column: people, projects, age. */
function GroupAbout({ group }: { group: S["GroupDetail"] }) {
  const { t } = useTranslation(["group", "nav"]);
  const web = `/${group.full_path}`;
  // the members page's request; a non-member may not see them
  const members = useQuery({ queryKey: ["members", `/groups/${group.id}`], queryFn: () => api.get<S["MemberDto"][]>(`/groups/${group.id}/members`), retry: false });
  // and who the groups above bring: they reach it too
  const inherited = useQuery({
    queryKey: ["members", `/groups/${group.id}`, "inherited"],
    queryFn: () => api.get<S["InheritedMemberDto"][]>(`/groups/${group.id}/members/inherited`),
    retry: false,
    enabled: group.kind === "group",
  });
  const projects = useGroupProjects(group);
  const subgroups = useSubgroups(group);
  const people = [...(members.data ?? []), ...(inherited.data ?? [])].filter((m) => m.user_type === "human");
  return (
    <aside className="repo-about" aria-label={t("about.label", { group: group.name })}>
      <section className="side-card">
        <h2>{t("about.title")}</h2>
        <ul>
          {members.data && (
            <li>
              <Users size={15} />
              {group.kind === "group" ? <Link to={`${web}/-/members`}>{t("about.members", { count: people.length })}</Link> : <span>{t("about.members", { count: people.length })}</span>}
            </li>
          )}
          {projects.data && (
            <li>
              <FolderGit2 size={15} />
              <span>{t("about.projects", { count: projects.data.length })}</span>
            </li>
          )}
          {(subgroups.data?.length ?? 0) > 0 && (
            <li>
              <Network size={15} />
              <span>{t("about.subgroups", { count: subgroups.data!.length })}</span>
            </li>
          )}
          <li>
            <AtSign size={15} />
            <span className="mono">{group.full_path}</span>
          </li>
          <li>
            <CalendarDays size={15} />
            <span>{t("about.created", { when: ago(group.created_at) })}</span>
          </li>
        </ul>
      </section>
      {people.length > 0 && (
        <section className="side-card">
          <h2>{t("nav:menu.members")}</h2>
          <ul className="side-people">
            {people.slice(0, 8).map((m) => (
              <li key={m.user_id}>
                <Avatar name={m.name || m.username} username={m.username} />
                <UserLink username={m.username} className="grow ellipsis">
                  {m.name || m.username}
                </UserLink>
                <span className="faint small">{levelMark(m.access_level)}</span>
              </li>
            ))}
          </ul>
          {people.length > 8 && group.kind === "group" && (
            <Link className="side-more" to={`${web}/-/members`}>
              {t("about.all_members", { count: people.length })} <ArrowRight size={14} />
            </Link>
          )}
        </section>
      )}
    </aside>
  );
}

function Overview({ group }: { group: S["GroupDetail"] }) {
  const { t } = useTranslation(["group", "nav"]);
  const [search, setSearch] = useState("");
  const subgroups = useSubgroups(group);
  const projects = useGroupProjects(group);
  const stateOf = useProjectStates(group);
  const match = (s: string) => s.toLowerCase().includes(search.toLowerCase());
  const subs = (subgroups.data ?? []).filter((g) => match(g.name) || match(g.full_path));
  // nothing in it: nothing to filter
  const empty = projects.data?.length === 0 && (subgroups.data?.length ?? 0) === 0;
  return (
    <div className="stack list-page">
      <div className="list-toolbar plain">
        {!empty && <SearchField value={search} onChange={setSearch} placeholder={t("list.filter")} />}
        <div className="toolbar-end">
          {group.can_create_subgroup && (
            <Link className="btn" to={`/new/group?parent=${group.id}`}>
              <Plus size={14} /> {t("nav:new.subgroup")}
            </Link>
          )}
          {group.can_create_project && (
            <Link className="btn primary" to={`/new/project?namespace=${encodeURIComponent(group.full_path)}`}>
              <Plus size={14} /> {t("nav:new.project")}
            </Link>
          )}
        </div>
      </div>
      <Q q={projects}>
        {(all) => {
          const list = all.filter((p) => match(p.name) || match(p.full_path) || match(p.description));
          if (list.length === 0 && subs.length === 0)
            return <Empty>{search ? t("list.no_match", { term: search }) : t(group.kind === "group" ? "list.empty_group" : "list.empty_namespace")}</Empty>;
          return (
            <div className="list rows">
              {subs.map((g) => (
                <GroupRow key={`g${g.id}`} g={g} />
              ))}
              {list.map((p) => (
                <ProjectRow key={p.id} p={p} aside={stateOf(p)} />
              ))}
            </div>
          );
        }}
      </Q>
    </div>
  );
}

/**
 * A settings page of a group, as a project's: `settings` (general, on a phone the list of them all) or
 * `settings/<page>` (`groupSettingsPages`). An old link to a section of the single page they were
 * (`settings#webhooks`) leads to the page holding it now.
 */
function GroupSettings({ group, page }: { group: S["GroupDetail"]; page: string }) {
  const { t } = useTranslation(["group", "nav", "settings"]);
  useHashSection();
  const { hash } = useLocation();
  const found = groupSettingsPage(group, page);
  const moved = found && movedTo(groupSettingsSections(group), found.slug, hash);
  const all = useMenuPage(moved ?? page, `/${group.full_path}/-/${settingsPath("")}`);
  if (!found) return <NotFound />;
  if (moved != null) return <Navigate to={`/${group.full_path}/-/settings/${moved}`} replace />;
  if (all) return <MenuPage title={t("nav:menu.settings")} pages={groupSettingsItems(group)} />;
  switch (found.slug) {
    case "":
      return <GroupGeneralSettings group={group} />;
    case "organization":
      return <GroupOrganizationSettings group={group} />;
    case "ci_cd":
      return (
        <div className="stack settings-page">
          <ListHead title={settingsTitle("ci_cd")} sub={t("ci_cd.sub")} />
          <RunnersPanel list={`/groups/${group.id}/runners`} create={`/groups/${group.id}/runners`} note={t("ci_cd.runners_note")} />
          <VariablesPanel base={`/groups/${group.id}`} />
        </div>
      );
    case "automation":
      return (
        <div className="stack settings-page">
          <ListHead title={settingsTitle("automation")} sub={t("automation.sub")} />
          <Section
            id="dependency-updates"
            title={t("nav:settings_sections.dependency_updates")}
            description={t("automation.updates_description")}
          >
            <GroupDependencyUpdates groupId={group.id} />
          </Section>
          <Section
            id="security-scanning"
            title={t("nav:settings_sections.security_scanning")}
            description={t("automation.scanning_description")}
          >
            <GroupSecurityScanning groupId={group.id} />
          </Section>
        </div>
      );
    case "machine_access":
      return (
        <div className="stack settings-page">
          <ListHead title={settingsTitle("machine_access")} sub={t("settings:machine_access.group_sub")} />
          <MachineAccess
            description={t("settings:machine_access.group_description")}
            place={{
              base: `/groups/${group.id}`,
              // not words: the part to replace
              httpUrl: `${group.web_url}/PROJECT.git`,
              registry: group.registry && { host: group.registry.host, image: `${group.registry.image}/PROJECT` },
              packages: group.packages?.python,
              apiUrl: `${window.location.origin}/api/v1/groups/${group.id}`,
              bots: group.kind === "group",
            }}
          />
        </div>
      );
    case "integrations":
      return (
        <div className="stack settings-page">
          <ListHead title={settingsTitle("integrations")} sub={t("integrations.about")} />
          <Webhooks base={`/groups/${group.id}`} title={t("nav:settings_sections.webhooks")} description={t("integrations.webhooks")} />
        </div>
      );
  }
}

/** A form's Save on a settings page: "Saved" beside it, its button grey again; what went wrong above the page's sections. */
function useSave() {
  const qc = useQueryClient();
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<unknown>(null);
  const save = (which: string, send: () => Promise<unknown>, done: () => void) => async (e: FormEvent) => {
    e.preventDefault();
    setBusy(which);
    setError(null);
    try {
      await send();
      done();
      void qc.invalidateQueries();
    } catch (err) {
      setError(err);
    } finally {
      setBusy(null);
    }
  };
  return { busy, error, save };
}

/** Its picture, name and visibility, where it lives, and the Danger zone, which ends the page. */
function GroupGeneralSettings({ group }: { group: S["GroupDetail"] }) {
  const { t } = useTranslation(["group", "common", "nav"]);
  const qc = useQueryClient();
  const nav = useNavigate();
  const prompt = usePrompt();
  // the form's Save stays grey until something in it changes
  const general = useSaved({ name: group.name, description: group.description, visibility: group.visibility });
  const g = general.value;
  const [path, setPath] = useState(group.path);
  const [parent, setParent] = useState("");
  const { busy, error: saveError, save } = useSave();
  const { run, msg, error } = useFormRun(() => qc.invalidateQueries());
  const remove = async () => {
    const typed = await prompt({
      title: t("danger.ask", { group: group.full_path }),
      body: t("danger.ask_body"),
      action: t("danger.delete"),
      danger: true,
      input: { label: t("danger.confirm", { group: group.full_path }), match: group.full_path, mono: true },
    });
    if (typed === null) return;
    await run(async () => {
      await api.del(`/groups/${group.id}`);
      nav("/");
    }, t("danger.deleted"))();
  };

  return (
    <div className="stack settings-page">
      <ListHead title={settingsTitle("")} sub={t("general.sub", { group: group.name })} />
      <ErrorBox error={error ?? saveError} />
      {msg && <div className="alert ok">{msg}</div>}
      <Section id="picture" title={t("nav:settings_sections.picture")} description={t("general.picture")}>
        <AvatarUpload
          preview={<Tile name={group.name} src={group.avatar_url} group big />}
          path={`/groups/${group.id}/avatar`}
          hasOne={!!group.avatar_url}
          onChanged={() => qc.invalidateQueries({ queryKey: ["group", group.id] })}
          what={t("general.picture_where")}
        />
      </Section>
      <Section id="general" title={t("general.title")} description={t("general.description")}>
        <form className="stack" onSubmit={save("general", () => api.put(`/groups/${group.id}`, g), () => general.done())}>
          <Field label={t("general.name")}>
            <input value={g.name} onChange={(e) => general.set({ ...g, name: e.target.value })} />
          </Field>
          <Field label={t("common:create.description")}>
            <textarea rows={3} value={g.description} onChange={(e) => general.set({ ...g, description: e.target.value })} />
          </Field>
          <Field label={t("common:create.visibility")} hint={t("general.visibility_hint")}>
            <VisibilitySelect value={g.visibility} onChange={(v) => general.set({ ...g, visibility: v })} />
          </Field>
          <SaveRow dirty={general.dirty} busy={busy === "general"} saved={general.saved} />
        </form>
      </Section>
      <Section id="path" title={t("nav:settings_sections.path")} description={t("place.description")}>
        <div className="stack">
          <form
            className="stack"
            onSubmit={run(async () => {
              const moved = await api.post<S["GroupDto"]>(`/groups/${group.id}/path`, { path });
              nav(`/${moved.full_path}/-/${settingsPath("")}`, { replace: true });
            }, t("place.changed"))}
          >
            <Field label={t("place.path")} hint={t("place.path_hint")}>
              <input value={path} {...AS_TYPED} onChange={(e) => setPath(e.target.value)} />
            </Field>
            <div>
              <button className="btn" disabled={!path.trim() || path === group.path}>
                {t("place.change")}
              </button>
            </div>
          </form>
          <form
            className="stack"
            onSubmit={run(async () => {
              let parentId: number | null = null;
              if (parent) parentId = (await fetchers.pathResolve(parent)).id;
              const moved = await api.post<S["GroupDto"]>(`/groups/${group.id}/transfer`, { parent_id: parentId });
              nav(`/${moved.full_path}/-/${settingsPath("")}`, { replace: true });
            }, t("place.moved"))}
          >
            <Field label={t("place.move_to")} hint={t("place.move_hint")}>
              {/* not where it is, nor under itself */}
              <PlaceField
                value={parent}
                onChange={setParent}
                leaveOut={(to) => to === group.full_path || to.startsWith(`${group.full_path}/`) || to === group.full_path.slice(0, Math.max(0, group.full_path.lastIndexOf("/")))}
              />
            </Field>
            <div>
              <button className="btn">{t(parent.trim() ? "place.move" : "place.make_organization")}</button>
            </div>
          </form>
        </div>
      </Section>
      <Section id="danger-zone" title={t("nav:settings_sections.danger_zone")} description={t("danger.description")} danger>
        <div className="danger-rows">
          <div className="danger-row">
            <div className="grow">
              <strong>{t("danger.title")}</strong>
              <p className="small muted">{t("danger.text")}</p>
            </div>
            <button className="btn danger" onClick={remove}>
              {t("danger.delete")}
            </button>
          </div>
        </div>
      </Section>
    </div>
  );
}

/** An organization's rules for everything in it, and what its projects keep. */
function GroupOrganizationSettings({ group }: { group: S["GroupDetail"] }) {
  const { t } = useTranslation(["group", "nav"]);
  // the form's Save stays grey until something in it changes
  const policy = useSaved({
    max_visibility: group.policy?.max_visibility ?? "",
    require_two_factor: group.policy?.require_two_factor ?? false,
    project_creation_level: group.policy?.project_creation_level ?? "maintainer",
    subgroup_creation_level: group.policy?.subgroup_creation_level ?? "owner",
  });
  const pol = policy.value;
  const { busy, error, save } = useSave();
  return (
    <div className="stack settings-page">
      <ListHead title={settingsTitle("organization")} sub={t("policy.sub")} />
      <ErrorBox error={error} />
      <Section id="policy" title={t("nav:settings_sections.policy")} description={t("policy.description")}>
        <form className="stack" onSubmit={save("policy", () => api.put(`/groups/${group.id}/policy`, { ...pol, max_visibility: pol.max_visibility || null }), () => policy.done())}>
          <Field label={t("policy.max_visibility")} hint={t("policy.max_visibility_hint")}>
            <Select
              value={pol.max_visibility}
              onChange={(v) => policy.set({ ...pol, max_visibility: v })}
              options={[{ value: "", label: t("policy.no_limit") }, ...VISIBILITY_OPTIONS.map(({ value, label }) => ({ value, label }))]}
            />
          </Field>
          <label className="check">
            <input type="checkbox" checked={pol.require_two_factor} onChange={(e) => policy.set({ ...pol, require_two_factor: e.target.checked })} />
            {t("policy.two_factor")}
          </label>
          <div className="grid2">
            <Field label={t("policy.create_projects")}>
              <LevelSelect value={pol.project_creation_level} onChange={(v) => policy.set({ ...pol, project_creation_level: v })} levels={["developer", "maintainer", "owner"]} />
            </Field>
            <Field label={t("policy.create_subgroups")}>
              <LevelSelect value={pol.subgroup_creation_level} onChange={(v) => policy.set({ ...pol, subgroup_creation_level: v })} levels={["maintainer", "owner"]} />
            </Field>
          </div>
          <SaveRow dirty={policy.dirty} busy={busy === "policy"} saved={policy.saved} label={t("policy.save")} />
        </form>
      </Section>
      <Section id="storage" title={t("nav:settings_sections.storage")} description={t("storage.description")}>
        <GroupStorage groupId={group.id} />
      </Section>
    </div>
  );
}

function GroupDependencyUpdates({ groupId }: { groupId: number }) {
  const { t } = useTranslation("group");
  return (
    <GroupToggle<S["GroupRenovateStatus"]>
      url={`/groups/${groupId}/renovate`}
      queryKey={["group-renovate", groupId]}
      label={t("automation.updates_switch")}
      said={(on, r) => (on ? t("automation.turned_on", { count: r.turned_on }) : t("automation.updates_off"))}
      unavailable={t("automation.updates_unavailable")}
    />
  );
}

/** A group-wide default for a built-in feature: new projects and those that never chose. */
function GroupToggle<R>({
  url,
  queryKey,
  label,
  said,
  unavailable,
}: {
  url: string;
  queryKey: unknown[];
  label: string;
  said: (on: boolean, r: R) => string;
  unavailable?: string;
}) {
  const qc = useQueryClient();
  const q = useQuery({ queryKey, queryFn: () => api.get<{ enabled: boolean; available?: boolean }>(url) });
  // what the flip did to the projects, under the switch
  const [msg, setMsg] = useState<string | null>(null);
  const set = async (enabled: boolean) => {
    setMsg(null);
    setMsg(said(enabled, await api.put<R>(url, { enabled })));
    void qc.invalidateQueries({ queryKey });
  };
  return (
    <Q q={q}>
      {(s) =>
        s.available === false ? (
          <div className="muted small">{unavailable}</div>
        ) : (
          <div className="stack" style={{ gap: 6 }}>
            {/* one switch: saved as it flips */}
            <SettingSwitch checked={s.enabled} onSave={set}>
              {label}
            </SettingSwitch>
            {msg && <p className="small muted" style={{ margin: 0 }}>{msg}</p>}
          </div>
        )
      }
    </Q>
  );
}

function GroupStorage({ groupId }: { groupId: number }) {
  const { t } = useTranslation("group");
  const q = useQuery({ queryKey: ["group-storage", groupId], queryFn: () => api.get<S["GroupStorageUse"]>(`/groups/${groupId}/storage`) });
  return (
    <Q q={q}>
      {(u) =>
        u.quota ? (
          <div className="stack">
            <QuotaBar label={t("storage.quota", { group: u.namespace })} used={u.used} quota={u.quota} />
            <p className="small muted" style={{ margin: 0 }}>
              {t("storage.full", { group: u.namespace })}
            </p>
          </div>
        ) : (
          <p className="small" style={{ margin: 0 }}>
            <Trans t={t} i18nKey="storage.no_quota" values={{ group: u.namespace, size: size(u.used) }} components={{ strong: <strong /> }} />
          </p>
        )
      }
    </Q>
  );
}

function GroupSecurityScanning({ groupId }: { groupId: number }) {
  const { t } = useTranslation("group");
  return (
    <GroupToggle<{ projects_turned_on: number }>
      url={`/groups/${groupId}/security/scanning`}
      queryKey={["group-scanning", groupId]}
      label={t("automation.scanning_switch")}
      said={(on, r) => (on ? t("automation.turned_on", { count: r.projects_turned_on }) : t("automation.scanning_off"))}
    />
  );
}

