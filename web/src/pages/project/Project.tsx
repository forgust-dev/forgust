import { Suspense, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { Archive, ArrowRight, BookOpen, Building2, CalendarDays, GitBranch, GitCommitHorizontal, Globe, Handshake, HardDrive, History as HistoryIcon, Lock, RefreshCw, Scale, ShieldCheck, UserCheck, Users as UsersIcon } from "lucide-react";
import { api, bytes, qs, timeAgo, type S, encPath, filesLink, refLink, refName } from "../../api/client";
import { StatusBadge } from "./ci/Status";
import { fetchers, keys } from "../../prefetch";
import { awaiting, Badge, CopyField, NotFound, Q, Spinner, Tile, StateBadge } from "../../components/ui";
import { KeepNav, useSetNav } from "../../shell/nav";
import { Blame, Blob, ReadmeCard, Tree, useBranches, useReadme, useResolved } from "./Code";
import { CodeLayout } from "./FileTree";
import { Commit, Commits } from "./History";
import { Branches, Compare, Tags } from "./Refs";
import { MilestoneForm, MilestonePage, MilestonesPage } from "./Milestones";
import { NotificationBell } from "../../components/Notifications";
import { useSession } from "../../session";
import { useToast } from "../../shell/toast";
import { Members } from "../../components/Members";
import { RecentBranchBanner, useOpenMrs } from "./MrStack";
import { settingsPage } from "./settingsPages";
import { chunk } from "../../lazy";

// each section loads with its first visit (the repository's home needs none of these)
const mrs = chunk(() => import("./MergeRequests"));
const issues = chunk(() => import("./Issues"));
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
const RunPipeline = pipelines.page((m) => m.RunPipeline);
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
  }
}

export type Ctx = { p: S["ProjectDetail"]; base: string; web: string; setRef?: (r: string) => void };

const SECTIONS: Record<string, string> = {
  tree: "Files",
  blob: "Files",
  blame: "Blame",
  smart_view: "Smart View",
  commits: "Commits",
  commit: "Commits",
  branches: "Branches",
  tags: "Tags",
  releases: "Releases",
  container_registry: "Container registry",
  security: "Security",
  audit: "Audit log",
  compare: "Compare",
  members: "Members",
  merge_requests: "Merge requests",
  issues: "Issues",
  labels: "Labels",
  milestones: "Milestones",
  settings: "Settings",
  pipelines: "Pipelines",
  jobs: "Jobs",
  pipeline_schedules: "Schedules",
  environments: "Environments",
  ide: "Web IDE",
};

/** Sections with no breadcrumb: the project's home and the file editor's actions. */
const UNTITLED = ["", "edit", "new", "delete"];
const knownSection = (section: string) => UNTITLED.includes(section) || Object.hasOwn(SECTIONS, section);

/** Sidebar + breadcrumbs for a project page. */
function ProjectNav({ p, rest, gitRef }: { p: S["ProjectDetail"]; rest: string; gitRef?: string }) {
  const [section, ...more] = rest.split("/");
  const crumbs: { label: string; to?: string }[] = [];
  const web = `/${p.full_path}`;
  // the audit log is shown under Security
  if (section === "audit") crumbs.push({ label: "Security", to: `${web}/-/security` });
  if (Object.hasOwn(SECTIONS, section)) crumbs.push({ label: SECTIONS[section], to: section === "commit" ? refLink(web, "commits", gitRef ?? p.default_branch ?? "main") : section === "tree" || section === "blob" ? filesLink(web, gitRef ?? p.default_branch ?? "main") : section === "jobs" ? `${web}/-/pipelines` : `${web}/-/${section}` });
  if (section === "merge_requests" && more[0]) crumbs.push({ label: more[0] === "new" ? "New" : `!${more[0]}` });
  if (section === "issues" && more[0]) crumbs.push({ label: more[0] === "new" ? "New" : `#${more[0]}` });
  if (section === "commit" && more[0]) crumbs.push({ label: more[0].slice(0, 8) });
  if (section === "pipelines" && more[0]) crumbs.push({ label: more[0] === "new" ? "Run" : `#${more[0]}` });
  if (section === "jobs" && more[0]) crumbs.push({ label: `#${more[0]}` });
  if (section === "environments" && /^\d+$/.test(more[0] ?? "")) crumbs.push({ label: "Environment" });
  if (section === "settings" && more.length === 1) {
    const page = settingsPage(more[0]);
    if (page) crumbs.push({ label: page.label });
  }
  if (section === "milestones" && more[0]) crumbs.push({ label: more[0] === "new" ? "New" : more[1] === "edit" ? "Edit" : `Milestone` });
  if (section === "releases" && more[0]) crumbs.push({ label: more.length === 1 && more[0] === "new" ? "New" : more.at(-1) === "edit" ? `Edit ${more.slice(0, -1).join("/")}` : more.join("/") });
  useSetNav({ kind: "project", project: p, ref: gitRef, ide: section === "ide", crumbs }, [p, rest, gitRef]);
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
    if (!ctx.p.can_push) return <NotFound />;
    return edit ? <ReleaseForm ctx={ctx} tag={more.slice(0, -1).join("/")} /> : <ReleaseForm ctx={ctx} />;
  }
  return <ReleasePage ctx={ctx} tag={more.join("/")} />;
}

export function ProjectPage({ id, fullPath, rest }: { id: number; fullPath: string; rest: string }) {
  const q = useQuery({ queryKey: keys.project(id), queryFn: () => fetchers.project(id) });
  const [gitRef, setRef] = useState<string | undefined>();
  const top = rest.split("/")[0];
  // the Smart View's graph takes the room a wide screen has; the web IDE, the whole window
  return (
    <div className={top === "smart_view" ? "page wide" : top === "ide" ? "page page-ide" : "page"}>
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
              {section === "" && <ProjectHeader p={p} />}
              <ArchivedBanner p={p} />
              <StorageBanner p={p} />
              {!p.can_read_code && !["members", "issues", "labels", "milestones"].includes(section) ? (
                <p className="muted">You can see this project but not its code. Ask a maintainer for the Reporter role.</p>
              ) : p.empty_repo && ["", "tree", "blob", "commits", "merge_requests", "pipelines", "smart_view", "ide"].includes(section) ? (
                <EmptyRepo p={p} />
              ) : (
                // a section still loading: a spinner here, the header and sidebar stay
                <Suspense fallback={<Spinner page />}>
                  {section === "" && <Overview ctx={ctx} />}
                  {/* one layout for a folder, a file and its blame: the files beside them stay as you go */}
                  {(section === "tree" || section === "blob" || section === "blame") && (
                    <CodeLayout ctx={ctx} kind={section === "tree" ? "tree" : "blob"} refAndPath={tail}>
                      {section === "tree" && <TreeRoute ctx={ctx} refAndPath={tail} />}
                      {section === "blob" && <Blob ctx={ctx} refAndPath={tail} />}
                      {section === "blame" && <Blame ctx={ctx} refAndPath={tail} />}
                    </CodeLayout>
                  )}
                  {section === "smart_view" && <SmartView ctx={ctx} />}
                  {section === "ide" && (p.can_write_repository ? <Ide ctx={ctx} refAndPath={tail || ref} /> : <NotFound />)}
                  {(section === "edit" || section === "new" || section === "delete") && (p.can_write_repository ? <EditFile ctx={ctx} refAndPath={tail} mode={section} /> : <NotFound />)}
                  {section === "commits" && <Commits ctx={ctx} refAndPath={tail || ref} />}
                  {section === "commit" && <Commit ctx={ctx} sha={tail} />}
                  {section === "branches" && <Branches ctx={ctx} />}
                  {section === "tags" && <Tags ctx={ctx} />}
                  {section === "releases" && <ReleaseRoute ctx={ctx} more={more} />}
                  {section === "container_registry" && <Registry ctx={ctx} />}
                  {section === "security" && <SecurityPage ctx={ctx} />}
                  {section === "audit" && (p.can_admin && more.length === 0 ? <ProjectAuditLog ctx={ctx} /> : <NotFound />)}
                  {section === "compare" && <Compare ctx={ctx} spec={tail} />}
                  {section === "members" && <Members base={`/projects/${id}`} canManage={p.can_admin} kind="project" />}
                  {section === "issues" && more.length === 0 && <IssueList ctx={ctx} />}
                  {section === "issues" && more[0] === "new" && <NewIssue ctx={ctx} />}
                  {section === "issues" && /^\d+$/.test(more[0] ?? "") && <IssuePage ctx={ctx} iid={Number(more[0])} />}
                  {section === "labels" && <LabelsPage ctx={ctx} />}
                  {section === "milestones" && more.length === 0 && <MilestonesPage ctx={ctx} />}
                  {section === "milestones" && more[0] === "new" && (p.can_push ? <MilestoneForm ctx={ctx} /> : <NotFound />)}
                  {section === "milestones" && /^\d+$/.test(more[0] ?? "") && more[1] === "edit" && (p.can_push ? <MilestoneForm ctx={ctx} id={Number(more[0])} /> : <NotFound />)}
                  {section === "milestones" && /^\d+$/.test(more[0] ?? "") && !more[1] && <MilestonePage ctx={ctx} id={Number(more[0])} />}
                  {section === "merge_requests" && more.length === 0 && <MergeRequestList ctx={ctx} />}
                  {section === "merge_requests" && more[0] === "new" && <NewMergeRequest ctx={ctx} />}
                  {section === "merge_requests" && /^\d+$/.test(more[0] ?? "") && (
                    <MergeRequestPage key={more[0]} ctx={ctx} iid={Number(more[0])} tab={more[1] === "commits" ? "commits" : more[1] === "diffs" ? "diffs" : "overview"} />
                  )}
                  {section === "settings" && (canOpenSettings(p, more) ? <ProjectSettings ctx={ctx} page={more[0] ?? ""} /> : <NotFound />)}
                  {section === "pipelines" && more.length === 0 && <PipelineList ctx={ctx} />}
                  {section === "pipelines" && more[0] === "new" && <RunPipeline ctx={ctx} />}
                  {section === "pipelines" && /^\d+$/.test(more[0] ?? "") && <PipelinePage ctx={ctx} iid={Number(more[0])} />}
                  {section === "jobs" && /^\d+$/.test(more[0] ?? "") && !more[1] && <JobPage ctx={ctx} jobId={Number(more[0])} />}
                  {section === "jobs" && /^\d+$/.test(more[0] ?? "") && more[1] === "artifacts" && <ArtifactBrowser ctx={ctx} jobId={Number(more[0])} />}
                  {section === "pipeline_schedules" && (p.can_push ? <Schedules ctx={ctx} /> : <NotFound />)}
                  {section === "environments" && (more.length === 0 || more[0] === "stopped") && <Environments ctx={ctx} stopped={more[0] === "stopped"} />}
                  {section === "environments" && /^\d+$/.test(more[0] ?? "") && <EnvironmentPage ctx={ctx} id={Number(more[0])} />}
                  {!knownSection(section) && <NotFound />}
                </Suspense>
              )}
            </>
          );
        }}
      </Q>
    </div>
  );
}

const VISIBILITY_ICON: Record<string, ReactNode> = { private: <Lock size={12} />, internal: <Building2 size={12} />, public: <Globe size={12} /> };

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

/** For who can push: the storage quota (the project's, or its namespace's) is 80 % or 100 % full. */
function StorageBanner({ p }: { p: S["ProjectDetail"] }) {
  const w = p.storage_warning;
  if (!w || p.archived) return null;
  const what = w.scope === "namespace" ? <>The storage of <strong>{w.namespace}</strong></> : <>This project's storage</>;
  return (
    <div className={`banner${w.level >= 100 ? " danger" : ""}`} role="status">
      <HardDrive size={16} />
      <span className="grow small">
        {what} is {w.level >= 100 ? <strong>full</strong> : <>{w.level} % full</>}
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

/** `github.com/owner/repo` from a repository's address. */
const hostPath = (u: string) => {
  try {
    const x = new URL(u);
    return `${x.host}${x.pathname.replace(/\.git$/, "")}`;
  } catch {
    return u;
  }
};

function ProjectHeader({ p }: { p: S["ProjectDetail"] }) {
  const { user } = useSession();
  return (
    <div className="page-head repo-head">
      <div className="row wrap" style={{ gap: 12 }}>
        <Tile name={p.name} src={p.avatar_url} big />
        <h1 style={{ margin: 0 }}>{p.name}</h1>
        <span className="pill">
          {VISIBILITY_ICON[p.visibility]}
          {p.visibility[0].toUpperCase() + p.visibility.slice(1)}
        </span>
        {p.ref_format === "reftable" && <span className="pill">reftable</span>}
        {p.pull_mirror && (
          <span className="pill" title={`Its branches and tags come from ${p.pull_mirror}, and are read-only here`}>
            <RefreshCw size={13} /> Mirror of {hostPath(p.pull_mirror)}
          </span>
        )}
        {p.archived && (
          <StateBadge tone="neutral" icon={Archive} title={p.archived_at ? `Archived ${new Date(p.archived_at).toLocaleString()}` : undefined}>
            Archived
          </StateBadge>
        )}
        <span className="grow" />
        {p.access_level !== "none" && <Badge>{p.access_level}</Badge>}
        {user && <NotificationBell projectId={p.id} name={p.name} />}
      </div>
      {p.description && <p className="repo-desc">{p.description}</p>}
    </div>
  );
}

/** Share of each language, as a bar and a legend (small ones grouped as "Other"). */
function Languages({ langs }: { langs: S["LanguageShare"][] }) {
  const total = langs.reduce((t, l) => t + l.bytes, 0) || 1;
  const shown = langs.filter((l) => l.bytes / total >= 0.005).slice(0, 8);
  const rest = total - shown.reduce((t, l) => t + l.bytes, 0);
  const rows = [...shown.map((l) => ({ name: l.name, color: l.color, bytes: l.bytes })), ...(rest > 0 ? [{ name: "Other", color: "var(--text-faint)", bytes: rest }] : [])];
  const pct = (b: number) => {
    const v = (100 * b) / total;
    return v >= 10 ? v.toFixed(0) : v.toFixed(1);
  };
  return (
    <section className="side-card languages">
      <h2>Languages</h2>
      <div className="lang-bar" role="img" aria-label={rows.map((r) => `${r.name} ${pct(r.bytes)}%`).join(", ")}>
        {rows.map((r) => (
          <span key={r.name} style={{ flexGrow: r.bytes, background: r.color }} title={`${r.name} ${pct(r.bytes)}%`} />
        ))}
      </div>
      <ul>
        {rows.map((r) => (
          <li key={r.name}>
            <span className="lang-dot" style={{ background: r.color }} />
            <strong>{r.name}</strong> <span className="muted">{pct(r.bytes)}%</span>
          </li>
        ))}
      </ul>
    </section>
  );
}

/** Right column of the overview: what the project is and how it is doing. */
type Community = { kind: string; label: string; icon: ReactNode; path: string };

/** The files a project shows about itself (GitHub's community files), at the root. */
const COMMUNITY: { kind: string; label: string; icon: ReactNode; re: RegExp }[] = [
  { kind: "license", label: "License", icon: <Scale size={15} />, re: /^(licen[cs]e|copying)(\.(md|txt|rst))?$/i },
  { kind: "security", label: "Security policy", icon: <ShieldCheck size={15} />, re: /^security(\.(md|txt|rst))?$/i },
  { kind: "contributing", label: "Contributing", icon: <Handshake size={15} />, re: /^contributing(\.(md|txt|rst))?$/i },
  { kind: "conduct", label: "Code of conduct", icon: <UsersIcon size={15} />, re: /^code[_-]of[_-]conduct(\.(md|txt|rst))?$/i },
  { kind: "changelog", label: "Changelog", icon: <HistoryIcon size={15} />, re: /^(changelog|changes|history)(\.(md|txt|rst))?$/i },
  { kind: "codeowners", label: "Code owners", icon: <UserCheck size={15} />, re: /^codeowners$/i },
];

function communityFiles(entries: S["TreeEntry"][]): Community[] {
  const out: Community[] = [];
  for (const c of COMMUNITY) {
    const e = entries.find((x) => x.kind === "blob" && c.re.test(x.name));
    if (e) out.push({ kind: c.kind, label: c.label, icon: c.icon, path: e.path });
  }
  return out;
}

/** The common licenses, recognized from the first lines of the file. */
function licenseName(text: string): string | null {
  const t = text.replace(/\s+/g, " ");
  const known: [RegExp, string][] = [
    [/MIT License|Permission is hereby granted, free of charge/i, "MIT license"],
    [/Apache License,? Version 2\.0/i, "Apache-2.0 license"],
    [/GNU AFFERO GENERAL PUBLIC LICENSE Version 3/i, "AGPL-3.0 license"],
    [/GNU LESSER GENERAL PUBLIC LICENSE Version 3/i, "LGPL-3.0 license"],
    [/GNU GENERAL PUBLIC LICENSE Version 3/i, "GPL-3.0 license"],
    [/GNU GENERAL PUBLIC LICENSE Version 2/i, "GPL-2.0 license"],
    [/Mozilla Public License,? (Version|v\.) 2\.0/i, "MPL-2.0 license"],
    [/BSD 3-Clause|Neither the name of/i, "BSD-3-Clause license"],
    [/BSD 2-Clause|Redistribution and use in source and binary forms/i, "BSD-2-Clause license"],
    [/ISC License/i, "ISC license"],
    [/This is free and unencumbered software released into the public domain/i, "Unlicense"],
  ];
  return known.find(([re]) => re.test(t))?.[1] ?? null;
}

/**
 * The Files page: a branch's (or tag's, or commit's) root, the same whichever way it is reached
 * (the sidebar, the path above a folder, "..", the branch picker): its files and README, and
 * nothing else; what the project is and how it is doing is its Overview's.
 */
function FilesRoot({ ctx, refAndPath, gitRef }: { ctx: Ctx; refAndPath: string; gitRef: string }) {
  const { p } = ctx;
  // the recent branches' banner stands above the files, asked with them and waited for: coming
  // after the files, it pushed them down. The list reads the same keys.
  const entries = useRootEntries(p.id, gitRef);
  const pusher = p.can_push && !p.empty_repo;
  const branches = useBranches(ctx, pusher);
  const open = useOpenMrs(ctx, pusher);
  if (awaiting(entries.resolved) || awaiting(entries.root) || awaiting(branches) || awaiting(open)) return <Spinner page />;
  return (
    <div className="stack">
      <RecentBranchBanner ctx={ctx} />
      <Tree ctx={ctx} refAndPath={refAndPath} />
    </div>
  );
}

/**
 * The project's own address: what it is (its README) and what is known of its default branch
 * beside it. The head above it is the page's (ProjectHeader).
 */
function Overview({ ctx }: { ctx: Ctx }) {
  const { p } = ctx;
  const ref = p.default_branch ?? "main";
  // what stands beside the README or above it on a phone, asked with it and waited for
  const pipeline = useLatestPipeline(p.id, ref);
  const entries = useRootEntries(p.id, ref);
  const readme = useReadme(ctx, entries.resolved.data);
  // the branch you just pushed greets you here too, as on Files
  const pusher = p.can_push && !p.empty_repo;
  const branches = useBranches(ctx, pusher);
  const open = useOpenMrs(ctx, pusher);
  // asked now and not waited for (slow on a big repository): its rows keep their place
  useRepoStats(p.id, ref);
  if (awaiting(pipeline) || awaiting(entries.resolved) || awaiting(entries.root) || awaiting(readme) || awaiting(branches) || awaiting(open)) return <Spinner page />;
  return (
    <div className="repo-layout overview">
      <div className="repo-main stack">
        <RecentBranchBanner ctx={ctx} />
        {readme.data && <ReadmeCard ctx={ctx} gitRef={ref} readme={readme.data} />}
      </div>
      <RepoAbout ctx={ctx} gitRef={ref} />
      <RepoLanguages ctx={ctx} gitRef={ref} />
    </div>
  );
}

/** The latest pipeline of a ref: the Files page's card. */
const useLatestPipeline = (projectId: number, ref: string) =>
  useQuery({
    queryKey: ["pipelines", projectId, "latest", ref],
    queryFn: () => api.get<S["PipelineSummary"][]>(`/projects/${projectId}/pipelines${qs({ ref, per_page: 1 })}`),
  });

/** What is known of a ref's files: their languages, the commits, the size. */
const useRepoStats = (projectId: number, ref: string) =>
  useQuery({
    queryKey: ["repo-stats", projectId, ref],
    queryFn: () => api.get<S["RepoStats"]>(`/projects/${projectId}/repository/stats${qs({ ref })}`),
    staleTime: 60_000,
  });

/** The entries at a ref's root, which the file list reads too (same keys): one request. */
function useRootEntries(projectId: number, ref: string) {
  const resolved = useQuery({ queryKey: keys.resolve(projectId, ref), queryFn: () => fetchers.resolve(projectId, ref), staleTime: 5_000 });
  const root = useQuery({
    queryKey: keys.tree(projectId, resolved.data?.commit ?? "", resolved.data?.path ?? ""),
    queryFn: () => fetchers.tree(projectId, resolved.data!.commit, resolved.data!.path),
    enabled: !!resolved.data,
    staleTime: 60_000,
  });
  return { resolved, root };
}

/** A ref's languages: under About, and on a phone after the files (they come late). */
function RepoLanguages({ ctx, gitRef }: { ctx: Ctx; gitRef: string }) {
  const stats = useRepoStats(ctx.p.id, gitRef);
  return stats.data && stats.data.languages.length > 0 ? <Languages langs={stats.data.languages} /> : null;
}

/** `/-/tree/<ref>/<path>`: a folder, or at a ref's root the Files page. */
function TreeRoute({ ctx, refAndPath }: { ctx: Ctx; refAndPath: string }) {
  const r = useResolved(ctx, refAndPath);
  return <Q q={r}>{(res) => (res.path === "" ? <FilesRoot ctx={ctx} refAndPath={refAndPath} gitRef={res.ref} /> : <Tree ctx={ctx} refAndPath={refAndPath} />)}</Q>;
}

function RepoAbout({ ctx, gitRef }: { ctx: Ctx; gitRef?: string }) {
  const { p } = ctx;
  // what is known of the ref being read: its pipeline, its languages, its files
  const ref = gitRef ?? p.default_branch ?? "main";
  const pipeline = useLatestPipeline(p.id, ref);
  const last = pipeline.data?.[0];
  const stats = useRepoStats(p.id, ref);
  const { root } = useRootEntries(p.id, ref);
  const files = communityFiles(root.data?.entries ?? []);
  const licenseFile = files.find((f) => f.kind === "license")?.path;
  const license = useQuery({
    queryKey: ["license", p.id, root.data?.commit, licenseFile],
    queryFn: async () => {
      const r = await fetch(`${ctx.web}/-/raw/${encodeURIComponent(root.data!.commit)}/${encPath(licenseFile!)}`, { credentials: "same-origin" });
      return r.ok ? licenseName((await r.text()).slice(0, 4000)) : null;
    },
    enabled: !!licenseFile && !!root.data,
    staleTime: Infinity,
  });
  return (
    <aside className="repo-about" aria-label="About this project">
      {last && (
        <section className="side-card ci-card" aria-label={`Latest pipeline on ${refName(ref)}`}>
          <h2>
            <span>
              Pipeline on <code>{refName(ref)}</code>
            </span>
            <StatusBadge status={last.status} />
          </h2>
          <p>
            Last run on{" "}
            <Link className="mono" to={`${ctx.web}/-/commit/${last.sha}`}>
              {last.sha.slice(0, 8)}
            </Link>
            {last.commit_title && <> · {last.commit_title}</>}
          </p>
          <Link className="ci-link" to={`${ctx.web}/-/pipelines/${last.iid}`}>
            Pipeline #{last.iid} <ArrowRight size={14} />
          </Link>
        </section>
      )}
      <section className="side-card">
        <h2>About</h2>
        {/* the description is under the project's name, in the header */}
        <ul>
          <li>
            <BookOpen size={15} />
            <a href="#readme">Readme</a>
          </li>
          {files.map((f) => (
            <li key={f.path}>
              {f.icon}
              <Link to={refLink(ctx.web, "blob", ref, f.path)}>{f.kind === "license" && license.data ? license.data : f.label}</Link>
            </li>
          ))}
          {/* while the numbers come, their rows keep their place: nothing under them moves */}
          {stats.isLoading ? (
            <li>
              <GitCommitHorizontal size={15} />
              <span>
                <span className="skeleton" style={{ width: 84 }} />
              </span>
            </li>
          ) : (
            stats.data && (
              <li>
                <GitCommitHorizontal size={15} />
                <Link to={refLink(ctx.web, "commits", ref)}>
                  {stats.data.commit_count.toLocaleString()} commit{stats.data.commit_count === 1 ? "" : "s"}
                </Link>
              </li>
            )
          )}
          <li>
            <GitBranch size={15} />
            <span>
              Default branch <code>{p.default_branch ?? ref}</code>
            </span>
          </li>
          <li>
            <CalendarDays size={15} />
            <span>Created {timeAgo(p.created_at)}</span>
          </li>
          {stats.isLoading ? (
            <li>
              <HardDrive size={15} />
              <span>
                <span className="skeleton" style={{ width: 56 }} />
              </span>
            </li>
          ) : (
            stats.data && (
              <li>
                <HardDrive size={15} />
                <span>
                  {bytes(stats.data.repository_bytes)}
                  {stats.data.lfs_objects > 0 && ` · LFS ${bytes(stats.data.lfs_bytes)}`}
                </span>
              </li>
            )
          )}
        </ul>
      </section>
    </aside>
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

function EmptyRepo({ p }: { p: S["ProjectDetail"] }) {
  const branch = p.default_branch ?? "main";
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
              <p style={{ margin: 0 }}>Push an existing repository:</p>
              <pre className="markdown" style={{ margin: 0 }}>
                <code>{`git remote add origin ${p.ssh_url}\ngit push -u origin ${branch}`}</code>
              </pre>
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
