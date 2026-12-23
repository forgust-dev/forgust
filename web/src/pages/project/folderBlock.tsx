import { keepPreviousData, queryOptions, useQuery } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { api, qs, type S } from "../../api/client";
import { Avatar, UserLink } from "../../components/ui";
import { useSession } from "../../session";
import { BlockName, BlockTile, madeIn, useUsualNames, withLogos } from "./blockMark";
import { blockTitle, blockTo, experts } from "./blocks";
import { BrokenBand } from "./broken";

// A folder beside the tree: the block of the Smart View it is, or lies in. What it is, what fails in
// it, who to ask, what it needs and what uses it: a line each, only what there is to say.

/** What a folder's card says, and the folder's path: it stays a moment while the next one's comes. */
export type About = S["FolderBlock"] & { path: string };

/** Asked with the folder (none at the top), its logos with it: the card comes in whole. */
const aboutFolder = (pid: number, path: string) =>
  queryOptions({
    queryKey: ["folder-block", pid, path],
    queryFn: async (): Promise<About> => ({ ...(await withLogos(api.get<S["FolderBlock"]>(`/projects/${pid}/repository/map/folder${qs({ path })}`), (about) => about.block)), path }),
    staleTime: 30_000,
  });
export const useAboutFolder = (pid: number, path: string) => useQuery({ ...aboutFolder(pid, path), enabled: path !== "", placeholderData: keepPreviousData });

/** Three people to ask, at most. */
const ASKED = 3;

export function FolderCard({ web, about }: { web: string; about: About & { block: S["MapBlock"] } }) {
  const { t } = useTranslation(["smartView", "blocks"]);
  const { user } = useSession();
  const { block: b, broken, path } = about;
  const what = b.description ?? madeIn(b);
  const to = (x: S["MapBlock"]) => blockTo(web, x.id);
  const ask = experts(b, 99)
    .filter((p) => !user || p.username?.toLowerCase() !== user.username.toLowerCase())
    .slice(0, ASKED);
  return (
    <section className="card folder-block" aria-label={blockTitle(b)}>
      <header>
        <BlockTile b={b} />
        <div>
          {!b.roots.some((r) => r.path === path) && <p>{t("part_of")}</p>}
          <h2>
            <Link to={to(b)} title={t("blocks:see")}>
              {blockTitle(b)}
            </Link>
          </h2>
          {what !== blockTitle(b) && <p>{what}</p>}
        </div>
      </header>
      {broken && <BrokenBand web={web} b={broken} />}
      <div className="folder-facts">
        {ask.length > 0 && (
          <div className="fact">
            <span className="fact-label">{t("ask")}</span>
            <div className="fact-value">
              {ask.map((p) => (
                <span className="folder-who" key={p.username ?? p.name}>
                  <Avatar name={p.name} username={p.username} />
                  {p.username ? <UserLink username={p.username}>{p.name}</UserLink> : p.name}
                </span>
              ))}
            </div>
          </div>
        )}
        <Near label={t("needs")} near={about.needs} to={to} />
        <Near label={t("used_by")} near={about.used_by} to={to} />
      </div>
    </section>
  );
}

function Near({ label, near, to }: { label: string; near: S["NearBlocks"]; to: (b: S["MapBlock"]) => string }) {
  const usual = useUsualNames(near.blocks);
  if (!near.blocks.length) return null;
  return (
    <div className="fact">
      <span className="fact-label">{label}</span>
      <div className="fact-value">
        {near.blocks.map((b) => (
          <BlockName key={b.id} b={b} name={usual(b)} to={to(b)} />
        ))}
        {near.more > 0 && <span className="tab-count">+{near.more}</span>}
      </div>
    </div>
  );
}
