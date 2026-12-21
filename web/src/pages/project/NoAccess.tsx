import { Fragment } from "react";
import { Link, useLocation } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { api, type S } from "../../api/client";
import { NotFound, UserLink } from "../../components/ui";
import { useSession } from "../../session";
import { usePageTitle } from "../../shell/title";

/** The roles a page of a project may need, lowest first. */
export type Role = "reporter" | "developer" | "maintainer" | "owner";

const LEVEL: Record<string, number> = { guest: 10, reporter: 20, developer: 30, maintainer: 40, owner: 50 };
const FOR: Record<Role, string> = {
  reporter: "Reporters and above",
  developer: "Developers and above",
  maintainer: "Maintainers and Owners",
  owner: "its Owners",
};
const named = (role: string) => role[0].toUpperCase() + role.slice(1);

/**
 * What someone sees at the address of a project's page their role does not show, the same on
 * every page: the role it needs and theirs, who can give it (by name: Maintainers give a role up to
 * their own), and the way back Home; signed out, the way in. When their role is not why (an
 * archived project's settings, a mirror's files), the page is not found.
 */
export function NoAccess({ p, needs }: { p: S["ProjectDetail"]; needs: Role }) {
  usePageTitle("Not for your role");
  const { user } = useSession();
  const loc = useLocation();
  const base = `/projects/${p.id}`;
  // the Members page's requests, for who can give the role
  const direct = useQuery({ queryKey: ["members", base], queryFn: () => api.get<S["MemberDto"][]>(`${base}/members`), enabled: !!user, retry: false });
  const inherited = useQuery({
    queryKey: ["members", base, "inherited"],
    queryFn: () => api.get<S["InheritedMemberDto"][]>(`${base}/members/inherited`),
    enabled: !!user,
    retry: false,
  });
  const mine = LEVEL[p.access_level] ?? 0;
  if (user && (mine >= LEVEL[needs] || (p.archived && needs === "maintainer"))) return <NotFound />;
  if (!user)
    return (
      <div className="empty">
        <h2>Sign in to see this page</h2>
        <p>
          This page of {p.name} is for {FOR[needs]}.
        </p>
        <p>
          <Link className="btn primary" to={`/login?next=${encodeURIComponent(loc.pathname + loc.search)}`}>
            Sign in
          </Link>
        </p>
      </div>
    );
  const giving = Math.max(LEVEL.maintainer, LEVEL[needs]);
  const givers = [...(direct.data ?? []), ...(inherited.data ?? [])]
    .filter((m) => m.user_type === "human" && m.user_id !== user.id && (LEVEL[m.access_level] ?? 0) >= giving)
    .sort((a, b) => (LEVEL[b.access_level] ?? 0) - (LEVEL[a.access_level] ?? 0));
  const shown = givers.slice(0, 3);
  return (
    <div className="empty">
      <h2>Your role does not show this page</h2>
      <p>
        You are {mine ? `a ${named(p.access_level)} of` : "not a member of"} {p.name}: this page is for {FOR[needs]}.
      </p>
      <p>
        {shown.length === 0 ? (
          <>
            {needs === "owner" ? "An Owner" : "A Maintainer"} of {p.name} can give you the {named(needs)} role.
          </>
        ) : (
          <>
            {shown.map((m, i) => (
              <Fragment key={m.user_id}>
                {i > 0 && (i === shown.length - 1 && givers.length === shown.length ? " or " : ", ")}
                <UserLink username={m.username}>{m.name || m.username}</UserLink>
              </Fragment>
            ))}
            {givers.length > shown.length && ` or another ${needs === "owner" ? "Owner" : "Maintainer"}`} can give you the {named(needs)} role.
          </>
        )}
      </p>
      <p>
        <Link to="/">Back to Home</Link>
      </p>
    </div>
  );
}
