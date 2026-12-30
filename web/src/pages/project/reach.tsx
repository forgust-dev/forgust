/* How far a change got, once it is merged: down the card of its merge request and of the issue it closed, a stop for each
 * place, and in a sentence where there is one thing to say of it (a commit's facts, a merge request that names an issue).
 * What the default branch does not have (a backport) says where it is, never where it is not yet: the server leaves that
 * out. */
import type { ReactNode } from "react";
import type { TFunction } from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { Globe, Rocket } from "lucide-react";
import { api, enc, qs, refLink, type S } from "../../api/client";
import { queryOptions, useQuery } from "../../api/query";
import { PathStep } from "../../components/path";
import type { Tone } from "../../components/ui";
import { clock, dayName, dayTime, listed, moment } from "../../words";
import { andList, andSome } from "./mapWords";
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

/** Why it is not somewhere, in the tone of that; `soon`: on its way there. */
type Not = { says: string; tone?: Tone; soon?: boolean };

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

/** A place it got to (`at`, when that is known), or where it is not. */
type StopAt = { key: string | number; to: string; name: string; title?: string; tag?: boolean; commit?: string | null; at?: string | null; not?: Not };
/** What it was merged into. */
type Into = { branch: string; commit?: string | null; at?: string | null };

/** The branch it was merged into, then each place it got to, in that order, then where it is not yet, or no longer, and
 *  what became of the deployment that would bring it; `others`: the environments a line has no room for. */
export function stopsOf(t: TFunction, web: string, r: Far, into: Into): { line: StopAt[]; others: StopAt[] } {
  const [places, rest] = placesOf(r);
  const branch = ({ branch: name, commit, at }: Into): StopAt => ({ key: `branch ${name}`, to: refLink(web, "commits", name), name, commit, at });
  const env = (e: Place): StopAt => ({ key: e.id, to: `${web}/-/environments/${e.id}`, name: e.name });
  const whyNot = ({ next, until }: Place): Not => {
    if (next) return { says: t(NEXT[next].says), tone: NEXT[next].tone, soon: next !== "failed" };
    return until ? { says: t("reach.rolled_back", { when: dayTime(Date.parse(until)) }), tone: "warn" } : { says: t("reach.not_yet") };
  };
  const there = (of: Place[]) => of.filter((e) => e.here).map((e) => ({ ...env(e), at: e.since }));
  const left = (of: Place[]) =>
    of
      .filter((e) => !e.here)
      .sort((a, b) => rank(a) - rank(b))
      .map((e) => ({ ...env(e), not: whyNot(e) }));
  // no date: longer ago than anything that is known
  const inOrder = (of: StopAt[]) => of.sort((a, b) => (a.at ?? "").localeCompare(b.at ?? ""));
  const release: StopAt[] = r.release ? [{ key: "release", to: `${web}/-/releases/${enc(r.release.tag)}`, name: r.release.tag, title: r.release.name, tag: true, at: r.release.released_at }] : [];
  const next: StopAt[] = r.releases && !r.release && !hasProduction(r) ? [{ key: "release", to: `${web}/-/releases`, name: t("reach.next_release"), not: { says: t("reach.not_yet") } }] : [];
  return {
    line: [branch(into), ...(into.branch !== r.branch && r.commit ? [branch(r)] : []), ...inOrder([...release, ...there(places)]), ...left(places), ...next],
    others: [...inOrder(there(rest)), ...left(rest)],
  };
}

/** The places, a step each, down the card of what was merged. */
export function ReachLine({ web, reach, into }: { web: string; reach: Far; into: Into }) {
  const { t } = useTranslation();
  const { line, others } = stopsOf(t, web, reach, into);
  return (
    <>
      <ol className="path">
        <Stops web={web} of={line} />
      </ol>
      <Rest web={web} of={others} />
    </>
  );
}

/** Each place it got to is done; where it is on its way to is waited for, a deployment that failed is in the way. */
export const Stops = ({ web, of }: { web: string; of: StopAt[] }) =>
  of.map((s) => (
    <PathStep
      key={s.key}
      st={!s.not ? "done" : s.not.soon ? "run" : s.not.tone === "danger" ? "bad" : "todo"}
      name={
        <span className="reach-name">
          <Link to={s.to} className={s.tag ? "ref-chip" : "path-name"} title={s.title}>
            {s.name}
          </Link>
          {s.commit && (
            <Link to={`${web}/-/commit/${s.commit}`} className="sha">
              {s.commit.slice(0, 8)}
            </Link>
          )}
        </span>
      }
      aside={<When of={s} />}
    />
  ));

/** What ends a stop's line: when it got there, or why it is not there. */
function When({ of: { to, at, not } }: { of: StopAt }) {
  if (not)
    // what goes on there is seen, and started, on its page
    return not.tone ? (
      <Link to={to} className={`reach-when tone-${not.tone}`}>
        {not.says}
      </Link>
    ) : (
      <span className="reach-when">{not.says}</span>
    );
  if (!at) return null;
  return (
    <time className="reach-when" dateTime={at} title={moment(at)}>
      {dayName(Date.parse(at))} <span>{clock(at)}</span>
    </time>
  );
}

/** The environments a line leaves out, in a fold under it. */
export function Rest({ web, of }: { web: string; of: StopAt[] }) {
  const { t } = useTranslation();
  if (!of.length) return null;
  const too = of.filter((s) => !s.not).length;
  return (
    <details className="reach-others">
      <summary>
        {t("reach.more", { count: of.length })}
        <span className="reach-when">{too === 0 ? t("reach.not_yet") : t(too === of.length ? "reach.in_all" : "reach.in_some", { count: too })}</span>
      </summary>
      <ol className="path">
        <Stops web={web} of={of} />
      </ol>
    </details>
  );
}

/** Production, else the environments closest to it: those that have it and those that do not, and the closest one that
 *  has it; since when it is in all of them, and until when it was in the others, when that is known. */
function goalOf(r: Far) {
  const goal = r.environments.filter((e) => e.tier === r.environments[0].tier);
  const there = goal.filter((e) => e.here);
  const left = goal.filter((e) => !e.here);
  /** The last of several moments, when all are known. */
  const last = (of: (string | null | undefined)[]) => (of.length > 0 && of.every(Boolean) ? dayTime(Math.max(...of.map((at) => Date.parse(at!)))) : undefined);
  return {
    there,
    left,
    near: there.length > 0 ? there : r.environments.filter((e) => e.here).slice(0, 1),
    // all of production, wherever it runs, goes by that word
    all: (of: Place[]) => !!r.commit && hasProduction(r) && of.length > 1 && of.length === goal.length,
    since: last(there.map((e) => e.since)),
    until: last(left.map((e) => e.until)),
  };
}

/** Whether it is released, rather than deployed: a project without a production says that. */
const byRelease = (r: Far) => r.releases && !hasProduction(r);

/** In two parts, an issue's card: where it is, then where it is not yet, or since when. */
export function reachHead(t: TFunction, r: Far): [ReactNode, ReactNode?] {
  const merged = t("reach.merged_into", { branch: r.branch });
  if (byRelease(r)) return r.release ? [<Trans t={t} i18nKey="reach.released" components={{ release: <span /> }} values={{ tag: r.release.tag }} />] : [merged, t("reach.not_released")];
  if (!r.environments.length) return [merged];
  const { there, left, near, all, since, until } = goalOf(r);
  const names = (of: Place[]) => <>{all(of) ? t("reach.production") : andSome(of.map((e) => e.name), 3)}</>;
  if (!left.length) return [<Trans t={t} i18nKey="reach.in" components={{ names: names(there) }} />, since && t("reach.since", { when: since })];
  const not = until ? <Trans t={t} i18nKey="reach.no_longer" values={{ when: until }} components={{ left: names(left) }} /> : <Trans t={t} i18nKey="reach.nowhere_yet" components={{ left: names(left) }} />;
  return near.length ? [<Trans t={t} i18nKey="reach.in" components={{ names: names(near) }} />, there.length > 0 && left.length > 1 ? t("reach.not_others") : not] : [merged, not];
}

/** The one thing to say of it: whether it is in production, else where it comes closest; of a project without
 *  production, whether it is released, else where it is deployed. */
export function ReachSaid({ web, reach: r }: { web: string; reach: Far }) {
  const { t } = useTranslation();
  const { there, left, near, all, since, until } = goalOf(r);
  const names = (of: Place[]) => {
    if (all(of)) return <Link to={`${web}/-/environments`}>{t("reach.production")}</Link>;
    const link = (e: Place) => (
      <Link key={e.id} to={`${web}/-/environments/${e.id}`}>
        {e.name}
      </Link>
    );
    return <>{andList(of.length > 3 ? [...of.slice(0, 2).map(link), t("reach.more", { count: of.length - 2 })] : of.map(link))}</>;
  };
  let says: ReactNode;
  if (byRelease(r)) {
    says = r.release ? <Trans t={t} i18nKey="reach.released" components={{ release: <Link to={`${web}/-/releases/${enc(r.release.tag)}`} /> }} values={{ tag: r.release.tag }} /> : t("reach.not_released");
  } else if (r.environments.length > 0) {
    const everywhere = since ? "reach.in_since" : "reach.in";
    const some = there.length > 0 && left.length > 1 ? "reach.in_not_others" : until ? "reach.in_no_longer" : "reach.in_not_yet";
    const none = until ? "reach.no_longer" : "reach.nowhere_yet";
    says = <Trans t={t} i18nKey={left.length === 0 ? everywhere : near.length > 0 ? some : none} values={{ when: left.length === 0 ? since : until }} components={{ names: names(near), left: names(left) }} />;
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
