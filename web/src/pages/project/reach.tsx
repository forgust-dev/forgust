/* How far a change got, once it is merged: down the card of its merge request, a stop for each place, and in a sentence
 * where there is one thing to say of it (a commit's facts, an issue under the one that closes it). What the default
 * branch does not have (a backport) says where it is, never where it is not yet: the server leaves that out. */
import type { ReactNode } from "react";
import { Trans, useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { Globe, Rocket } from "lucide-react";
import { api, enc, qs, refLink, type S } from "../../api/client";
import { queryOptions, useQuery } from "../../api/query";
import type { Tone } from "../../components/ui";
import { clock, dayName, dayTime, listed, moment } from "../../words";
import { andList } from "./mapWords";
import type { Ctx } from "./Project";

type Far = S["GraphReach"];
type Place = S["ReachEnvironment"];

/** The environments a commit is on: the first ones, and how many more. */
export function Environments({ web, of = [], most = 1 }: { web: string; of?: S["GraphEnvironment"][]; most?: number }) {
  return (
    <>
      {of.slice(0, most).map((e) => (
        <Link key={e.id} className="pill flow-env" to={`${web}/-/environments/${e.id}`} title={`${e.name} · ${moment(e.deployed_at)}`}>
          <Globe size={12} aria-hidden /> <span className="ellipsis">{e.name}</span>
        </Link>
      ))}
      <Others of={of.slice(most).map((e) => e.name)} />
    </>
  );
}

/** How many more there are, their names in its tip. */
export const Others = ({ of }: { of: string[] }) =>
  of.length > 0 && (
    <span className="more-count" title={listed(of)}>
      +{of.length}
    </span>
  );

export const reachQuery = (ctx: Ctx, of: { commit: string } | { merge_request: number }) =>
  queryOptions({ queryKey: ["reach", ctx.p.id, of], queryFn: () => api.get<Far | null>(`${ctx.base}/graph/reach${qs(of)}`), enabled: ctx.p.can_read_code });

/** Whether it has somewhere to get to, past the branch that took it. */
export const goesOn = (r: Far, into: string) => into !== r.branch || r.releases || r.environments.length > 0;

const inProduction = (e: Place) => e.tier === "production";
const hasProduction = (r: Far) => r.environments.some(inProduction);

/** Why it is not somewhere, in the tone of that. */
type Not = { says: string; tone?: Tone };

/** The deployment that would bring it there. */
export const NEXT = {
  to_start: { says: "reach.to_start", tone: "warn" },
  queued: { says: "reach.queued", tone: undefined },
  running: { says: "reach.deploying", tone: "info" },
  failed: { says: "reach.failed", tone: "danger" },
} as const satisfies Record<S["ReachNext"], { says: string; tone?: Tone }>;

/** The environments a line has room for. */
const MOST = 4;
/** On the way to production. */
const WAY = ["other", "development", "testing", "staging", "production"];
const rank = (e: Place) => WAY.indexOf(e.tier);

/** Those a line tells: where it is, and where it has still to get to, closer to production than it is; of more
 *  than it has room for, production and staging, or the closest to them that has it. Then the others. */
export function placesOf({ environments: all }: Far): [Place[], Place[]] {
  const got = Math.max(-1, ...all.filter((e) => e.here).map(rank));
  const told = all.filter((e) => e.here || inProduction(e) || rank(e) > got);
  // the server's order: production first, then the closest to it
  const closest = told.find((e) => e.here) ?? told[0];
  const main = told.length > MOST ? told.filter((e) => e === closest || rank(e) >= WAY.indexOf("staging")) : told;
  const shown = main.length > MOST ? [closest, ...main.filter((e) => e !== closest).slice(0, MOST - 1)] : main;
  return [shown, all.filter((e) => !shown.includes(e))];
}

/** The branch it was merged into, then each place it got to and when; dashed, where it is not yet, or no longer,
 *  and what became of the deployment that would bring it. */
export function ReachLine({ web, reach: r, into }: { web: string; reach: Far; into: { branch: string; commit?: string | null; at?: string | null } }) {
  const { t } = useTranslation();
  const [places, others] = placesOf(r);
  const there = (of: Place[]) => of.filter((e) => e.here).map((e) => ({ at: e.since, stop: <Stop key={e.id} to={`${web}/-/environments/${e.id}`} name={e.name} at={e.since} /> }));
  const whyNot = ({ next, until }: Place): Not => {
    if (next) return { says: t(NEXT[next].says), tone: NEXT[next].tone };
    return until ? { says: t("reach.rolled_back", { when: dayTime(Date.parse(until)) }), tone: "warn" } : { says: t("reach.not_yet") };
  };
  const left = (of: Place[]) =>
    of
      .filter((e) => !e.here)
      .sort((a, b) => rank(a) - rank(b))
      .map((e) => <Stop key={e.id} to={`${web}/-/environments/${e.id}`} name={e.name} not={whyNot(e)} />);
  const too = others.filter((e) => e.here).length;
  // no date: longer ago than anything that is known
  const inOrder = (of: { at?: string | null; stop: ReactNode }[]) => of.sort((a, b) => (a.at ?? "").localeCompare(b.at ?? "")).map((s) => s.stop);
  const release = r.release && { at: r.release.released_at, stop: <Stop key="release" to={`${web}/-/releases/${enc(r.release.tag)}`} name={r.release.tag} title={r.release.name} tag at={r.release.released_at} /> };
  return (
    <>
      <ol className="reach">
        <Branch web={web} {...into} />
        {into.branch !== r.branch && r.commit && <Branch web={web} {...r} />}
        {inOrder([...(release ? [release] : []), ...there(places)])}
        {left(places)}
        {r.releases && !r.release && !hasProduction(r) && <Stop to={`${web}/-/releases`} name={t("reach.next_release")} not={{ says: t("reach.not_yet") }} />}
      </ol>
      {others.length > 0 && (
        <details className="reach-others">
          <summary>
            {t("reach.more", { count: others.length })}
            <span className="reach-when">{too === 0 ? t("reach.not_yet") : t(too === others.length ? "reach.in_all" : "reach.in_some", { count: too })}</span>
          </summary>
          <ol className="reach">
            {inOrder(there(others))}
            {left(others)}
          </ol>
        </details>
      )}
    </>
  );
}

function Branch({ web, branch, commit, at }: { web: string; branch: string; commit?: string | null; at?: string | null }) {
  return (
    <Stop to={refLink(web, "commits", branch)} name={branch} at={at}>
      {commit && (
        <Link to={`${web}/-/commit/${commit}`} className="sha">
          {commit.slice(0, 8)}
        </Link>
      )}
    </Stop>
  );
}

function Stop({ to, name, title = name, tag, at, not, children }: { to: string; name: string; title?: string; tag?: boolean; at?: string | null; not?: Not; children?: ReactNode }) {
  return (
    <li className={not && (not.tone ? `not tone-${not.tone}` : "not")}>
      <Link to={to} className={tag ? "ref-chip" : "ellipsis"} title={title}>
        {name}
      </Link>
      {children}
      {/* what goes on there is seen, and started, on its page */}
      {not &&
        (not.tone ? (
          <Link to={to} className="reach-when">
            {not.says}
          </Link>
        ) : (
          <span className="reach-when">{not.says}</span>
        ))}
      {at && (
        <time className="reach-when" dateTime={at} title={moment(at)}>
          {dayName(Date.parse(at))} <span>{clock(at)}</span>
        </time>
      )}
    </li>
  );
}

/** The one thing to say of it: whether it is in production, else where it comes closest; of a project without
 *  production, whether it is released, else where it is deployed. */
export function ReachSaid({ web, reach: r }: { web: string; reach: Far }) {
  const { t } = useTranslation();
  const goal = r.environments.filter((e) => e.tier === r.environments[0].tier);
  const names = (of: Place[]) => {
    // all of production, wherever it runs, goes by that word
    if (r.commit && hasProduction(r) && of.length > 1 && of.length === goal.length) return <Link to={`${web}/-/environments`}>{t("reach.production")}</Link>;
    const link = (e: Place) => (
      <Link key={e.id} to={`${web}/-/environments/${e.id}`}>
        {e.name}
      </Link>
    );
    return <>{andList(of.length > 3 ? [...of.slice(0, 2).map(link), t("reach.more", { count: of.length - 2 })] : of.map(link))}</>;
  };
  /** The last of several moments, when all are known. */
  const last = (of: (string | null | undefined)[]) => (of.length > 0 && of.every(Boolean) ? dayTime(Math.max(...of.map((at) => Date.parse(at!)))) : undefined);
  let says: ReactNode;
  if (r.releases && !hasProduction(r)) {
    says = r.release ? <Trans t={t} i18nKey="reach.released" components={{ release: <Link to={`${web}/-/releases/${enc(r.release.tag)}`} /> }} values={{ tag: r.release.tag }} /> : t("reach.not_released");
  } else if (goal.length > 0) {
    const there = goal.filter((e) => e.here);
    const left = goal.filter((e) => !e.here);
    const near = there.length > 0 ? there : r.environments.filter((e) => e.here).slice(0, 1);
    const since = last(there.map((e) => e.since));
    const until = last(left.map((e) => e.until));
    const all = since ? "reach.in_since" : "reach.in";
    const some = there.length > 0 && left.length > 1 ? "reach.in_not_others" : until ? "reach.in_no_longer" : "reach.in_not_yet";
    const none = until ? "reach.no_longer" : "reach.nowhere_yet";
    says = <Trans t={t} i18nKey={left.length === 0 ? all : near.length > 0 ? some : none} values={{ when: left.length === 0 ? since : until }} components={{ names: names(near), left: names(left) }} />;
  }
  if (!says) return null;
  return (
    <span className="reach-says">
      <Rocket size={15} aria-hidden />
      <span>{says}</span>
    </span>
  );
}

/** The same, of a commit or a merge request: nothing until it is merged, or runs somewhere. */
export function ReachOf({ ctx, of }: { ctx: Ctx; of: Parameters<typeof reachQuery>[1] }) {
  const reach = useQuery(reachQuery(ctx, of)).data;
  return reach ? <ReachSaid web={ctx.web} reach={reach} /> : null;
}
