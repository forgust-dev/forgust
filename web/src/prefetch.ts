import { queryOptions, useQuery, useQueryClient, type QueryClient, keepPreviousData } from "./api/query";
import { useRef } from "react";
import i18next from "i18next";
import { ApiError, api, nameOf, qs, type S } from "./api/client";
import { pageCode } from "./lazy";
import { useSession } from "./session";

// Query keys and fetchers shared by pages and hover prefetching, so a prefetch
// fills exactly the cache entry the next page reads.

const groupsQuery = queryOptions({ queryKey: ["groups"], queryFn: () => api.get<S["GroupDto"][]>("/groups"), staleTime: 60_000 });

/** The groups the user can see (dashboard, pickers, the palette). */
export const useGroups = (enabled = true) => useQuery({ ...groupsQuery, enabled });

const myGroupsQuery = queryOptions({ queryKey: ["groups", "mine"], queryFn: () => api.get<S["GroupDto"][]>("/groups?member=true"), staleTime: 60_000 });

/** The top-level groups the user belongs to: the sidebar's organizations. */
export const useMyGroups = (enabled = true) => useQuery({ ...myGroupsQuery, enabled });

/** A project or a group was made, renamed, moved, archived or deleted: the lists of
 *  yours (kept a minute) are read again where they show. */
export function refreshMine(qc: QueryClient) {
  for (const queryKey of [["my-projects"], ["my-project-states"], ["groups"], ["starred"]]) qc.invalidateQueries({ queryKey });
}

const myProjectsQuery = (search: string) =>
  queryOptions({
    queryKey: ["my-projects", search],
    queryFn: () => api.get<S["MyProject"][]>(`/user/projects${qs({ search, per_page: 100 })}`),
    staleTime: 60_000,
  });

/** The projects the user is a member of, the latest active first (the dashboard and its
 *  filter, the palette, the sidebar's recent projects, your work's cards). */
export const useMyProjects = (search = "", enabled = true) => useQuery({ ...myProjectsQuery(search), enabled, placeholderData: keepPreviousData });

/** The projects the user starred and may still read, the latest starred first: first in the
 *  switcher and on the Projects page. A star given or taken back asks it again, as a project
 *  renamed, archived or deleted does (`refreshMine`). */
export const useStarred = (enabled = true) =>
  useQuery({ queryKey: ["starred"], queryFn: () => api.get<S["ProjectDto"][]>("/user/starred"), staleTime: 5 * 60_000, enabled });

const myProjectStatesQuery = queryOptions({
  queryKey: ["my-project-states"],
  queryFn: () => api.get<S["ProjectState"][]>("/user/project_states"),
  staleTime: 30_000,
  retry: false,
});

/** How your projects are doing (open merge requests, latest pipeline), one request for
 *  the list (the server reports on the first, most active): the projects page, home's cards. */
export const useMyProjectStates = () => useQuery(myProjectStatesQuery);

const workQuery = queryOptions({ queryKey: ["work"], queryFn: () => api.get<S["Work"]>("/user/work"), staleTime: 15_000 });

/** Home: review requests, assignments, to-dos (the page and the sidebar badge). */
export const useWork = (enabled = true) => useQuery({ ...workQuery, enabled });

/** A container image of a project, or a chart: its page, its tags' and their crumbs; told by what is of
 *  its kind alone, where the two share a name. */
export const imageQuery = (projectId: number, id: number, part: S["RegistryPart"]) =>
  queryOptions({
    queryKey: ["registry", projectId, id, part],
    queryFn: () => api.get<S["ImageRepository"]>(`/projects/${projectId}/registry/repositories/${id}${qs({ charts: part === "helm" })}`),
  });

/** One of a project's packages: its page, its versions' and their crumbs. */
export const packageQuery = (projectId: number, id: number) =>
  queryOptions({ queryKey: ["registry", projectId, "packages", id], queryFn: () => api.get<S["PackageDetail"]>(`/projects/${projectId}/packages/${id}`) });

/** An image goes by the last part of its address: the project's own by the project's. */
export const imageName = (image: S["ImageRepository"]) => image.name || nameOf(image.location);

/** Where each kind of notification goes (the settings tab, and the bell for what shows on screen). */
export const useNotificationChannels = () =>
  useQuery({ queryKey: ["notifications", "channels"], queryFn: () => api.get<S["ChannelDto"][]>("/user/notification_channels"), staleTime: 60_000 });

const providersQuery = queryOptions({ queryKey: ["providers"], queryFn: () => api.get<S["Provider"][]>("/auth/providers") });

/** The sign-in providers configured here (the sign-in page, and who is linked to which). */
export const useProviders = () => useQuery(providersQuery);

/** Who has a picture, by username, with its version: `undefined` while it loads (no picture
 *  asked yet), `null` where it cannot be known (signed out: then each is asked). */
export function useAvatarVersions(): Record<string, number> | null | undefined {
  const { user } = useSession();
  const q = useQuery({ queryKey: ["avatars"], queryFn: () => api.get<Record<string, number>>("/avatars"), staleTime: 300_000, enabled: !!user });
  if (!user || q.isError) return null;
  return q.data;
}

const setupQuery = queryOptions({ queryKey: ["setup"], queryFn: () => api.get<S["SetupStatus"]>("/setup") });

/** What a signed-out page needs to know of the instance: whether it still waits for its first administrator, whether it sends email. */
export const useSetup = () => useQuery(setupQuery);

/** What the sign-in pages ask, as it is now: read before they show, their card comes whole, not empty and then taller. */
export const prefetchSignIn = (qc: QueryClient) => Promise.all([qc.prefetchQuery({ ...setupQuery, staleTime: 0 }), qc.prefetchQuery({ ...providersQuery, staleTime: 0 })]);

/**
 * Password and passkey sign-in are on; off, the providers alone. Undefined until the server
 * says (a failed answer counts as on): a password field shown, then taken away, leaves a
 * password manager's menu over what replaces it.
 */
export const useLocalSignIn = (): boolean | undefined => {
  const setup = useSetup();
  return setup.isPending ? undefined : setup.data?.local_sign_in !== false;
};

export const keys = {
  project: (id: number) => ["project", id] as const,
  pathResolve: (path: string) => ["resolve", path] as const,
  resolve: (pid: number, refAndPath: string) => ["resolve-ref", pid, refAndPath] as const,
  tree: (pid: number, commit: string, path: string) => ["tree", pid, commit, path] as const,
  /** a ref's root as it is now (the ref by name: it moves, unlike a commit) */
  rootAt: (pid: number, ref: string) => ["root-at", pid, ref] as const,
  readmeAt: (pid: number, ref: string) => ["readme-at", pid, ref] as const,
  blob: (pid: number, commit: string, path: string, ref: string) => ["blob", pid, commit, path, ref] as const,
  raw: (pid: number, commit: string, path: string) => ["raw", pid, commit, path] as const,
  mr: (pid: number, iid: number) => ["mr", pid, iid] as const,
  group: (id: number) => ["group", id] as const,
  /** what needs attention in a project: the menu's notes and the Overview's For you */
  attention: (pid: number) => ["attention", pid] as const,
};

const base = (pid: number) => `/projects/${pid}/repository`;

/** A file as it is at a ref, byte for byte: the one way the app reads one (its copy, its preview,
 *  an edit, the IDE). Refused, an `ApiError` as `api`'s, so a 4xx is not tried again. */
const rawFile = (pid: number, ref: string, path: string, signal?: AbortSignal) =>
  fetch(`/api/v1${base(pid)}/raw${qs({ ref, path })}`, { credentials: "same-origin", signal }).then((r) => {
    if (r.ok) return r;
    const said = i18next.t("file_failed", { status: r.status });
    throw new ApiError(r.status, "error", said); // not words: a code
  });

export const fetchers = {
  resolve: (pid: number, refAndPath: string) => api.get<S["RefResolved"]>(`${base(pid)}/resolve${qs({ path: refAndPath })}`),
  tree: (pid: number, commit: string, path: string) => api.get<S["TreeResponse"]>(`${base(pid)}/tree${qs({ ref: commit, path })}`),
  /** a folder's README, rendered (none: `null`) */
  readme: (pid: number, ref: string, path: string) => api.get<S["ReadmeResponse"] | null>(`${base(pid)}/readme${qs({ ref, path })}`),
  blob: (pid: number, ref: string, path: string) => api.get<S["BlobResponse"]>(`${base(pid)}/blob${qs({ ref, path })}`),
  /** a file's text (what a copy, a table, an edit take) */
  raw: (pid: number, ref: string, path: string) => rawFile(pid, ref, path).then((r) => r.text()),
  /** a file's bytes (a 3D model; the IDE's, which tells text itself) */
  rawBytes: (pid: number, ref: string, path: string, signal?: AbortSignal) => rawFile(pid, ref, path, signal).then((r) => r.arrayBuffer()),
  mr: (pid: number, iid: number) => api.get<S["MrDetail"]>(`/projects/${pid}/merge_requests/${iid}`),
  project: (id: number) => api.get<S["ProjectDetail"]>(`/projects/${id}`),
  pathResolve: (path: string) => api.get<S["Resolved"]>(`/resolve${qs({ path })}`),
  /** What is at an address, with what its page asks next: the project, and where the ref of its code ends
   *  (`code`, `main/src/lib.rs`). Kept as the page reads them. In one answer: each asked in its turn, they
   *  took three trips to the server before the page could ask for what it shows. */
  addressed: async (qc: QueryClient, path: string, code?: string) => {
    const { project, code: at, ...found } = await api.get<S["Resolved"]>(`/resolve${qs({ path, detail: true, code })}`);
    if (project) qc.setQueryData<S["ProjectDetail"]>(keys.project(found.id), project);
    if (at && code) qc.setQueryData<S["RefResolved"]>(keys.resolve(found.id, code), at);
    return found as S["Resolved"];
  },
  group: (id: number) => api.get<S["GroupDetail"]>(`/groups/${id}`),
  attention: (pid: number) => api.get<S["ProjectAttention"]>(`/projects/${pid}/attention`),
};

const STALE = 30_000;

/** What needs attention in a project, one request for the menu's notes and the Overview's For
 *  you: kept a minute, as the menu asks on every page of the project. */
export const attentionQuery = (pid: number) => ({ queryKey: keys.attention(pid), queryFn: () => fetchers.attention(pid), staleTime: 60_000 });

/** A file's text at a commit, one cache entry for all that read it there (its copy, its table):
 *  fetched once, and kept, as a commit's file does not change. A reader leaving does not stop
 *  the download: another may wait on it (a copy clicked while the table loads). */
export const rawQuery = (pid: number, commit: string, path: string) =>
  queryOptions({ queryKey: keys.raw(pid, commit, path), queryFn: () => fetchers.raw(pid, commit, path), staleTime: Infinity });

async function prefetchCode(qc: QueryClient, pid: number, kind: "tree" | "blob", refAndPath: string) {
  const res = await qc.fetchQuery({ queryKey: keys.resolve(pid, refAndPath), queryFn: () => fetchers.resolve(pid, refAndPath), staleTime: 5_000 });
  if (kind === "tree") {
    await qc.prefetchQuery({ queryKey: keys.tree(pid, res.commit, res.path), queryFn: () => fetchers.tree(pid, res.commit, res.path), staleTime: STALE });
  } else {
    await qc.prefetchQuery({ queryKey: keys.blob(pid, res.commit, res.path, res.ref), queryFn: () => fetchers.blob(pid, res.ref, res.path), staleTime: STALE });
  }
}

export type PrefetchTarget =
  | { kind: "tree" | "blob"; pid: number; refAndPath: string }
  | { kind: "mr"; pid: number; iid: number }
  | { kind: "project" | "group"; id: number; path: string }
  // home's page and the main menu's lists (the to-do count, recent projects, organizations)
  | { kind: "home" };

export function prefetch(qc: QueryClient, t: PrefetchTarget) {
  const run = () => {
    switch (t.kind) {
      case "tree":
      case "blob":
        return prefetchCode(qc, t.pid, t.kind, t.refAndPath);
      case "mr":
        return qc.prefetchQuery({ queryKey: keys.mr(t.pid, t.iid), queryFn: () => fetchers.mr(t.pid, t.iid), staleTime: STALE });
      case "project":
        return Promise.all([
          qc.prefetchQuery({ queryKey: keys.pathResolve(t.path), queryFn: () => fetchers.pathResolve(t.path), staleTime: STALE }),
          qc.prefetchQuery({ queryKey: keys.project(t.id), queryFn: () => fetchers.project(t.id), staleTime: STALE }),
        ]);
      case "group":
        return Promise.all([
          qc.prefetchQuery({ queryKey: keys.pathResolve(t.path), queryFn: () => fetchers.pathResolve(t.path), staleTime: STALE }),
          qc.prefetchQuery({ queryKey: keys.group(t.id), queryFn: () => fetchers.group(t.id), staleTime: STALE }),
        ]);
      case "home":
        return Promise.all([qc.prefetchQuery(workQuery), qc.prefetchQuery(myProjectsQuery("")), qc.prefetchQuery(myGroupsQuery), qc.prefetchQuery(myProjectStatesQuery)]);
    }
  };
  run()?.catch(() => {
    /* a failed prefetch is just a cache miss */
  });
}

/**
 * Handlers for a link: prefetch after the pointer rests ~80 ms (or on keyboard
 * focus), so navigation usually finds its data already loaded; and the code of its page, `to`.
 * Not once it is clicked: the page it leads to asks by itself.
 */
export function usePrefetch(target: PrefetchTarget | null, to?: string) {
  const qc = useQueryClient();
  const timer = useRef<number | null>(null);
  if (!target && !to) return {};
  const ask = () => {
    if (target) prefetch(qc, target);
    if (to) void pageCode.ask(to.split(/[?#]/)[0]);
  };
  const start = () => {
    if (timer.current) return;
    timer.current = window.setTimeout(ask, 80);
  };
  const cancel = () => {
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = null;
  };
  return { onMouseEnter: start, onMouseLeave: cancel, onMouseDown: cancel, onFocus: ask };
}
