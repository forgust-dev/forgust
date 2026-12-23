import { Fragment } from "react";
import { Trans, useTranslation } from "react-i18next";
import { Link, useLocation } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { api, type S } from "../../api/client";
import { NotFound, UserLink } from "../../components/ui";
import { useSession } from "../../session";
import { usePageTitle } from "../../shell/title";

/** The roles a page of a project may need, lowest first. */
export type Role = "reporter" | "developer" | "maintainer" | "owner";

const LEVEL: Record<string, number> = { guest: 10, reporter: 20, developer: 30, maintainer: 40, owner: 50 };
const named = (role: string) => role[0].toUpperCase() + role.slice(1);

/**
 * What someone sees at the address of a project's page their role does not show, the same on
 * every page: the role it needs and theirs, who can give it (by name: Maintainers give a role up to
 * their own), and the way back Home; signed out, the way in. When their role is not why (an
 * archived project's settings, a mirror's files), the page is not found.
 */
export function NoAccess({ p, needs }: { p: S["ProjectDetail"]; needs: Role }) {
  const { t } = useTranslation(["project", "common", "nav"]);
  usePageTitle(t("no_access.title"));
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
        <h2>{t("no_access.sign_in")}</h2>
        <p>{t(`no_access.page_for.${needs}`, { name: p.name })}</p>
        <p>
          <Link className="btn primary" to={`/login?next=${encodeURIComponent(loc.pathname + loc.search)}`}>
            {t("nav:sign_in")}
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
      <h2>{t("no_access.heading")}</h2>
      <p>{mine ? t(`no_access.member.${needs}`, { role: named(p.access_level), name: p.name }) : t(`no_access.stranger.${needs}`, { name: p.name })}</p>
      <p>
        {shown.length === 0 ? (
          t(needs === "owner" ? "no_access.an_owner" : "no_access.a_maintainer", { name: p.name, role: named(needs) })
        ) : (
          <Trans
            t={t}
            i18nKey={givers.length === shown.length ? "no_access.these" : needs === "owner" ? "no_access.these_or_owner" : "no_access.these_or_maintainer"}
            values={{ role: named(needs) }}
            components={{
              people: (
                <>
                  {shown.map((m, i) => (
                    <Fragment key={m.user_id}>
                      {i > 0 && (i === shown.length - 1 && givers.length === shown.length ? ` ${t("no_access.or")} ` : ", ")}
                      <UserLink username={m.username}>{m.name || m.username}</UserLink>
                    </Fragment>
                  ))}
                </>
              ),
            }}
          />
        )}
      </p>
      <p>
        <Link to="/">{t("common:back_to_home")}</Link>
      </p>
    </div>
  );
}
