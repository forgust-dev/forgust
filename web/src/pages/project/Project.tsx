import { useState } from "react";
import { Trans, useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "../../api/query";
import { Link } from "react-router-dom";
import { Archive, HardDrive } from "lucide-react";
import { api, type S, filesLink, refLink } from "../../api/client";
import { attentionQuery, fetchers, imageName, imageQuery, packageQuery, keys } from "../../prefetch";
import { awaiting, Commands, CopyField, NotFound, Q, readError, Spinner, useLate, useWaiting } from "../../components/ui";
import { RequireUser } from "../../components/RequireUser";
import { CodeNav } from "./CodeNav";
import { KeepNav, useSetNav } from "../../shell/nav";
import { REGISTRY_AT, registryLink, type RegistrySection } from "../../components/registry";
import { useCiLive, useMapLive, useRegistryLive } from "../../shell/live";
import { READ_WITHOUT_CODE, seesFindings } from "../../shell/navItems";
import { NoAccess } from "./NoAccess";
import { Blob, FolderAside, FolderView, useResolved } from "./Code";
import { useFilesTree } from "./filesTree";
import { useAboutFolder } from "./folderBlock";
import { Overview, ProjectHeader } from "./Overview";
import { CodeLayout } from "./FileTree";
import { branchCommits, Commit, Commits } from "./History";
import { Branches } from "./Branches";
import { Tags } from "./Tags";
import { MilestoneForm, MilestonePage, MilestonesPage } from "./Milestones";
import { useToast } from "../../shell/toast";
import { Members } from "../../components/Members";
import { RecentBranchBanner } from "./MrStack";
import { settingsPage } from "./settingsPages";
import { chunk } from "../../lazy";
import { withWords } from "../../i18n";
import { menu } from "../../locales/en/nav.json";
import type { AnalyticsTab } from "./Analytics";

// each section loads with its first visit (the repository's home needs none of these)
const mrs = chunk(withWords(["ci", "code", "issues", "mergeRequests", "milestones", "security", "smartView", "turns"], () => import("./MergeRequests")));
const issues = chunk(withWords(["code", "issues", "mergeRequests", "milestones", "smartView", "turns"], () => import("./Issues")));
const pipelines = chunk(withWords(["ci", "code", "mergeRequests", "smartView"], () => import("./ci/Pipelines")));
const releases = chunk(withWords(["code", "mergeRequests", "smartView"], () => import("./Releases")));
const MergeRequestList = mrs.page((m) => m.MergeRequestList);
const MergeRequestPage = mrs.page((m) => m.MergeRequestPage);
const NewMergeRequest = mrs.page((m) => m.NewMergeRequest);
const IssueList = issues.page((m) => m.IssueList);
const IssuePage = issues.page((m) => m.IssuePage);
const NewIssue = issues.page((m) => m.NewIssue);
const labels = chunk(withWords(["issues"], () => import("./Labels")));
const LabelsPage = labels.page((m) => m.LabelsPage);
const lint = chunk(withWords(["ci", "code"], () => import("./ci/Lint")));
const LintPage = lint.page((m) => m.LintPage);
const PipelineList = pipelines.page((m) => m.PipelineList);
const PipelinePage = pipelines.page((m) => m.PipelinePage);
const ReleaseForm = releases.page((m) => m.ReleaseForm);
const ReleasePage = releases.page((m) => m.ReleasePage);
const Releases = releases.page((m) => m.Releases);
const job = chunk(withWords(["ci", "code", "mergeRequests", "smartView"], () => import("./ci/Job")));
const JobPage = job.page((m) => m.JobPage);
const artifacts = chunk(withWords(["ci"], () => import("./ci/Artifacts")));
const ArtifactBrowser = artifacts.page((m) => m.ArtifactBrowser);
const schedules = chunk(withWords(["ci", "code", "mergeRequests", "smartView"], () => import("./ci/Schedules")));
const Schedules = schedules.page((m) => m.Schedules);
const environments = chunk(withWords(["ci", "code", "mergeRequests", "smartView"], () => import("./ci/Environments")));
const Environments = environments.page((m) => m.Environments);
const EnvironmentPage = environments.page((m) => m.EnvironmentPage);
const compare = chunk(withWords(["ci", "code", "commits", "mergeRequests"], () => import("./commits/Compare")));
const Compare = compare.page((m) => m.Compare);
const settings = chunk(withWords(["code", "project", "settings", "smartView"], () => import("./Settings")));
const ProjectSettings = settings.page((m) => m.ProjectSettings);
const audit = chunk(withWords(["audit"], () => import("./Audit")));
const ProjectAuditLog = audit.page((m) => m.ProjectAuditLog);
const security = chunk(withWords(["code", "mergeRequests", "security", "smartView"], () => import("./Security")));
const SecurityPage = security.page((m) => m.SecurityPage);
const registry = chunk(withWords(["project"], () => import("./Registry")));
const RegistryRoute = registry.page((m) => m.RegistryRoute);
const packages = chunk(withWords(["project"], () => import("./Packages")));
const PackagesRoute = packages.page((m) => m.PackagesRoute);
const edit = chunk(withWords(["code", "smartView"], () => import("./Edit")));
const EditFile = edit.page((m) => m.EditFile);
const smartView = chunk(withWords(["ci", "code", "mergeRequests", "smartView"], () => import("./SmartView")));
const SmartView = smartView.page((m) => m.SmartView);
const ide = chunk(withWords(["code", "ide", "smartView"], () => import("./ide/Ide")));
const analytics = chunk(withWords(["analytics", "ci", "code", "mergeRequests", "smartView"], () => import("./Analytics")));
const Analytics = analytics.page((m) => m.Analytics);
const Ide = ide.page((m) => m.Ide);

/**
 * The code of the section an address opens, asked for before the page renders (a full
 * load, PathRoute's `pathCode`): the section then comes with the project, without a
 * loader of its own.
 */
export function sectionCode(rest: string): Promise<unknown> | undefined {
  const [section, ...more] = rest.split("/");
  switch (section) {
    case "commits":
      return branchCommits.preload();
    case "compare":
      return compare.preload();
    case "merge_requests":
      return mrs.preload();
    case "issues":
      return issues.preload();
    case "labels":
      return labels.preload();
    case "pipelines":
      return more[0] === "lint" ? lint.preload() : pipelines.preload();
    case "releases":
      return releases.preload();
    case "jobs":
      return more[1] === "artifacts" ? artifacts.preload() : job.preload();
    case "pipeline_schedules":
      return schedules.preload();
    case "environments":
      return environments.preload();
    case "settings":
      return settings.preload().then((m) => m.settingsCode(more[0] ?? ""));
    case "audit":
      return audit.preload();
    case "security":
      return security.preload();
    case "container_registry":
    case "helm_charts":
      return registry.preload();
    case "python_packages":
      return packages.preload();
    case "edit":
    case "new":
    case "delete":
      return edit.preload();
    case "smart_view":
      return smartView.preload();
    case "ide":
      return ide.preload();
    case "analytics":
      return analytics.preload();
  }
}

export type Ctx = { p: S["ProjectDetail"]; base: string; web: string };

// what the menu calls them, in English: the breadcrumbs say it as the menu does (Shell.tsx)
const SECTIONS: Record<string, string> = {
  tree: menu.files,
  blob: menu.files,
  // a file's blame is its page, Blame chosen
  blame: menu.files,
  smart_view: menu.smart_view,
  commits: menu.commits,
  commit: menu.commits,
  // two refs compared are read as commits
  compare: menu.commits,
  branches: menu.branches,
  tags: menu.tags,
  releases: menu.releases,
  container_registry: menu.containers,
  helm_charts: menu.helm,
  python_packages: menu.python,
  security: menu.security,
  audit: menu.audit_log,
  members: menu.members,
  merge_requests: menu.merge_requests,
  issues: menu.issues,
  labels: menu.labels,
  milestones: menu.milestones,
  settings: menu.settings,
  pipelines: menu.pipelines,
  // a job is in its pipeline, under Pipelines: the menu has no page of jobs
  jobs: menu.pipelines,
  pipeline_schedules: menu.schedules,
  environments: menu.environments,
  ide: menu.web_ide,
  analytics: menu.analytics,
};

/** Sections with no breadcrumb: the project's home and the file editor's actions. */
const UNTITLED = ["", "edit", "new", "delete"];
const knownSection = (section: string) => UNTITLED.includes(section) || Object.hasOwn(SECTIONS, section);

/** Sections whose address goes on with a ref. */
const OF_A_REF = ["tree", "blob", "blame", "commits", "edit", "new", "delete", "ide"];

/** Which of the project's registries a section is, if any. */
const registryAt = (section: string) => (Object.keys(REGISTRY_AT) as RegistrySection[]).find((part) => REGISTRY_AT[part] === section);

/** Sidebar + breadcrumbs for a project page. */
function ProjectNav({ p, rest }: { p: S["ProjectDetail"]; rest: string }) {
  const { t } = useTranslation(["nav", "milestones", "project"]);
  const [section, ...more] = rest.split("/");
  const tail = more.join("/");
  const crumbs: { label: string; to?: string }[] = [];
  // the ref its page shows, once that page has resolved it (nothing fetched here); the last one where
  // a page has none: the menu's Files stays on the branch you were on
  const refAndPath = OF_A_REF.includes(section) ? tail || (p.default_branch ?? "main") : "";
  const resolved = useQuery({ queryKey: keys.resolve(p.id, refAndPath), queryFn: () => fetchers.resolve(p.id, refAndPath), enabled: false }).data?.ref;
  const [gitRef, setGitRef] = useState(resolved);
  if (resolved && resolved !== gitRef) setGitRef(resolved);
  // a job's page reads it; its crumbs follow (nothing fetched here)
  const jobId = section === "jobs" && /^\d+$/.test(more[0] ?? "") ? Number(more[0]) : 0;
  const job = useQuery({ queryKey: ["job", p.id, jobId], queryFn: () => api.get<S["JobDetail"]>(`/projects/${p.id}/jobs/${jobId}`), enabled: false });
  // an environment's and a milestone's pages read theirs: their crumb is their name
  const envId = section === "environments" && /^\d+$/.test(more[0] ?? "") ? Number(more[0]) : 0;
  const env = useQuery({ queryKey: ["environment", p.id, envId], queryFn: () => api.get<S["EnvironmentDetail"]>(`/projects/${p.id}/environments/${envId}`), enabled: false });
  const msId = section === "milestones" && /^\d+$/.test(more[0] ?? "") ? Number(more[0]) : 0;
  const ms = useQuery({ queryKey: ["milestone", p.id, msId], queryFn: () => api.get<S["MilestoneDetail"]>(`/projects/${p.id}/milestones/${msId}`), enabled: false });
  const registryPart = registryAt(section);
  const part = registryPart === "python" ? undefined : registryPart;
  const packageId = registryPart === "python" && /^\d+$/.test(more[0] ?? "") ? Number(more[0]) : 0;
  const pkg = useQuery({ ...packageQuery(p.id, packageId), enabled: false });
  const imageId = part && /^\d+$/.test(more[0] ?? "") ? Number(more[0]) : 0;
  const image = useQuery({ ...imageQuery(p.id, imageId, part ?? "containers"), enabled: false });
  const web = `/${p.full_path}`;
  // the audit log is shown under Security
  if (section === "audit") crumbs.push({ label: menu.security, to: `${web}/-/security` });
  if (Object.hasOwn(SECTIONS, section)) crumbs.push({ label: SECTIONS[section], to: section === "commit" || section === "compare" ? refLink(web, "commits", gitRef ?? p.default_branch ?? "main") : section === "tree" || section === "blob" || section === "blame" ? filesLink(web, gitRef ?? p.default_branch ?? "main") : section === "jobs" ? `${web}/-/pipelines` : `${web}/-/${section}` });
  if (section === "merge_requests" && more[0]) crumbs.push({ label: more[0] === "new" ? t("crumb.new") : `!${more[0]}` });
  if (section === "issues" && more[0]) crumbs.push({ label: more[0] === "new" ? t("crumb.new") : `#${more[0]}` });
  if (section === "commit" && more[0]) crumbs.push({ label: more[0].slice(0, 8) });
  if (section === "compare") crumbs.push({ label: menu.compare, to: `${web}/-/compare` });
  if (section === "pipelines" && more[0] && more[0] !== "new") crumbs.push({ label: more[0] === "lint" ? t("project:crumb.lint") : `#${more[0]}` });
  if (section === "jobs" && more[0]) {
    // under its pipeline, once the job page has read it
    if (job.data) crumbs.push({ label: `#${job.data.pipeline_iid}`, to: `${web}/-/pipelines/${job.data.pipeline_iid}` });
    crumbs.push({ label: job.data?.name ?? t("project:crumb.job", { id: more[0] }), to: more[1] ? `${web}/-/jobs/${more[0]}` : undefined });
    if (more[1] === "artifacts") crumbs.push({ label: t("project:crumb.artifacts") });
  }
  if (envId) crumbs.push({ label: env.data?.name ?? t("project:crumb.environment") });
  if (part && imageId) {
    // its tag under it
    crumbs.push({ label: image.data ? imageName(image.data) : t(part === "helm" ? "project:crumb.chart" : "project:crumb.image"), to: more[1] ? registryLink(web, part, imageId) : undefined });
    if (more[1]) crumbs.push({ label: more[1] });
  }
  if (packageId) {
    crumbs.push({ label: pkg.data?.display_name ?? t("project:crumb.package"), to: more[1] ? registryLink(web, "python", packageId) : undefined });
    if (more[1]) crumbs.push({ label: more[1] });
  }
  if (section === "settings" && more.length === 1) {
    const page = settingsPage(more[0]);
    if (page) crumbs.push({ label: page.label });
  }
  if (section === "milestones" && more[0] === "new") crumbs.push({ label: t("crumb.new") });
  if (msId) {
    crumbs.push({ label: ms.data?.title ?? t("milestones:fact.label"), to: more[1] ? `${web}/-/milestones/${msId}` : undefined });
    if (more[1] === "edit") crumbs.push({ label: t("crumb.edit") });
  }
  if (section === "releases" && more[0]) crumbs.push({ label: more.length === 1 && more[0] === "new" ? t("crumb.new") : more.at(-1) === "edit" ? t("project:crumb.edit", { name: more.slice(0, -1).join("/") }) : more.join("/") });
  // the folder shown (its address is `<ref>/<path>`), which the file finder's code search keeps to
  const folder = section === "tree" && gitRef && (tail === gitRef || tail.startsWith(`${gitRef}/`)) ? tail.slice(gitRef.length + 1) : undefined;
  useSetNav({ kind: "project", project: p, ref: gitRef, ide: section === "ide", folder, crumbs }, [p, rest, gitRef, job.data?.pipeline_iid, job.data?.name, env.data?.name, ms.data?.title, image.data?.location, pkg.data?.display_name, t]);
  return null;
}

/**
 * `releases`, `releases/new`, `releases/<tag>` and `releases/<tag>/edit` (the path
 * arrives decoded, so a tag's `/` splits it: the segments are joined back).
 */
function ReleaseRoute({ ctx, more }: { ctx: Ctx; more: string[] }) {
  if (more.length === 0) return <Releases ctx={ctx} />;
  const edit = more.length > 1 && more[more.length - 1] === "edit";
  if (edit || (more.length === 1 && more[0] === "new")) {
    if (!ctx.p.can_push) return <NoAccess p={ctx.p} needs="developer" />;
    return edit ? <ReleaseForm ctx={ctx} tag={more.slice(0, -1).join("/")} /> : <ReleaseForm ctx={ctx} />;
  }
  return <ReleasePage ctx={ctx} tag={more.join("/")} />;
}

export function ProjectPage({ id, fullPath, rest }: { id: number; fullPath: string; rest: string }) {
  const q = useQuery({ queryKey: keys.project(id), queryFn: () => fetchers.project(id) });
  // every page of the project follows its CI, its Smart View and its registry: what they feed
  // refreshes as jobs end, as maps come in, and as images are pushed
  useCiLive(id);
  useMapLive(id);
  useRegistryLive(id);
  const top = rest.split("/")[0];
  // the Smart View's graph takes the room a wide screen has; the web IDE, the whole window
  return (
    <div className={top === "smart_view" ? "page wide" : top === "ide" ? "page page-ide" : ["tree", "blob", "blame"].includes(top) ? "page page-code" : "page"}>
      {q.isLoading && <KeepNav />}
      <Q q={q}>
        {(p) => {
          const ctx: Ctx = { p, base: `/projects/${id}/repository`, web: `/${fullPath}` };
          const [section, ...more] = rest.split("/");
          const tail = more.join("/");
          const ref = p.default_branch ?? "main";
          const part = registryAt(section);
          return (
            <>
              <ProjectNav p={p} rest={rest} />
              {section === "" && <ProjectHeader ctx={ctx} />}
              <ArchivedBanner p={p} />
              <StorageBanner p={p} />
              {/* the Overview is everyone's: without code it says why, beside what they may read */}
              {!p.can_read_code && !READ_WITHOUT_CODE.includes(section) && knownSection(section) ? (
                <NoAccess p={p} needs="reporter" />
              ) : p.empty_repo && ["tree", "blob", "commits", "merge_requests", "pipelines", "smart_view", "ide"].includes(section) ? (
                <EmptyRepo p={p} />
              ) : (
                // a name in the code leads to its definition, in every code view
                <CodeNav ctx={ctx}>
                  <>
                    {section === "" && <Overview ctx={ctx} instead={p.can_read_code ? <EmptyRepo p={p} /> : <NoCode />} />}
                    {/* one layout for a folder, a file and its blame: the files beside them stay as you go */}
                    {(section === "tree" || section === "blob" || section === "blame") && (
                      <CodeLayout ctx={ctx} kind={section === "tree" ? "tree" : "blob"} blame={section === "blame"} refAndPath={tail}>
                        {section === "tree" && <TreeRoute ctx={ctx} refAndPath={tail} />}
                        {/* a file and its blame are one page: it stays mounted from one to the other */}
                        {section !== "tree" && <Blob ctx={ctx} refAndPath={tail} blame={section === "blame"} />}
                      </CodeLayout>
                    )}
                    {section === "smart_view" && <SmartView ctx={ctx} />}
                    {section === "analytics" &&
                      (more.length <= 1 && ["", "ci", "coverage"].includes(more[0] ?? "") ? (
                        <Analytics scope={{ api: `/projects/${ctx.p.id}`, web: ctx.web, ctx }} tab={(more[0] || "health") as AnalyticsTab} />
                      ) : (
                        <NotFound />
                      ))}
                    {/* a page their role does not show: one screen, which says the role it needs (NoAccess) */}
                    {section === "ide" && (p.can_write_repository ? <Ide ctx={ctx} refAndPath={tail || ref} /> : <NoAccess p={p} needs="developer" />)}
                    {(section === "edit" || section === "new" || section === "delete") &&
                      (p.can_write_repository ? <EditFile ctx={ctx} refAndPath={tail} mode={section} /> : <NoAccess p={p} needs="developer" />)}
                    {section === "commits" && <Commits ctx={ctx} refAndPath={tail || ref} />}
                    {section === "commit" && <Commit ctx={ctx} sha={tail} />}
                    {section === "branches" && <Branches ctx={ctx} />}
                    {section === "tags" && <Tags ctx={ctx} />}
                    {section === "releases" && <ReleaseRoute ctx={ctx} more={more} />}
                    {part && part !== "python" && <RegistryRoute ctx={ctx} part={part} more={more} />}
                    {part === "python" && <PackagesRoute ctx={ctx} more={more} />}
                    {section === "security" && (seesFindings(p) ? <SecurityPage ctx={ctx} /> : <NoAccess p={p} needs="developer" />)}
                    {section === "audit" && (more.length > 0 ? <NotFound /> : p.can_admin ? <ProjectAuditLog ctx={ctx} /> : <NoAccess p={p} needs="maintainer" />)}
                    {section === "compare" && <Compare ctx={ctx} spec={tail} />}
                    {section === "members" && <Members base={`/projects/${id}`} canManage={p.can_admin} kind="project" />}
                    {section === "issues" && more.length === 0 && <IssueList ctx={ctx} />}
                    {section === "issues" && more[0] === "new" && (
                      <RequireUser>
                        <NewIssue ctx={ctx} />
                      </RequireUser>
                    )}
                    {section === "issues" && /^\d+$/.test(more[0] ?? "") && <IssuePage ctx={ctx} iid={Number(more[0])} />}
                    {section === "labels" && <LabelsPage ctx={ctx} />}
                    {section === "milestones" && more.length === 0 && <MilestonesPage ctx={ctx} />}
                    {section === "milestones" && more[0] === "new" && (p.can_push ? <MilestoneForm ctx={ctx} /> : <NoAccess p={p} needs="developer" />)}
                    {section === "milestones" && /^\d+$/.test(more[0] ?? "") && more[1] === "edit" && (p.can_push ? <MilestoneForm ctx={ctx} id={Number(more[0])} /> : <NoAccess p={p} needs="developer" />)}
                    {section === "milestones" && /^\d+$/.test(more[0] ?? "") && !more[1] && <MilestonePage ctx={ctx} id={Number(more[0])} />}
                    {section === "merge_requests" && more.length === 0 && <MergeRequestList ctx={ctx} />}
                    {section === "merge_requests" && more[0] === "new" && (p.can_push ? <NewMergeRequest ctx={ctx} /> : <NoAccess p={p} needs="developer" />)}
                    {section === "merge_requests" && /^\d+$/.test(more[0] ?? "") && (
                      <MergeRequestPage key={more[0]} ctx={ctx} iid={Number(more[0])} tab={more[1] === "commits" ? "commits" : more[1] === "diffs" ? "diffs" : "overview"} />
                    )}
                    {section === "settings" &&
                      (more.length > 1 ? <NotFound /> : canOpenSettings(p, more) ? <ProjectSettings ctx={ctx} page={more[0] ?? ""} /> : <NoAccess p={p} needs="maintainer" />)}
                    {/* one list, running a pipeline is a window over it */}
                    {section === "pipelines" && (more.length === 0 || more[0] === "new") && <PipelineList ctx={ctx} run={more[0] === "new"} />}
                    {section === "pipelines" && more[0] === "lint" && <RequireUser><LintPage ctx={ctx} /></RequireUser>}
                    {section === "pipelines" && /^\d+$/.test(more[0] ?? "") && <PipelinePage ctx={ctx} iid={Number(more[0])} />}
                    {section === "jobs" && /^\d+$/.test(more[0] ?? "") && !more[1] && <JobPage ctx={ctx} jobId={Number(more[0])} />}
                    {section === "jobs" && /^\d+$/.test(more[0] ?? "") && more[1] === "artifacts" && <ArtifactBrowser ctx={ctx} jobId={Number(more[0])} />}
                    {section === "pipeline_schedules" && (p.can_push ? <Schedules ctx={ctx} /> : <NoAccess p={p} needs="developer" />)}
                    {section === "environments" && (more.length === 0 || more[0] === "stopped") && <Environments ctx={ctx} stopped={more[0] === "stopped"} />}
                    {section === "environments" && /^\d+$/.test(more[0] ?? "") && <EnvironmentPage ctx={ctx} id={Number(more[0])} />}
                    {!knownSection(section) && <NotFound />}
                  </>
                </CodeNav>
              )}
            </>
          );
        }}
      </Q>
    </div>
  );
}

/**
 * Settings are for Maintainers; an archived project's are read-only, but its Owner
 * keeps the general page: to rename, move, delete or unarchive it.
 */
function canOpenSettings(p: S["ProjectDetail"], more: string[]) {
  if (p.can_admin) return more.length <= 1;
  return p.archived && p.can_own && more.length <= 1 && settingsPage(more[0] ?? "")?.slug === "";
}

/** On every page of an archived project: it is read-only; its Owner unarchives it here. */
function ArchivedBanner({ p }: { p: S["ProjectDetail"] }) {
  const { t } = useTranslation("project");
  const qc = useQueryClient();
  const toast = useToast();
  if (!p.archived) return null;
  return (
    <div className="banner neutral" role="status">
      <Archive size={16} />
      <span className="grow">
        <Trans t={t} i18nKey="banner.archived" components={{ strong: <strong /> }} />
      </span>
      {p.can_own && (
        <button
          className="btn small"
          onClick={async () => {
            try {
              await api.post(`/projects/${p.id}/unarchive`);
              toast.ok(t("banner.unarchived"));
              qc.invalidateQueries();
            } catch (e) {
              toast.error(e);
            }
          }}
        >
          {t("banner.unarchive")}
        </button>
      )}
    </div>
  );
}

/** For who can push: the storage quota (the project's, or its namespace's) is 80% or 100% full. */
function StorageBanner({ p }: { p: S["ProjectDetail"] }) {
  const { t } = useTranslation("project");
  const w = p.storage_warning;
  if (!w || p.archived) return null;
  return (
    <div className={`banner${w.level >= 100 ? " danger" : ""}`} role="status">
      <HardDrive size={16} />
      <span className="grow">
        <Trans
          t={t}
          i18nKey={w.scope === "namespace" ? (w.level >= 100 ? "banner.shared_full" : "banner.shared_filling") : w.level >= 100 ? "banner.full" : "banner.filling"}
          values={{ level: w.level }}
          components={{ name: <strong>{w.namespace}</strong>, strong: <strong /> }}
        />
        {p.can_admin && (
          <>
            {" "}
            <Link to={`/${p.full_path}/-/settings#storage`}>{t("banner.see_storage")}</Link>
          </>
        )}
      </span>
    </div>
  );
}

/**
 * `/-/tree/<ref>/<path>`: a folder, or at a ref's root the Files page, the same whichever way it is
 * reached: beside the tree (on the left wherever there is room), the part of the project it is, or
 * nothing until a file is picked (`FolderAside`); on a phone, the tree itself (`FolderView`).
 * Nothing else: what the project is and how it is doing is its Overview's, its README too. It
 * stays as it is from one folder to the next: the last address's answer is kept while the next
 * one's comes.
 */
function TreeRoute({ ctx, refAndPath }: { ctx: Ctx; refAndPath: string }) {
  const { t } = useTranslation("nav");
  const { p } = ctx;
  const { wide } = useFilesTree();
  const r = useResolved(ctx, refAndPath, true);
  // the branches you just pushed stand above the files, waited for: coming after them, their line
  // pushed them down
  const attention = useQuery({ ...attentionQuery(p.id), enabled: p.can_push });
  // the folder's own entries (the tree's request): a folder that is not there (another branch,
  // an old link) is not found, rather than the tree with a path to nowhere
  const res = r.data;
  const folder = useQuery({
    queryKey: keys.tree(p.id, res?.commit ?? "", res?.path ?? ""),
    queryFn: () => fetchers.tree(p.id, res!.commit, res!.path),
    enabled: !!res?.path,
    staleTime: Infinity,
  });
  // the part of the project it is, beside the tree: waited for to come in with the page, then from
  // one folder to the next the last one's stays until it is there, a moment at most
  const about = useAboutFolder(p.id, (wide && res?.path) || "");
  const waiting = useWaiting(about);
  const stale = useLate(about.isPlaceholderData);
  const holding = awaiting(attention) || waiting;
  const [shown, setShown] = useState(false);
  if (!shown && !holding && res) setShown(true);
  if (!shown && holding) return <Spinner page />;
  if (res?.path && readError(folder)) return <Q q={folder}>{() => null}</Q>;
  return (
    <Q q={r}>
      {(res) => (
        <div className="stack files-page">
          {/* the menu names the page; assistive tech gets its title */}
          {res.path === "" && <h1 className="visually-hidden">{t("menu.files")}</h1>}
          {res.path === "" && <RecentBranchBanner ctx={ctx} />}
          {wide ? <FolderAside ctx={ctx} res={res} about={stale ? undefined : about.data} /> : <FolderView ctx={ctx} res={res} settled={!r.isPlaceholderData} />}
        </div>
      )}
    </Q>
  );
}

export function CloneBox({ p }: { p: S["ProjectDetail"] }) {
  return (
    <div className="stack" style={{ gap: 6, minWidth: 320 }}>
      <CopyField value={p.http_url} />
      <CopyField value={p.ssh_url} />
    </div>
  );
}

function NoCode() {
  const { t } = useTranslation("project");
  return <p className="muted">{t("no_code")}</p>;
}

function EmptyRepo({ p }: { p: S["ProjectDetail"] }) {
  const { t } = useTranslation("project");
  const branch = p.default_branch ?? "main";
  const sha256 = p.object_format === "sha256";
  return (
    <div className="stack">
      <div className="card">
        <div className="card-head">
          <strong className="grow">{t("empty_repo.title")}</strong>
        </div>
        <div className="card-body stack">
          <CloneBox p={p} />
          {p.can_push ? (
            <>
              <p style={{ margin: 0 }}>{t(sha256 ? "empty_repo.push_sha256" : "empty_repo.push")}</p>
              <Commands
                text={`git remote add origin ${p.ssh_url}\ngit push -u origin ${branch}`} // not words: commands
              />
              {sha256 && (
                <>
                  <p style={{ margin: 0 }}>{t("empty_repo.start")}</p>
                  <Commands
                    text={`git init --object-format=sha256 -b ${branch}\ngit commit --allow-empty -m "First commit"\ngit remote add origin ${p.ssh_url}\ngit push -u origin ${branch}`} // not words: commands
                  />
                  <p className="muted small" style={{ margin: 0 }}>
                    <Trans t={t} i18nKey="empty_repo.no_sha1" components={{ code: <code /> }} />
                  </p>
                </>
              )}
              <p className="muted small" style={{ margin: 0 }}>
                <Trans t={t} i18nKey="empty_repo.protected" components={{ branch: <code>{branch}</code> }} />
              </p>
            </>
          ) : (
            <p className="muted">{t("empty_repo.nothing")}</p>
          )}
        </div>
      </div>
    </div>
  );
}
