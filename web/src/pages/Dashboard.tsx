import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, useQuery } from "../api/query";
import { Archive, GitMerge, Plus, Star } from "lucide-react";
import { api, qs, type S } from "../api/client";
import { ago, moment } from "../words";
import { Empty, ListHead, PlacePath, Q, SearchField, StateBadge, Tile, useDebounced, useListed, levelMark, Tabs } from "../components/ui";
import { Segmented, Select } from "../components/controls";
import { Visibility } from "../components/visibility";
import { useGroups, useMyProjects, useMyProjectStates, usePrefetch, useStarred } from "../prefetch";
import { useSession } from "../session";
import { useNarrow } from "../shell/media";
import { usePref } from "../shell/theme";
import { StatusIcon, statusWord } from "./project/ci/Status";

/** What a project's row shows, from any answer that lists projects (the search's says its visibility by its level). */
type ListedProject = Pick<S["ProjectDto"], "id" | "name" | "full_path" | "description" | "last_activity_at" | "archived" | "star_count"> & { visibility: string | number; avatar_url?: string | null };

/** A project in a list, the same in every one; `term`: what was searched for, marked in its address. */
export function ProjectRow({ p, level, aside, term }: { p: ListedProject; level?: string; aside?: ReactNode; term?: string }) {
  const { t } = useTranslation("dashboard");
  const pf = usePrefetch({ kind: "project", id: p.id, path: p.full_path });
  return (
    <div className="item project-row">
      <Tile name={p.name} src={p.avatar_url} />
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title">
          <Link to={`/${p.full_path}`} className="place" aria-label={p.full_path} {...pf}>
            <PlacePath path={p.full_path} term={term} />
          </Link>
          <Visibility v={p.visibility} />
          {/* read-only now: said in every list, as its page does */}
          {p.archived && (
            <StateBadge tone="neutral" icon={Archive}>
              {t("archived")}
            </StateBadge>
          )}
          {level && <span className="pill">{level}</span>}
        </div>
        {p.description && <div className="row-desc ellipsis">{p.description}</div>}
      </div>
      <Stars p={p} />
      {aside}
      <span className="row-time" title={moment(p.last_activity_at)}>
        {ago(p.last_activity_at)}
      </span>
    </div>
  );
}

/** How many people starred a project, a counter after a star (none yet: nothing). */
export function Stars({ p }: { p: { star_count: number } }) {
  const { t } = useTranslation("home");
  if (p.star_count <= 0) return null;
  return (
    <span className="project-stars" title={t("projects.stars", { count: p.star_count })}>
      <Star size={13} aria-hidden /> {p.star_count.toLocaleString(i18next.language)}
    </span>
  );
}

export function GroupRow({ g }: { g: S["GroupDto"] }) {
  return (
    <Link to={`/${g.full_path}`} className="item group-row">
      <Tile name={g.name} src={g.avatar_url} group />
      <span className="grow" style={{ minWidth: 0 }}>
        {/* its visibility after its name, as a project's */}
        <span className="row-title">
          <span className="ellipsis">{g.name}</span>
          <Visibility v={g.visibility} />
        </span>
        <span className="row-meta">
          <span>{g.full_path}</span>
        </span>
      </span>
    </Link>
  );
}

/** How a project is doing, beside it in a list: its open merge requests and its default
 *  branch's latest pipeline (a group's page, your projects). Nothing when neither. */
export function ProjectStateBadges({ p, st, plain }: { p: S["ProjectDto"]; st?: S["ProjectState"]; plain?: boolean }) {
  const { t } = useTranslation("home");
  if (!st) return null;
  const open = st.open_merge_requests;
  const pipe = st.pipeline_iid != null && st.pipeline_status ? { iid: st.pipeline_iid, status: st.pipeline_status, ref: st.pipeline_ref ?? "" } : null;
  if (!pipe && open === 0) return null;
  return (
    <span className="project-state">
      {open > 0 && (
        <StatePart plain={plain} to={`/${p.full_path}/-/merge_requests`} title={t("projects.open_mrs", { count: open })}>
          <GitMerge size={13} aria-hidden /> {open}
        </StatePart>
      )}
      {pipe && (
        <StatePart plain={plain} className={`st-${pipe.status}`} to={`/${p.full_path}/-/pipelines/${pipe.iid}`} title={t("projects.pipeline", { pipeline: pipe.iid, branch: pipe.ref, status: statusWord(pipe.status) })}>
          <StatusIcon status={pipe.status} size={15} />
        </StatePart>
      )}
    </span>
  );
}

/** A part of a project's state: a link to it, or (`plain`: inside a link already, a card) only what it says. */
function StatePart({ plain, to, className, title, children }: { plain?: boolean; to: string; className?: string; title: string; children: ReactNode }) {
  return plain ? (
    <span className={className} title={title}>
      {children}
    </span>
  ) : (
    <Link to={to} className={className} title={title}>
      {children}
    </Link>
  );
}

type Scope = "all" | "owned" | "personal" | "archived";
type Sort = "activity" | "name" | "created";
type View = "list" | "namespace";

const SORTS: Record<Sort, (a: S["MyProject"], b: S["MyProject"]) => number> = {
  activity: (a, b) => b.last_activity_at.localeCompare(a.last_activity_at),
  name: (a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }) || a.full_path.localeCompare(b.full_path),
  created: (a, b) => b.created_at.localeCompare(a.created_at),
};

/** Where a project lives: its namespace's path. */
const nsOf = (p: { full_path: string }) => p.full_path.slice(0, p.full_path.lastIndexOf("/"));

/** A project of yours in the list: your role when you do not own it, how it is doing. */
function MyProjectRow({ p, st }: { p: S["MyProject"]; st?: S["ProjectState"] }) {
  return <ProjectRow p={p} level={p.access_level === "owner" ? undefined : levelMark(p.access_level)} aside={<ProjectStateBadges p={p} st={st} />} />;
}

/** The list cut by namespace: each organization, subgroup or personal namespace with
 *  its projects, in the list's order (the one with the first project first). */
function ByNamespace({ list, stateOf, groups, username }: { list: S["MyProject"][]; stateOf: Map<number, S["ProjectState"]>; groups: S["GroupDto"][]; username?: string }) {
  const { t } = useTranslation("dashboard");
  const sections = new Map<string, S["MyProject"][]>();
  for (const p of list) sections.set(nsOf(p), [...(sections.get(nsOf(p)) ?? []), p]);
  // each organization where its first project comes, its subgroups right under it
  const rootOf = (ns: string) => ns.split("/")[0];
  const firstRoot = new Map<string, number>();
  [...sections.keys()].forEach((ns, i) => firstRoot.has(rootOf(ns)) || firstRoot.set(rootOf(ns), i));
  const order = [...sections].sort(([a], [b]) => firstRoot.get(rootOf(a))! - firstRoot.get(rootOf(b))! || a.localeCompare(b));
  const top = new Map(groups.map((g) => [g.full_path, g]));
  return (
    <div className="stack dash-namespaces">
      {order.map(([ns, projects]) => {
        const personal = ns === username;
        const g = top.get(ns);
        return (
          <section key={ns} className="dash-ns" aria-label={ns}>
            <div className="dash-ns-head">
              <Tile name={g?.name ?? ns.split("/").at(-1) ?? ns} src={g?.avatar_url} group={!personal} />
              <Link to={`/${ns}`} className="dash-ns-name">
                {personal ? t("personal") : (g?.name ?? ns)}
              </Link>
              {personal && <span className="dash-ns-path">{ns}</span>}
              <span className="section-count">{projects.length}</span>
            </div>
            <div className="list rows">
              {projects.map((p) => (
                <MyProjectRow key={p.id} p={p} st={stateOf.get(p.id)} />
              ))}
            </div>
          </section>
        );
      })}
    </div>
  );
}

function ProjectRows({ list, stateOf }: { list: S["MyProject"][]; stateOf: Map<number, S["ProjectState"]> }) {
  return (
    <div className="list rows">
      {list.map((p) => (
        <MyProjectRow key={p.id} p={p} st={stateOf.get(p.id)} />
      ))}
    </div>
  );
}

function ProjectsTab() {
  const { t } = useTranslation(["dashboard", "nav"]);
  const { user } = useSession();
  const [search, setSearch] = useState("");
  const term = useDebounced(search, 250);
  const [scope, setScope] = useState<Scope>("all");
  const [sort, setSort] = usePref<Sort>("projects.sort", "activity");
  const [view, setView] = usePref<View>("projects.view", "list");
  const q = useMyProjects(term);
  const listed = useListed(q, term);
  const states = useMyProjectStates();
  const groups = useGroups();
  const stateOf = new Map((states.data ?? []).map((s) => [s.project_id, s]));
  const mine = user ? `${user.username}/` : null;
  const all = q.data ?? [];
  const live = all.filter((p) => !p.archived);
  const lists: Record<Scope, S["MyProject"][]> = {
    all: live,
    owned: live.filter((p) => p.access_level === "owner"),
    personal: mine ? live.filter((p) => p.full_path.startsWith(mine)) : [],
    archived: all.filter((p) => p.archived),
  };
  // the ones you starred come first, in a section of their own, while every project shows
  // and none is searched for; the list under it leaves them out
  const stars = useStarred(!!user);
  const starred = scope === "all" && !listed ? (stars.data ?? []).filter((p) => !p.archived) : [];
  const starredIds = new Set(starred.map((p) => p.id));
  const list = [...lists[scope]].filter((p) => !starredIds.has(p.id)).sort(SORTS[sort]);
  const counted = (v: Scope) => (q.data ? lists[v].length : undefined);
  // a filter with nothing in it only shows while it is chosen
  const shown = (v: Scope) => v === "all" || v === "owned" || v === scope || lists[v].length > 0;
  const options = (["all", "owned", "personal", "archived"] as const).filter(shown).map((v) => ({ value: v, label: t(`scope.${v}`), count: counted(v) }));
  return (
    <div className="stack" style={{ gap: 14 }}>
      <div className="list-toolbar plain dash-toolbar">
        <nav className="scope-chips" aria-label={t("scope.label")}>
          {options.map((o) => (
            <button key={o.value} type="button" aria-pressed={o.value === scope} onClick={() => setScope(o.value)}>
              {o.label}
              {o.count != null && <span className="chip-count">{o.count}</span>}
            </button>
          ))}
        </nav>
        <div className="dash-controls">
          <Segmented
            label={t("view.label")}
            value={view}
            onChange={setView}
            options={[
              { value: "list", label: t("view.list") },
              { value: "namespace", label: t("view.namespace") },
            ]}
          />
          <Select
            label={t("sort.label")}
            value={sort}
            onChange={(v) => setSort(v as Sort)}
            options={[
              { value: "activity", label: t("sort.activity") },
              { value: "name", label: t("sort.name") },
              { value: "created", label: t("sort.created") },
            ]}
          />
          <SearchField value={search} onChange={setSearch} placeholder={t("filter.projects")} />
        </div>
      </div>
      {starred.length > 0 && (
        <section className="stack" aria-label={t("nav:lists.starred")} style={{ gap: 8 }}>
          <div className="section-head">
            <h2 className="section-title">
              {t("nav:lists.starred")}<span className="section-count"> {starred.length}</span>
            </h2>
          </div>
          <div className="list rows">
            {starred.map((p) => {
              // one you are a member of says your role and how it is doing, as below
              const m = all.find((x) => x.id === p.id);
              return m ? <MyProjectRow key={p.id} p={m} st={stateOf.get(p.id)} /> : <ProjectRow key={p.id} p={p} />;
            })}
          </div>
        </section>
      )}
      <Q q={q}>
        {() =>
          starred.length > 0 && list.length === 0 ? null : list.length === 0 ? (
            <Empty>
              {listed ? (
                t("none.match", { term: listed })
              ) : scope === "owned" ? (
                t("none.owned")
              ) : scope === "personal" ? (
                t("none.personal")
              ) : scope === "archived" ? (
                t("none.archived")
              ) : (
                <Trans t={t} i18nKey="none.all" components={{ new: <Link to="/new/project" />, import: <Link to="/import" /> }} />
              )}
            </Empty>
          ) : view === "namespace" ? (
            <ByNamespace list={list} stateOf={stateOf} groups={groups.data ?? []} username={user?.username} />
          ) : starred.length > 0 ? (
            // under the starred ones, the others have a title of their own
            <section className="stack" aria-label={t("other_projects")} style={{ gap: 8 }}>
              <div className="section-head">
                <h2 className="section-title">
                  {t("other_projects")}<span className="section-count"> {list.length}</span>
                </h2>
              </div>
              <ProjectRows list={list} stateOf={stateOf} />
            </section>
          ) : (
            <ProjectRows list={list} stateOf={stateOf} />
          )
        }
      </Q>
    </div>
  );
}

/** An organization as a card: its picture, what it is, how many of your projects it holds. */
function OrgCard({ g, projects }: { g: S["GroupDto"]; projects: number }) {
  const { t } = useTranslation("dashboard");
  const pf = usePrefetch({ kind: "group", id: g.id, path: g.full_path });
  return (
    <Link to={`/${g.full_path}`} className="project-card" title={g.full_path} {...pf}>
      <span className="project-card-head">
        <Tile name={g.name} src={g.avatar_url} group />
        <span className="grow" style={{ minWidth: 0 }}>
          <span className="project-card-name ellipsis">{g.name}</span>
          <span className="project-card-ns ellipsis">{g.full_path}</span>
        </span>
      </span>
      <span className={`project-card-desc${g.description ? "" : " none"}`}>{g.description || t("card.no_description")}</span>
      <span className="project-card-foot">
        <Visibility v={g.visibility} />
        <span className="grow" />
        <span>{projects === 0 ? t("card.none_yours") : t("card.yours", { count: projects })}</span>
      </span>
    </Link>
  );
}

function OrganizationsTab({ groups, projects }: { groups: ReturnType<typeof useGroups>; projects: S["MyProject"][] }) {
  const { t } = useTranslation("dashboard");
  const [search, setSearch] = useState("");
  const match = (s: string) => s.toLowerCase().includes(search.trim().toLowerCase());
  return (
    <div className="stack" style={{ gap: 14 }}>
      {(groups.data?.length ?? 0) > 6 && (
        <div className="list-toolbar plain">
          <SearchField value={search} onChange={setSearch} placeholder={t("filter.organizations")} />
        </div>
      )}
      <Q q={groups}>
        {(all) => {
          const list = all.filter((g) => match(g.name) || match(g.full_path));
          if (all.length === 0)
            return (
              <Empty>
                <Trans t={t} i18nKey="none.organizations" components={{ new: <Link to="/new/group" /> }} />
              </Empty>
            );
          if (list.length === 0) return <Empty>{t("none.organization_match", { term: search })}</Empty>;
          return (
            <div className="project-cards">
              {list.map((g) => (
                <OrgCard key={g.id} g={g} projects={projects.filter((p) => p.full_path.startsWith(`${g.full_path}/`) && !p.archived).length} />
              ))}
            </div>
          );
        }}
      </Q>
    </div>
  );
}

/** Each tab's name in the menu. */
const TABS = { projects: "projects", groups: "organizations", explore: "explore" } as const;

/**
 * The projects page, in three tabs: your projects (/dashboard/projects) and how each is
 * doing, to filter, sort and see by organization; your organizations (/dashboard/groups),
 * as cards; and what others share (/explore). On a phone the three are in the bar at the bottom.
 */
export function Dashboard({ tab = "projects" }: { tab?: keyof typeof TABS }) {
  const { t } = useTranslation(["dashboard", "nav"]);
  // the whole lists, for the tabs' counts (the projects tab filters its own)
  const projects = useMyProjects();
  const groups = useGroups();
  const live = projects.data?.filter((p) => !p.archived).length;
  const narrow = useNarrow();
  return (
    <div className="page stack list-page">
      <ListHead title={t(`nav:menu.${TABS[tab]}`)} sub={t(`sub.${tab}`)}>
        {tab !== "groups" ? (
          <>
            <Link to="/import" className="btn">
              {t("import")}
            </Link>
            <Link to="/new/project" className="btn primary">
              <Plus size={14} /> {t("nav:new.project")}
            </Link>
          </>
        ) : (
          // its own button: without a key it was Import's, turning black
          <Link key="organization" to="/new/group" className="btn primary">
            <Plus size={14} /> {t("nav:new.organization")}
          </Link>
        )}
      </ListHead>
      {!narrow && (
        <Tabs
          className="dash-tabs"
          label={t("tabs")}
          items={[
            {
              to: "/dashboard/projects",
              end: true,
              label: (
                <>
                  {t("nav:menu.projects")}
                  {live != null && <span className="tab-count">{live}</span>}
                </>
              ),
            },
            {
              to: "/dashboard/groups",
              end: true,
              label: (
                <>
                  {t("nav:menu.organizations")}
                  {groups.data && <span className="tab-count">{groups.data.length}</span>}
                </>
              ),
            },
            { to: "/explore", end: true, label: t("nav:menu.explore") },
          ]}
        />
      )}
      {tab === "projects" ? <ProjectsTab /> : tab === "groups" ? <OrganizationsTab groups={groups} projects={projects.data ?? []} /> : <ExploreList />}
    </div>
  );
}

/** What others share: the instance's internal and public projects, to search. */
function ExploreList() {
  const { t } = useTranslation("dashboard");
  const [search, setSearch] = useState("");
  const term = useDebounced(search, 250);
  const q = useQuery({ queryKey: ["explore", term], queryFn: () => api.get<S["ProjectDto"][]>(`/projects${qs({ search: term, per_page: 100 })}`), placeholderData: keepPreviousData });
  const listed = useListed(q, term);
  return (
    <div className="stack" style={{ gap: 14 }}>
      <div className="list-toolbar plain">
        <SearchField value={search} onChange={setSearch} placeholder={t("filter.explore")} />
      </div>
      <Q q={q}>
        {(list) =>
          list.length === 0 ? (
            <Empty>{listed ? t("none.match", { term: listed }) : t("none.explore")}</Empty>
          ) : (
            <div className="list rows">
              {list.map((p) => (
                <ProjectRow key={p.id} p={p} />
              ))}
            </div>
          )
        }
      </Q>
    </div>
  );
}

/** Explore for someone signed out: the public projects, on their own. */
function Explore() {
  const { t } = useTranslation(["dashboard", "nav"]);
  return (
    <div className="page stack list-page">
      {/* signed out, only the public ones show: internal ones are for those signed in */}
      <ListHead title={t("nav:menu.explore")} sub={t("sub.explore_public")} />
      <ExploreList />
    </div>
  );
}

/** `/explore`: a tab of the projects page once signed in, a page of its own before. */
export function ExploreRoute() {
  const { user, loading } = useSession();
  if (loading) return null;
  return user ? <Dashboard tab="explore" /> : <Explore />;
}
