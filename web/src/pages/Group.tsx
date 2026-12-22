import { Suspense, useState, type FormEvent } from "react";
import { Link, Navigate, useLocation, useNavigate } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, AtSign, CalendarDays, FolderGit2, Network, Plus, Users } from "lucide-react";
import { fetchers, keys } from "../prefetch";
import { api, bytes, plural, timeAgo, type S } from "../api/client";
import { Avatar, Badge, Section, Empty, ErrorBox, Field, LevelSelect, NotFound, Q, Spinner, VISIBILITY_OPTIONS, VisibilitySelect, ListHead, SearchField, Tile, QuotaBar, UserLink, useFormRun } from "../components/ui";
import { AS_TYPED, Select } from "../components/controls";
import { SaveRow, SettingSwitch, useHashSection, useSaved } from "../components/settings";
import { usePrompt } from "../shell/dialog";
import { KeepNav, useSetNav } from "../shell/nav";
import { useTopOnSwitch } from "../shell/scroll";
import { groupSettingsPages, groupSettingsSections } from "./project/settingsPages";
import { VariablesPanel } from "./project/ci/Settings";
import { RunnersPanel } from "./project/ci/Runners";
import { Members, PlaceField } from "../components/Members";
import { AccessTokens, DeployTokens } from "../components/Tokens";
import { Webhooks } from "../components/Webhooks";
import { GroupRow, ProjectRow, ProjectStateBadges, Visibility } from "./Dashboard";
import { AvatarUpload } from "../components/AvatarUpload";
import { chunk } from "../lazy";

// the charts load with the first visit of a group's analytics
const analytics = chunk(() => import("./project/Analytics"));
const Analytics = analytics.page((m) => m.Analytics);
type AnalyticsTab = import("./project/Analytics").AnalyticsTab;

export function GroupPage({ id, rest }: { id: number; fullPath: string; rest: string }) {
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
                    <span className="pill">
                      <Visibility v={group.visibility} />
                    </span>
                    {group.is_org && <span className="pill">Organization</span>}
                    <span className="grow" />
                    {group.access_level !== "none" && <Badge>{group.access_level}</Badge>}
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
                  <Suspense fallback={<Spinner page />}>
                    <Analytics scope={{ api: `/groups/${id}`, web: `/${group.full_path}` }} tab={(more[0] || "health") as AnalyticsTab} />
                  </Suspense>
                ) : (
                  <NotFound />
                ))}
              {tab === "members" && (
                <Members
                  base={`/groups/${id}`}
                  canManage={group.can_admin || group.access_level === "maintainer"}
                  kind="group"
                  path={group.full_path}
                  sub={`Who can reach ${group.name} and its projects, and what they can do.`}
                />
              )}
              {tab === "settings" && (group.can_admin && more.length <= 1 ? <GroupSettings group={group} page={more[0] ?? ""} /> : <NotFound />)}
            </>
          );
        }}
      </Q>
    </div>
  );
}

function GroupNav({ group, tab, more }: { group: S["GroupDetail"]; tab: string; more: string[] }) {
  const crumbs: { label: string; to?: string }[] = tab === "members" ? [{ label: "Members" }] : tab === "analytics" ? [{ label: "Analytics" }] : [];
  if (tab === "settings") {
    // its pages under Settings, as a project's
    const page = more.length === 1 ? groupSettingsPages(group).find((s) => s.slug === more[0]) : undefined;
    crumbs.push({ label: "Settings", to: `/${group.full_path}/-/settings` });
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
    <aside className="repo-about" aria-label={`About ${group.name}`}>
      <section className="side-card">
        <h2>About</h2>
        <ul>
          {members.data && (
            <li>
              <Users size={15} />
              {group.kind === "group" ? <Link to={`${web}/-/members`}>{plural(people.length, "member")}</Link> : <span>{plural(people.length, "member")}</span>}
            </li>
          )}
          {projects.data && (
            <li>
              <FolderGit2 size={15} />
              <span>{plural(projects.data.length, "project")}</span>
            </li>
          )}
          {(subgroups.data?.length ?? 0) > 0 && (
            <li>
              <Network size={15} />
              <span>{plural(subgroups.data!.length, "subgroup")}</span>
            </li>
          )}
          <li>
            <AtSign size={15} />
            <span className="mono">{group.full_path}</span>
          </li>
          <li>
            <CalendarDays size={15} />
            <span>Created {timeAgo(group.created_at)}</span>
          </li>
        </ul>
      </section>
      {people.length > 0 && (
        <section className="side-card">
          <h2>Members</h2>
          <ul className="side-people">
            {people.slice(0, 8).map((m) => (
              <li key={m.user_id}>
                <Avatar name={m.name || m.username} username={m.username} />
                <UserLink username={m.username} className="grow ellipsis">
                  {m.name || m.username}
                </UserLink>
                <span className="faint small">{m.access_level}</span>
              </li>
            ))}
          </ul>
          {people.length > 8 && group.kind === "group" && (
            <Link className="side-more" to={`${web}/-/members`}>
              All {people.length} members <ArrowRight size={14} />
            </Link>
          )}
        </section>
      )}
    </aside>
  );
}

function Overview({ group }: { group: S["GroupDetail"] }) {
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
        {!empty && <SearchField value={search} onChange={setSearch} placeholder="Filter subgroups and projects" />}
        <div className="spacer" />
        {group.can_create_subgroup && (
          <Link className="btn" to={`/new/group?parent=${group.id}`}>
            <Plus size={14} /> New subgroup
          </Link>
        )}
        {group.can_create_project && (
          <Link className="btn primary" to={`/new/project?namespace=${encodeURIComponent(group.full_path)}`}>
            <Plus size={14} /> New project
          </Link>
        )}
      </div>
      <Q q={projects}>
        {(all) => {
          const list = all.filter((p) => match(p.name) || match(p.full_path) || match(p.description));
          if (list.length === 0 && subs.length === 0)
            return <Empty>{search ? <>Nothing matches “{search}”.</> : <>This {group.kind === "group" ? "group" : "namespace"} is empty.</>}</Empty>;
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
 * A settings page of a group, as a project's: `settings` (general) or `settings/<page>`
 * (`groupSettingsPages`). An old link to a section of the single page they were
 * (`settings#webhooks`) leads to the page holding it now.
 */
function GroupSettings({ group, page }: { group: S["GroupDetail"]; page: string }) {
  useTopOnSwitch(page);
  useHashSection();
  const { hash } = useLocation();
  const found = groupSettingsPages(group).find((s) => s.slug === page);
  const moved = page === "" ? groupSettingsSections(group).find((s) => s.slug !== "" && `#${s.id}` === hash) : undefined;
  if (moved) return <Navigate to={`/${group.full_path}/-/settings/${moved.slug}${hash}`} replace />;
  if (!found) return <NotFound />;
  switch (found.slug) {
    case "":
      return <GroupGeneralSettings group={group} />;
    case "organization":
      return <GroupOrganizationSettings group={group} />;
    case "ci_cd":
      return (
        <div className="stack settings-page">
          <ListHead title="CI/CD settings" sub="Runners and variables of this group, for its projects and subgroups." />
          <RunnersPanel list={`/groups/${group.id}/runners`} create={`/groups/${group.id}/runners`} note="Runners shared by every project in this group and its subgroups." />
          <VariablesPanel base={`/groups/${group.id}`} />
        </div>
      );
    case "automation":
      return (
        <div className="stack settings-page">
          <ListHead title="Automation settings" sub="Dependency updates and security scanning for the group's projects." />
          <Section
            id="dependency-updates"
            title="Dependency updates"
            description="Turn on Renovate for the group's projects: every project that never chose, and every new one. Each project can still turn it off."
          >
            <GroupDependencyUpdates groupId={group.id} />
          </Section>
          <Section
            id="security-scanning"
            title="Security scanning"
            description="Turn on the built-in scanners for the group's projects: every project that never chose, and every new one. Each project can still turn them off."
          >
            <GroupSecurityScanning groupId={group.id} />
          </Section>
        </div>
      );
    case "integrations":
      return (
        <div className="stack settings-page">
          <ListHead title="Integration settings" sub="Webhooks and tokens for scripts and other services, across the group's projects." />
          <Webhooks base={`/groups/${group.id}`} title="Webhooks" description="Call a URL when something happens in any project of the group." />
          <AccessTokens base={`/groups/${group.id}`} title="Access tokens" description="Tokens for scripts and integrations, acting as a bot member of this group." />
          <DeployTokens base={`/groups/${group.id}`} title="Deploy tokens" description="Credentials to clone the group's repositories without a user account." />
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
      title: `Delete ${group.full_path}?`,
      body: "Only an empty group can go: move or delete its projects and subgroups first. This cannot be undone.",
      action: "Delete group",
      danger: true,
      input: { label: `Type ${group.full_path} to confirm`, match: group.full_path, mono: true },
    });
    if (typed === null) return;
    await run(async () => {
      await api.del(`/groups/${group.id}`);
      nav("/");
    }, "Deleted.")();
  };

  return (
    <div className="stack settings-page">
      <ListHead title="General settings" sub={`Name, picture and place of the ${group.name} group.`} />
      <ErrorBox error={error ?? saveError} />
      {msg && <div className="alert ok">{msg}</div>}
      <Section id="picture" title="Picture" description="The group's picture in lists and on its page.">
        <AvatarUpload
          preview={<Tile name={group.name} src={group.avatar_url} group big />}
          path={`/groups/${group.id}/avatar`}
          hasOne={!!group.avatar_url}
          onChanged={() => qc.invalidateQueries({ queryKey: ["group", group.id] })}
          what="in lists and on the group's page"
        />
      </Section>
      <Section id="general" title="General" description="Name, description and who can see the group.">
        <form className="stack" onSubmit={save("general", () => api.put(`/groups/${group.id}`, g), () => general.done())}>
          <Field label="Name">
            <input value={g.name} onChange={(e) => general.set({ ...g, name: e.target.value })} />
          </Field>
          <Field label="Description">
            <textarea rows={3} value={g.description} onChange={(e) => general.set({ ...g, description: e.target.value })} />
          </Field>
          <Field label="Visibility" hint="Cannot be wider than the parent group, nor narrower than what is inside.">
            <VisibilitySelect value={g.visibility} onChange={(v) => general.set({ ...g, visibility: v })} />
          </Field>
          <SaveRow dirty={general.dirty} busy={busy === "general"} saved={general.saved} />
        </form>
      </Section>
      <Section id="path" title="Path and place" description="Where the group lives: its address, and the group it sits in.">
        <div className="stack">
          <form
            className="stack"
            onSubmit={run(async () => {
              const moved = await api.post<S["GroupDto"]>(`/groups/${group.id}/path`, { path });
              nav(`/${moved.full_path}/-/settings`, { replace: true });
            }, "Path changed. Old URLs keep redirecting.")}
          >
            <Field label="Path" hint="Old addresses and clone remotes keep working: they lead here.">
              <input value={path} {...AS_TYPED} onChange={(e) => setPath(e.target.value)} />
            </Field>
            <div>
              <button className="btn" disabled={!path.trim() || path === group.path}>
                Change path
              </button>
            </div>
          </form>
          <form
            className="stack"
            onSubmit={run(async () => {
              let parentId: number | null = null;
              if (parent) parentId = (await fetchers.pathResolve(parent)).id;
              const moved = await api.post<S["GroupDto"]>(`/groups/${group.id}/transfer`, { parent_id: parentId });
              nav(`/${moved.full_path}/-/settings`, { replace: true });
            }, "Group moved.")}
          >
            <Field label="Move to another group" hint="Empty, the group becomes a top-level organization.">
              {/* not where it is, nor under itself */}
              <PlaceField
                value={parent}
                onChange={setParent}
                leaveOut={(to) => to === group.full_path || to.startsWith(`${group.full_path}/`) || to === group.full_path.slice(0, Math.max(0, group.full_path.lastIndexOf("/")))}
              />
            </Field>
            <div>
              <button className="btn">{parent.trim() ? "Move" : "Make it an organization"}</button>
            </div>
          </form>
        </div>
      </Section>
      <Section id="danger-zone" title="Danger zone" description="What touches the whole group at once." danger>
        <div className="danger-rows">
          <div className="danger-row">
            <div className="grow">
              <strong>Delete this group</strong>
              <p className="small muted">Only an empty group can go: move or delete its projects and subgroups first.</p>
            </div>
            <button className="btn danger" onClick={remove}>
              Delete group
            </button>
          </div>
        </div>
      </Section>
    </div>
  );
}

/** An organization's rules for everything in it, and what its projects keep. */
function GroupOrganizationSettings({ group }: { group: S["GroupDetail"] }) {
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
      <ListHead title="Organization settings" sub="The policy of every subgroup and project of the organization, and the storage they share." />
      <ErrorBox error={error} />
      <Section id="policy" title="Organization policy" description="Rules for every subgroup and project of the organization.">
        <form className="stack" onSubmit={save("policy", () => api.put(`/groups/${group.id}/policy`, { ...pol, max_visibility: pol.max_visibility || null }), () => policy.done())}>
          <Field label="Maximum visibility" hint="Applies to every subgroup and project in the organization.">
            <Select
              value={pol.max_visibility}
              onChange={(v) => policy.set({ ...pol, max_visibility: v })}
              options={[{ value: "", label: "No limit" }, ...VISIBILITY_OPTIONS.map(({ value, label }) => ({ value, label }))]}
            />
          </Field>
          <label className="check">
            <input type="checkbox" checked={pol.require_two_factor} onChange={(e) => policy.set({ ...pol, require_two_factor: e.target.checked })} />
            Require two-factor authentication for all members
          </label>
          <div className="grid2">
            <Field label="Who can create projects">
              <LevelSelect value={pol.project_creation_level} onChange={(v) => policy.set({ ...pol, project_creation_level: v })} levels={["developer", "maintainer", "owner"]} />
            </Field>
            <Field label="Who can create subgroups">
              <LevelSelect value={pol.subgroup_creation_level} onChange={(v) => policy.set({ ...pol, subgroup_creation_level: v })} levels={["maintainer", "owner"]} />
            </Field>
          </div>
          <SaveRow dirty={policy.dirty} busy={busy === "policy"} saved={policy.saved} label="Save policy" />
        </form>
      </Section>
      <Section id="storage" title="Storage" description="What the organization's projects keep (repositories, LFS, CI artifacts and logs, images, uploads), against its storage quota.">
        <GroupStorage groupId={group.id} />
      </Section>
    </div>
  );
}

function GroupDependencyUpdates({ groupId }: { groupId: number }) {
  return (
    <GroupToggle<S["GroupRenovateStatus"]>
      url={`/groups/${groupId}/renovate`}
      queryKey={["group-renovate", groupId]}
      label="Dependency updates for the group's projects"
      said={(on, r) => (on ? `On for new projects; turned on for ${r.turned_on} project(s).` : "New projects no longer get dependency updates.")}
      unavailable="This instance does not offer dependency updates."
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
  const q = useQuery({ queryKey: ["group-storage", groupId], queryFn: () => api.get<S["GroupStorageUse"]>(`/groups/${groupId}/storage`) });
  return (
    <Q q={q}>
      {(u) =>
        u.quota ? (
          <div className="stack">
            <QuotaBar label={`Quota of ${u.namespace}, shared by all its projects`} used={u.used} quota={u.quota} />
            <p className="small muted" style={{ margin: 0 }}>
              Once it is full, new pushes, commits, merges, LFS files, CI artifacts, images and uploads are refused in every project of {u.namespace}. Administrators set quotas.
            </p>
          </div>
        ) : (
          <p className="small" style={{ margin: 0 }}>
            {u.namespace} keeps <strong>{bytes(u.used)}</strong>. No storage quota.
          </p>
        )
      }
    </Q>
  );
}

function GroupSecurityScanning({ groupId }: { groupId: number }) {
  return (
    <GroupToggle<{ projects_turned_on: number }>
      url={`/groups/${groupId}/security/scanning`}
      queryKey={["group-scanning", groupId]}
      label="Security scanning for the group's projects"
      said={(on, r) => (on ? `On for new projects; turned on for ${r.projects_turned_on} project(s).` : "New projects no longer get security scanning.")}
    />
  );
}

