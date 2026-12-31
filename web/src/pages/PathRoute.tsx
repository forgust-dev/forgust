import { useEffect } from "react";
import { Navigate, useLocation, useNavigate } from "react-router-dom";
import { useQuery, useQueryClient, type QueryClient } from "../api/query";
import { fetchers, keys, prefetch } from "../prefetch";
import { ErrorBox, NotFound, readError, Spinner } from "../components/ui";
import { chunk } from "../lazy";
import { withWords } from "../i18n";
const group = chunk(withWords(["ci", "group", "project", "settings"], () => import("./Group")));
const project = chunk(withWords(["account", "code", "mergeRequests", "milestones", "overview", "project", "smartView"], () => import("./project/Project")));
const userProfile = chunk(withWords(["account"], () => import("./UserProfile")));
const GroupPage = group.page((m) => m.GroupPage);
const ProjectPage = project.page((m) => m.ProjectPage);
const UserProfilePage = userProfile.page((m) => m.UserProfilePage);
import { useSession } from "../session";
import { KeepNav } from "../shell/nav";
import { useForgetProject } from "../shell/recent";
import { ApiError, isRefusal } from "../api/client";

/**
 * A URL path decoded; a malformed escape (a `%` typed or pasted as is) is
 * kept as written rather than failing the page.
 */
export function decodePath(p: string): string {
  try {
    return decodeURIComponent(p);
  } catch {
    return p
      .split("/")
      .map((s) => {
        try {
          return decodeURIComponent(s);
        } catch {
          return s;
        }
      })
      .join("/");
  }
}

/** An address as its namespace's or project's path and what follows `/-/`. */
function splitPath(pathname: string): [base: string, rest: string] {
  const raw = decodePath(pathname).replace(/^\/+|\/+$/g, "");
  const [base, rest = ""] = raw.split(/\/-\/(.*)/s);
  return [base, rest];
}

/** The pages of a project whose address goes on with a ref and a path in it. */
const OF_CODE = /^(?:tree|blob|blame)\/(.+)$/;

/** Asks what is at an address: the same request ahead of its page and by it. */
const addressQuery = (qc: QueryClient, base: string, rest: string) => ({
  queryKey: keys.pathResolve(base),
  queryFn: () => fetchers.addressed(qc, base, OF_CODE.exec(rest)?.[1]),
});

/**
 * A full load of such an address, or a navigation on its way there: what is there is asked while the
 * session is (not once the page renders), then the project or the group itself, and the code of its page
 * and of the section opened. The page then renders whole, without waiting on each in turn.
 */
export async function pathCode(qc: QueryClient, pathname: string): Promise<void> {
  const [base, rest] = splitPath(pathname);
  if (!base) return;
  // the very request of the page (below), tried again as it would
  const ask = (path: string) => qc.fetchQuery(addressQuery(qc, path, rest));
  let found = await ask(base);
  // an old path: the page goes on to the new one, whose code is what is needed
  if (found.redirected) found = await ask(found.full_path);
  const { id, full_path: path } = found;
  if (found.kind === "project") {
    prefetch(qc, { kind: "project", id, path });
    await project.preload().then((m) => m.sectionCode(rest));
  } else if (found.kind === "user" && !rest) {
    await userProfile.preload();
  } else {
    prefetch(qc, { kind: "group", id, path });
    await group.preload().then((m) => m.sectionCode(rest));
  }
}

/**
 * GitLab-shaped URLs: `/<full/path>` and `/<full/path>/-/<rest>`. The path is
 * resolved through the API (which also reports old paths that moved).
 */
export function PathRoute() {
  const loc = useLocation();
  const nav = useNavigate();
  const { user } = useSession();
  const [base, rest] = splitPath(loc.pathname);
  const qc = useQueryClient();
  const q = useQuery({ ...addressQuery(qc, base, rest), enabled: !!base });

  // an address not found: a project there leaves your recent projects
  useForgetProject(user?.id, q.error instanceof ApiError && q.error.status === 404 ? base : null);

  useEffect(() => {
    if (q.data?.redirected) {
      nav(`/${q.data.full_path}${rest ? `/-/${rest}` : ""}${loc.search}`, { replace: true });
    }
  }, [q.data]);

  if (!base) return <NotFound />;
  // the sidebar keeps the menu it shows until the page's own context comes
  const loading = (
    <>
      <KeepNav />
      <Spinner page />
    </>
  );
  if (q.isLoading) return loading;
  const error = readError(q);
  if (isRefusal(error)) {
    if (!user) return <Navigate to={`/login?next=${encodeURIComponent(loc.pathname + loc.search)}`} replace />;
    return <NotFound />;
  }
  if (error) return <ErrorBox error={error} />;
  if (!q.data || q.data.redirected) return loading;
  if (q.data.kind === "project") return <ProjectPage key={`project-${q.data.id}`} id={q.data.id} fullPath={q.data.full_path} rest={rest} />;
  // a person's page is their profile; their namespace's settings stay below `/-/`
  if (q.data.kind === "user" && !rest) return <UserProfilePage key={`user-${q.data.id}`} username={q.data.full_path} />;
  return <GroupPage key={`group-${q.data.id}`} id={q.data.id} fullPath={q.data.full_path} rest={rest} />;
}
