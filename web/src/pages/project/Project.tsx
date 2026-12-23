import { Suspense, useState } from "react";
import { useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { Archive, HardDrive } from "lucide-react";
import { api, type S, filesLink, refLink } from "../../api/client";
import { attentionQuery, fetchers, keys } from "../../prefetch";
import { awaiting, Commands, CopyField, NotFound, Q, Spinner, useLate, useWaiting } from "../../components/ui";
import { RequireUser } from "../../components/RequireUser";
import { CodeNav } from "./CodeNav";
import { KeepNav, useSetNav } from "../../shell/nav";
import { useCiLive, useMapLive } from "../../shell/live";
import { READ_WITHOUT_CODE, seesFindings } from "../../shell/navItems";
import { NoAccess } from "./NoAccess";
import { Blob, FolderAside, FolderView, useResolved } from "./Code";
import { useFilesTree } from "./filesTree";
import { useAboutFolder } from "./folderBlock";
import { Overview, ProjectHeader } from "./Overview";
import { CodeLayout } from "./FileTree";
import { Commit, Commits } from "./History";
import { Branches, Compare, Tags } from "./Refs";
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
const mrs = chunk(() => import("./MergeRequests"));
const issues = chunk(withWords(["issues"], () => import("./Issues")));
const pipelines = chunk(() => import("./ci/Pipelines"));
const releases = chunk(() => import("./Releases"));
const MergeRequestList = mrs.page((m) => m.MergeRequestList);
const MergeRequestPage = mrs.page((m) => m.MergeRequestPage);
const NewMergeRequest = mrs.page((m) => m.NewMergeRequest);
const IssueList = issues.page((m) => m.IssueList);
const IssuePage = issues.page((m) => m.IssuePage);
const LabelsPage = issues.page((m) => m.LabelsPage);
const NewIssue = issues.page((m) => m.NewIssue);
const PipelineList = pipelines.page((m) => m.PipelineList);
const PipelinePage = pipelines.page((m) => m.PipelinePage);
const ReleaseForm = releases.page((m) => m.ReleaseForm);
const ReleasePage = releases.page((m) => m.ReleasePage);
const Releases = releases.page((m) => m.Releases);
const job = chunk(() => import("./ci/Job"));
const JobPage = job.page((m) => m.JobPage);
const artifacts = chunk(() => import("./ci/Artifacts"));
const ArtifactBrowser = artifacts.page((m) => m.ArtifactBrowser);
const schedules = chunk(() => import("./ci/Schedules"));
const Schedules = schedules.page((m) => m.Schedules);
const environments = chunk(() => import("./ci/Environments"));
const Environments = environments.page((m) => m.Environments);
const EnvironmentPage = environments.page((m) => m.EnvironmentPage);
const settings = chunk(() => import("./Settings"));
const ProjectSettings = settings.page((m) => m.ProjectSettings);
const audit = chunk(() => import("./Audit"));
const ProjectAuditLog = audit.page((m) => m.ProjectAuditLog);
const security = chunk(() => import("./Security"));
const SecurityPage = security.page((m) => m.SecurityPage);
const registry = chunk(() => import("./Registry"));
const Registry = registry.page((m) => m.Registry);
const edit = chunk(() => import("./Edit"));
const EditFile = edit.page((m) => m.EditFile);
const smartView = chunk(() => import("./SmartView"));
const SmartView = smartView.page((m) => m.SmartView);
const ide = chunk(() => import("./ide/Ide"));
const analytics = chunk(() => import("./Analytics"));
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
    case "merge_requests":
      return mrs.preload();
    case "issues":
    case "labels":
      return issues.preload();
    case "pipelines":
      return pipelines.preload();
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
      return registry.preload();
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

export type Ctx = { p: S["ProjectDetail"]; base: string; web: string; setRef?: (r: string) => void };

// what the menu calls them, in English: the breadcrumbs say it as the menu does (Shell.tsx)
const SECTIONS: Record<string, string> = {
  tree: menu.files,
  blob: menu.files,
  // a file's blame is its page, Blame chosen
  blame: menu.files,
  smart_view: menu.smart_view,
  commits: menu.commits,
  commit: menu.commits,
  branches: menu.branches,
  tags: menu.tags,
  releases: menu.releases,
  container_registry: menu.container_registry,
  security: menu.security,
  audit: menu.audit_log,
  compare: menu.compare,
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

/** Sidebar + breadcrumbs for a project page. */
function ProjectNav({ p, rest, gitRef }: { p: S["ProjectDetail"]; rest: string; gitRef?: string }) {
  const { t } = useTranslation(["nav", "milestones"]);
  const [section, ...more] = rest.split("/");
  const crumbs: { label: string; to?: string }[] = [];
  // a job's page reads it; its crumbs follow (nothing fetched here)
  const jobId = section === "jobs" && /^\d+$/.test(more[0] ?? "") ? Number(more[0]) : 0;
  const job = useQuery({ queryKey: ["job", p.id, jobId], queryFn: () => api.get<S["JobDetail"]>(`/projects/${p.id}/jobs/${jobId}`), enabled: false });
  // an environment's and a milestone's pages read theirs: their crumb is their name
  const envId = section === "environments" && /^\d+$/.test(more[0] ?? "") ? Number(more[0]) : 0;
  const env = useQuery({ queryKey: ["environment", p.id, envId], queryFn: () => api.get<S["EnvironmentDetail"]>(`/projects/${p.id}/environments/${envId}`), enabled: false });
  const msId = section === "milestones" && /^\d+$/.test(more[0] ?? "") ? Number(more[0]) : 0;
  const ms = useQuery({ queryKey: ["milestone", p.id, msId], queryFn: () => api.get<S["MilestoneDetail"]>(`/projects/${p.id}/milestones/${msId}`), enabled: false });
  const web = `/${p.full_path}`;
  // the audit log is shown under Security
  if (section === "audit") crumbs.push({ label: "Security", to: `${web}/-/security` });
  if (Object.hasOwn(SECTIONS, section)) crumbs.push({ label: SECTIONS[section], to: section === "commit" ? refLink(web, "commits", gitRef ?? p.default_branch ?? "main") : section === "tree" || section === "blob" || section === "blame" ? filesLink(web, gitRef ?? p.default_branch ?? "main") : section === "jobs" ? `${web}/-/pipelines` : `${web}/-/${section}` });
  if (section === "merge_requests" && more[0]) crumbs.push({ label: more[0] === "new" ? "New" : `!${more[0]}` });
  if (section === "issues" && more[0]) crumbs.push({ label: more[0] === "new" ? t("crumb.new") : `#${more[0]}` });
  if (section === "commit" && more[0]) crumbs.push({ label: more[0].slice(0, 8) });
  if (section === "pipelines" && more[0] && more[0] !== "new") crumbs.push({ label: `#${more[0]}` });
  if (section === "jobs" && more[0]) {
    // under its pipeline, once the job page has read it
    if (job.data) crumbs.push({ label: `#${job.data.pipeline_iid}`, to: `${web}/-/pipelines/${job.data.pipeline_iid}` });
    crumbs.push({ label: job.data?.name ?? `Job #${more[0]}`, to: more[1] ? `${web}/-/jobs/${more[0]}` : undefined });
    if (more[1] === "artifacts") crumbs.push({ label: "Artifacts" });
  }
  if (envId) crumbs.push({ label: env.data?.name ?? "Environment" });
  if (section === "settings" && more.length === 1) {
    const page = settingsPage(more[0]);
    if (page) crumbs.push({ label: page.label });
  }
  if (section === "milestones" && more[0] === "new") crumbs.push({ label: t("crumb.new") });
  if (msId) {
    crumbs.push({ label: ms.data?.title ?? t("milestones:fact.label"), to: more[1] ? `${web}/-/milestones/${msId}` : undefined });
    if (more[1] === "edit") crumbs.push({ label: t("crumb.edit") });
  }
  if (section === "releases" && more[0]) crumbs.push({ label: more.length === 1 && more[0] === "new" ? "New" : more.at(-1) === "edit" ? `Edit ${more.slice(0, -1).join("/")}` : more.join("/") });
  // the folder shown (its address is `<ref>/<path>`), which the file finder's code search keeps to
  const tail = more.join("/");
  const folder = section === "tree" && gitRef && (tail === gitRef || tail.startsWith(`${gitRef}/`)) ? tail.slice(gitRef.length + 1) : undefined;
  useSetNav({ kind: "project", project: p, ref: gitRef, ide: section === "ide", folder, crumbs }, [p, rest, gitRef, job.data?.pipeline_iid, job.data?.name, env.data?.name, ms.data?.title, t]);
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
  // every page of the project follows its CI and its Smart View: what they feed refreshes as jobs
  // end, and as maps come in
  useCiLive(id);
  useMapLive(id);
  const [gitRef, setRef] = useState<string | undefined>();
  const top = rest.split("/")[0];
  // the Smart View's graph takes the room a wide screen has; the web IDE, the whole window
  return (
    <div className={top === "smart_view" ? "page wide" : top === "ide" ? "page page-ide" : ["tree", "blob", "blame"].includes(top) ? "page page-code" : "page"}>
      {q.isLoading && <KeepNav />}
      <Q q={q}>
        {(p) => {
          const ctx: Ctx = { p, base: `/projects/${id}/repository`, web: `/${fullPath}`, setRef };
          const [section, ...more] = rest.split("/");
          const tail = more.join("/");
          const ref = p.default_branch ?? "main";
          return (
            <>
              <ProjectNav p={p} rest={rest} gitRef={gitRef} />
              {section === "" && <ProjectHeader ctx={ctx} />}
              <ArchivedBanner p={p} />
              <StorageBanner p={p} />
              {/* the Overview is everyone's: without code it says why, beside what they may read */}
              {!p.can_read_code && !READ_WITHOUT_CODE.includes(section) && knownSection(section) ? (
                <NoAccess p={p} needs="reporter" />
              ) : p.empty_repo && ["tree", "blob", "commits", "merge_requests", "pipelines", "smart_view", "ide"].includes(section) ? (
                <EmptyRepo p={p} />
              ) : (
                // a section still loading: a spinner here, the header and sidebar stay
                // a name in the code leads to its definition, in every code view
                <CodeNav ctx={ctx}>
                  <Suspense fallback={<Spinner page />}>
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
                    {section === "container_registry" && <Registry ctx={ctx} />}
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
                    {section === "pipelines" && /^\d+$/.test(more[0] ?? "") && <PipelinePage ctx={ctx} iid={Number(more[0])} />}
                    {section === "jobs" && /^\d+$/.test(more[0] ?? "") && !more[1] && <JobPage ctx={ctx} jobId={Number(more[0])} />}
                    {section === "jobs" && /^\d+$/.test(more[0] ?? "") && more[1] === "artifacts" && <ArtifactBrowser ctx={ctx} jobId={Number(more[0])} />}
                    {section === "pipeline_schedules" && (p.can_push ? <Schedules ctx={ctx} /> : <NoAccess p={p} needs="developer" />)}
                    {section === "environments" && (more.length === 0 || more[0] === "stopped") && <Environments ctx={ctx} stopped={more[0] === "stopped"} />}
                    {section === "environments" && /^\d+$/.test(more[0] ?? "") && <EnvironmentPage ctx={ctx} id={Number(more[0])} />}
                    {!knownSection(section) && <NotFound />}
                  </Suspense>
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
  return p.archived && p.can_own && more.length === 0;
}

/** On every page of an archived project: it is read-only; its Owner unarchives it here. */
function ArchivedBanner({ p }: { p: S["ProjectDetail"] }) {
  const qc = useQueryClient();
  const toast = useToast();
  if (!p.archived) return null;
  return (
    <div className="banner neutral" role="status">
      <Archive size={16} />
      <span className="grow small">
        This project is <strong>archived</strong>: everything stays readable, nothing can change (code, issues, merge requests, CI, settings).
      </span>
      {p.can_own && (
        <button
          className="btn small"
          onClick={async () => {
            try {
              await api.post(`/projects/${p.id}/unarchive`);
              toast.ok("Unarchived");
              qc.invalidateQueries();
            } catch (e) {
              toast.error(e);
            }
          }}
        >
          Unarchive
        </button>
      )}
    </div>
  );
}

/** For who can push: the storage quota (the project's, or its namespace's) is 80% or 100% full. */
function StorageBanner({ p }: { p: S["ProjectDetail"] }) {
  const w = p.storage_warning;
  if (!w || p.archived) return null;
  const what = w.scope === "namespace" ? <>The storage of <strong>{w.namespace}</strong></> : <>This project's storage</>;
  return (
    <div className={`banner${w.level >= 100 ? " danger" : ""}`} role="status">
      <HardDrive size={16} />
      <span className="grow small">
        {what} is {w.level >= 100 ? <strong>full</strong> : <>{w.level}% full</>}
        {w.level >= 100
          ? ": new pushes, commits, merges, LFS files, CI artifacts, images and uploads are refused until something is deleted or the quota is raised."
          : ": once it is full, new pushes, commits, merges, LFS files, CI artifacts, images and uploads are refused."}
        {p.can_admin && (
          <>
            {" "}
            <Link to={`/${p.full_path}/-/settings#storage`}>See what it keeps</Link>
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
  if (res?.path && folder.error) return <Q q={folder}>{() => null}</Q>;
  return (
    <Q q={r}>
      {(res) => (
        <div className="stack files-page">
          {/* the menu names the page; assistive tech gets its title */}
          {res.path === "" && <h1 className="visually-hidden">Files</h1>}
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

const NoCode = () => <p className="muted">You can see this project but not its code. Ask a maintainer for the Reporter role.</p>;

function EmptyRepo({ p }: { p: S["ProjectDetail"] }) {
  const branch = p.default_branch ?? "main";
  const sha256 = p.object_format === "sha256";
  return (
    <div className="stack">
      <div className="card">
        <div className="card-head">
          <strong className="grow">This repository is empty</strong>
        </div>
        <div className="card-body stack">
          <CloneBox p={p} />
          {p.can_push ? (
            <>
              <p style={{ margin: 0 }}>Push an existing {sha256 && "SHA-256 "}repository:</p>
              <Commands text={`git remote add origin ${p.ssh_url}\ngit push -u origin ${branch}`} />
              {sha256 && (
                <>
                  <p style={{ margin: 0 }}>Or start one, in a new folder:</p>
                  <Commands text={`git init --object-format=sha256 -b ${branch}\ngit commit --allow-empty -m "First commit"\ngit remote add origin ${p.ssh_url}\ngit push -u origin ${branch}`} />
                  <p className="muted small" style={{ margin: 0 }}>
                    A SHA-1 repository, which <code>git init</code> makes by default, is refused.
                  </p>
                </>
              )}
              <p className="muted small" style={{ margin: 0 }}>
                The default branch <code>{branch}</code> is protected: Maintainers push to it, Developers push other branches.
              </p>
            </>
          ) : (
            <p className="muted">Nothing has been pushed yet.</p>
          )}
        </div>
      </div>
    </div>
  );
}
