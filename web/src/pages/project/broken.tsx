import { Fragment } from "react";
import { queryOptions } from "@tanstack/react-query";
import i18next from "i18next";
import { CircleX } from "lucide-react";
import { Link } from "react-router-dom";
import { api, plural, qs, type S } from "../../api/client";
import { Avatar, UserLink } from "../../components/ui";
import { useSession } from "../../session";
import { BlockTile, withLogos } from "./blockMark";
import { blockTitle, blockTo, firstName } from "./blocks";

// The parts of a project that are broken now, said in the same words on the map, a pipeline's page
// and Home. Which they are is the server's to say (`api/broken.rs`), by one rule.

export type Broken = S["BrokenBlock"];

const read = (path: string) => withLogos(api.get<S["BrokenBlocks"]>(path), (found) => found.blocks.length);

/** Those of the default branch. */
export const brokenNow = (pid: number) => queryOptions({ queryKey: ["map-broken", pid], queryFn: () => read(`/projects/${pid}/repository/map/broken`), staleTime: 30_000 });

/** Those a pipeline broke: asked for beside it, to come in with it. */
export const brokenBy = (pid: number, iid: number) =>
  queryOptions({ queryKey: ["pipeline-broken", pid, iid], queryFn: () => read(`/projects/${pid}/pipelines/${iid}/broken_blocks`) });

/** Those you know, over your projects. */
export const yourBroken = queryOptions({ queryKey: ["your-broken"], queryFn: () => withLogos(api.get<S["YourBrokenBlock"][]>("/user/broken_blocks"), (found) => found.length) });

/** What is wrong with one, in a few words: its tests that fail, else its job. */
export const whatFails = (b: Broken) => (b.tests ? `${plural(b.tests, "test")} ${b.tests === 1 ? "fails" : "fail"}` : `${b.job} failed`);

/** The same away from its project's pages: with the pipeline that tells it. */
export const whatFailed = (b: Broken) =>
  b.tests ? i18next.t("home:waiting.tests_failed", { count: b.tests, pipeline: b.pipeline_iid }) : i18next.t("home:waiting.job_failed", { job: b.job, pipeline: b.pipeline_iid });

/** Where to read why: the tests with what they say, else the job's log. */
export const whyFailed = (web: string, b: Broken) => `${web}/-/${b.tests ? `pipelines/${b.pipeline_iid}` : `jobs/${b.job_id}`}`;

/** The first of its failing tests by name, and how many more; nothing when none is named. */
function Tests({ b }: { b: Broken }) {
  if (!b.first.length) return null;
  const more = b.tests - b.first.length;
  return (
    <>
      {b.first.map((name, i) => (
        <Fragment key={name}>
          {i > 0 && ", "}
          <code>{name}</code>
        </Fragment>
      ))}
      {more > 0 && ` and ${more.toLocaleString()} more`}
    </>
  );
}

/** An issue to them that says what fails: theirs to send, or to complete. */
function askTo(web: string, b: Broken, who: S["UserBrief"]) {
  const name = blockTitle(b.block);
  const job = `[${b.job}](${window.location.origin}${web}/-/jobs/${b.job_id})`;
  const more = b.tests - b.first.length;
  const tests = [...b.first.map((t) => `- \`${t.replace(/`/g, "'")}\``), ...(b.first.length && more > 0 ? [`- and ${more} more`] : [])];
  const description = `@${who.username}, can you have a look? ${b.tests ? `${plural(b.tests, "test")} of **${name}** ${b.tests === 1 ? "fails" : "fail"} in ${job}` : `The job ${job} of **${name}** failed`}${tests.length ? `:\n\n${tests.join("\n")}` : "."}`;
  return `${web}/-/issues/new${qs({
    title: `${name} is broken`,
    // text written into a field: plain spaces (plural joins a number and its word with a no-break one, for the page)
    description: description.replace(/\u00a0/g, " "),
  })}`;
}

/** Who to ask about it: their face, and an issue to them (signed out, their name). */
export function Ask({ web, b, who }: { web: string; b: Broken; who: S["UserBrief"] }) {
  const { user } = useSession();
  return (
    <span className="broken-ask">
      <Avatar name={who.name || who.username} username={who.username} />
      {user ? (
        <Link className="btn wrap" to={askTo(web, b, who)} title={`Open an issue for ${who.name || who.username} (@${who.username})`}>
          Ask {firstName(who.name || who.username)}
        </Link>
      ) : (
        <UserLink username={who.username}>{who.name || who.username}</UserLink>
      )}
    </span>
  );
}

/** The parts a pipeline broke, a line each: what fails, and who to ask. `web`: the project's
 *  address; `mr`: the merge request it ran for, whose map they are on. */
export function BrokenCard({ web, broken, mr }: { web: string; broken?: S["BrokenBlocks"]; mr?: number }) {
  if (!broken?.blocks.length) return null;
  return (
    <section className="card broken-card" aria-label="What is broken">
      {broken.blocks.map((b) => (
        <div className="broken-row" key={b.block.id}>
          <BlockTile b={b.block} />
          <div className="broken-words">
            <h2>
              <Link to={blockTo(web, b.block.id, mr)} title="See it in the Smart View">
                {blockTitle(b.block)}
              </Link>{" "}
              <span className="danger-text">is broken</span>
            </h2>
            <p>
              {b.tests ? (
                <>
                  {whatFails(b)}
                  {b.first.length > 0 && ": "}
                  <Tests b={b} />
                </>
              ) : (
                <>
                  Its job <Link to={`${web}/-/jobs/${b.job_id}`}>{b.job}</Link> failed
                </>
              )}
            </p>
          </div>
          {b.ask && <Ask web={web} b={b} who={b.ask} />}
        </div>
      ))}
      {broken.more > 0 && <p className="broken-more">And {plural(broken.more, "more part")}.</p>}
    </section>
  );
}

/** What is wrong with the part a card is about: a band across it. */
export function BrokenBand({ web, b }: { web: string; b: Broken }) {
  return (
    <div className="broken-band">
      <CircleX size={16} aria-hidden />
      <p>
        <strong>{whatFails(b)}</strong> <Tests b={b} />
      </p>
      <Link to={`${web}/-/jobs/${b.job_id}`}>See the job</Link>
    </div>
  );
}
