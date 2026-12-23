import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { useQuery } from "@tanstack/react-query";
import { CalendarDays, Clock3, FolderGit2, Pencil } from "lucide-react";
import { api, type S } from "../api/client";
import { ago, inLocale, moment } from "../words";
import { Avatar, Empty, Q, Spinner } from "../components/ui";
import { UserContributions, useContributions } from "../components/Contributions";
import { ProjectRow } from "./Dashboard";
import { usePageTitle } from "../shell/title";


/** A person's facts, as a project's right column: how much, how lately, and where. */
function ProfileAbout({ p }: { p: S["Profile"] }) {
  const { t } = useTranslation("account");
  // the calendar's request
  const c = useContributions(p.username).data;
  const last = c?.activity[0];
  // where they were busy lately: pushes count their commits
  const places = new Map<string, number>();
  for (const a of c?.activity ?? []) places.set(a.project_path, (places.get(a.project_path) ?? 0) + (a.action === "pushed" ? a.count : 1));
  const busiest = [...places].sort((a, b) => b[1] - a[1]).slice(0, 5);
  return (
    <aside className="repo-about" aria-label={t("person.about", { name: p.name || p.username })}>
      <section className="side-card">
        <h2>{t("person.about_title")}</h2>
        {/* the year's contributions are the heatmap's caption: said once */}
        <ul>
          {last && (
            <li>
              <Clock3 size={15} />
              <span title={moment(last.at)}>{t("person.active", { when: ago(last.at) })}</span>
            </li>
          )}
          <li>
            <FolderGit2 size={15} />
            <span>{t("person.projects_count", { count: p.projects.length })}</span>
          </li>
        </ul>
      </section>
      {busiest.length > 0 && (
        <section className="side-card">
          <h2>{t("person.active_in")}</h2>
          <ul className="side-places">
            {busiest.map(([path, count]) => (
              <li key={path}>
                <Link className="grow ellipsis" to={`/${path}`}>
                  {path}
                </Link>
                <span className="faint mono small" title={t("person.recent", { count })}>
                  {count}
                </span>
              </li>
            ))}
          </ul>
        </section>
      )}
    </aside>
  );
}

/** A person's page at `/<username>`: who they are, what they did, their projects. */
export function UserProfilePage({ username }: { username: string }) {
  const { t } = useTranslation("account");
  const q = useQuery({ queryKey: ["profile", username], queryFn: () => api.get<S["Profile"]>(`/users/${encodeURIComponent(username)}`) });
  // the calendar and the About card's facts come with it: the page shows once, whole, and
  // nothing moves after (a failure there is said in its place)
  const contributions = useContributions(username);
  usePageTitle(q.data?.name ? `${q.data.name} (${q.data.username})` : username);
  return (
    <div className="page stack profile-page">
      <Q q={q}>
        {(p) =>
          contributions.isPending ? (
            <Spinner page />
          ) : (
          <>
            <header className="profile-head">
              <Avatar name={p.name || p.username} username={p.username} src={p.avatar_url ?? null} className="profile-avatar" />
              <div className="grow" style={{ minWidth: 0 }}>
                <h1>{p.name || p.username}</h1>
                <div className="muted profile-sub">
                  <span>@{p.username}</span>
                  <span className="profile-since">
                    <CalendarDays size={13} /> {t("person.since", { date: inLocale(new Date(p.member_since), { month: "long", year: "numeric" }) })}
                  </span>
                </div>
              </div>
              {p.is_you && (
                <Link className="btn" to="/profile">
                  <Pencil size={14} /> {t("person.edit")}
                </Link>
              )}
            </header>
            <div className="repo-layout">
              <div className="repo-main stack" style={{ gap: 28 }}>
                <UserContributions username={p.username} />
                <section className="stack" style={{ gap: 8 }} aria-label={t("person.projects")}>
                  <h2 className="section-title">
                    {t("person.projects")}
                    <span className="section-count"> {p.projects.length}</span>
                  </h2>
                  {p.projects.length === 0 ? (
                    <Empty>{p.is_you ? t("person.none_yours") : t("person.none", { name: p.name || p.username })}</Empty>
                  ) : (
                    <div className="list rows">
                      {p.projects.map((x) => (
                        <ProjectRow key={x.id} p={x} />
                      ))}
                    </div>
                  )}
                </section>
              </div>
              <ProfileAbout p={p} />
            </div>
          </>
          )
        }
      </Q>
    </div>
  );
}
