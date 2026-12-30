/* The card at the top of an issue's side column: how far it got, then the steps from who is on it to production, down a
 * line, as its merge request's page has them. Nobody writes any of it: who has it, the merge request that closes it and
 * what was deployed say it. */
import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { refLink, type S } from "../../api/client";
import { useQueries, useQuery } from "../../api/query";
import { Ticked } from "../../components/labels";
import { PathStep } from "../../components/path";
import { EditPeopleButton, PeoplePicker } from "../../components/people";
import { readinessChecks, reasonSays } from "../../components/readiness";
import { StateMark, mrLook } from "../../components/states";
import { AuthorLink, Avatar, UserLink } from "../../components/ui";
import { useSession } from "../../session";
import { ago } from "../../words";
import { statusWord } from "./ci/Status";
import { BranchChip, IssueBranch, TakeIt } from "./issueNext";
import { mrStatusQuery } from "./mrQueries";
import type { Ctx } from "./Project";
import { Rest, Stops, reachHead, reachQuery, stopsOf } from "./reach";
import { NextStep, called, waitOf } from "./turns";

type Issue = S["IssueDetail"];

/** The open merge requests that close it whose turn is asked for: of more, the last updated. */
const ASKED = 3;
/** The faces shown. */
const FACES = 4;

type Goes = { mr?: S["RelatedMr"]; status?: S["MrStatus"] };

/** The merge request it goes by, and whose turn it is on that one: open, of several, one that is no draft, then one that
 *  waits for the viewer (`shown` in services/issue_turns.rs, as its list has it); closed, the last merged. */
export function useClosing(ctx: Ctx, i: Issue): Goes {
  const open = i.state === "opened";
  const going = open ? i.merge_requests.filter((m) => m.closes && m.state === "opened").slice(0, ASKED) : [];
  const status = useQueries({ queries: going.map((m) => mrStatusQuery(ctx, m.iid)) }).map((q) => q.data);
  if (!open) return { mr: i.merge_requests.find((m) => m.closes && m.state === "merged") };
  const [at] = going.map((_, k) => k).sort((a, b) => Number(going[a].draft) - Number(going[b].draft) || Number(!!status[b]?.turn?.yours) - Number(!!status[a]?.turn?.yours));
  return at === undefined ? {} : { mr: going[at], status: status[at] };
}

export function IssuePath({ ctx, i, goes: { mr, status }, onAssign }: { ctx: Ctx; i: Issue; goes: Goes; onAssign: (ids: number[]) => void }) {
  const { t } = useTranslation(["turns", "mergeRequests", "common"]);
  const { t: common } = useTranslation();
  const { user } = useSession();
  const open = i.state === "opened";
  const reach = useQuery({ ...reachQuery(ctx, { merge_request: mr?.iid ?? 0 }), enabled: !open && !!mr }).data;
  // the places its merge request got to, as that one's page has them
  const far = reach && stopsOf(common, ctx.web, reach, reach);
  // whom it is assigned to, else who wrote the merge request that closes it
  const people = i.assignees.length ? i.assignees : mr?.author ? [mr.author] : [];
  const turn = status?.turn;
  const [title, sub] = ((): [ReactNode, ReactNode?] => {
    if (!open) return !mr ? [t("row.closed", { when: ago(i.closed_at ?? i.updated_at) }), ctx.p.can_read_code && t("issue.no_mr")] : reach ? reachHead(common, reach) : [common("state.merged")];
    if (mr) return [t(mr.draft ? "board.in_progress" : "board.in_review"), turn && (turn.step === "draft" ? t("path.title.draft") : waitOf(turn).says)];
    return [t(people.length ? "board.in_progress" : "issue.not_started"), <Trans t={t} i18nKey="issue.opened" values={{ when: ago(i.created_at) }} components={{ who: <AuthorLink x={i} /> }} />];
  })();
  const mine = i.assignees.some((a) => a.id === user?.id);
  const branches = ctx.p.can_write_repository && mine;
  const edit = i.can_assign && (
    <PeoplePicker
      projectId={ctx.p.id}
      label={t("issue.assignees")}
      selected={i.assignees}
      onChange={onAssign}
      trigger={<EditPeopleButton title={t("issue.edit_assignees")}>{i.assignees.length ? undefined : common("actions.assign")}</EditPeopleButton>}
    />
  );
  return (
    <section className="mr-card path-card" aria-label={t("issue.title")}>
      <h2 className="mr-card-title">{title}</h2>
      {/* its line is there from the start: what it waits for comes a moment later */}
      {(sub || (open && mr)) && <p className="path-sub">{sub ?? " "}</p>}
      <ol className="path">
        {/* merged, and nobody here wrote it (imported): who had it is not told */}
        {(people.length > 0 || open || !mr) && (
          <PathStep
            // closed by hand, nothing says that it was done
            st={!open && !mr ? "free" : people.length ? "done" : "now"}
            current={open && !people.length}
            name={people.length ? <OnIt people={people} me={user?.id} tense={open ? "is" : "was"} /> : t(open ? "group.nobody" : "row.nobody")}
            aside={edit}
          >
            {open && !people.length && i.can_take && user && (
              <div className="path-acts">
                <TakeIt ctx={ctx} iid={i.iid} me={user.id} className="btn primary" />
              </div>
            )}
          </PathStep>
        )}
        {mr ? (
          <PathStep
            st={!open ? "done" : turn?.yours ? "now" : "run"}
            current={open}
            name={
              <Link to={`${ctx.web}/-/merge_requests/${mr.iid}`} className="related-mr">
                <StateMark look={mrLook(mr.state, mr.draft)} size={14} />
                <span className="ellipsis">{mr.title}</span>
                <span className="faint nowrap">!{mr.iid}</span>
              </Link>
            }
          >
            {open && (
              <div className="path-acts path-next">
                {turn?.yours && <NextStep ctx={ctx} m={mr} turn={turn} />}
                {status && <Stands s={status} but={sub} />}
              </div>
            )}
          </PathStep>
        ) : (
          open &&
          ctx.p.can_read_code && (
            <PathStep st={mine ? "now" : "todo"} current={mine} name={t("wait.no_mr")}>
              {(branches || i.branch) && (
                <div className="path-acts">
                  {branches && <IssueBranch ctx={ctx} i={i} />}
                  {i.branch && (!branches || i.branch.ahead) && <BranchChip ctx={ctx} name={i.branch.name} />}
                </div>
              )}
            </PathStep>
          )
        )}
        {far && <Stops web={ctx.web} of={far.line} />}
        {open && ctx.p.can_read_code && ctx.p.default_branch && (
          <>
            <Ahead name={<Link to={refLink(ctx.web, "commits", ctx.p.default_branch)} className="path-name">{ctx.p.default_branch}</Link>} />
            {i.until && <Ahead name={t(i.until === "production" ? "common:reach.production" : "common:reach.next_release")} />}
          </>
        )}
      </ol>
      {far && <Rest web={ctx.web} of={far.others} />}
    </section>
  );
}

/** Where it has still to get to. */
function Ahead({ name }: { name: ReactNode }) {
  const { t } = useTranslation();
  return <PathStep st="todo" name={name} aside={<span className="reach-when">{t("reach.not_yet")}</span>} />;
}

/** Who has it, once it is closed who had it: their faces, then in a sentence, the viewer first. */
function OnIt({ people, me, tense }: { people: S["UserBrief"][]; me?: number; tense: "is" | "was" }) {
  const { t } = useTranslation("turns");
  const others = people.filter((p) => p.id !== me);
  const [one] = people;
  const says = () => {
    if (others.length < people.length)
      return others.length > 1 ? t(`issue.${tense}.you_and_others`, { count: others.length }) : others.length ? t(`issue.${tense}.you_and`, { who: called(others) }) : t(`issue.${tense}.you`);
    if (people.length > 1) return t(`issue.${tense}.several`, { who: called(people) });
    return <Trans t={t} i18nKey={`issue.${tense}.one`} values={{ who: one.name || one.username }} components={{ a: <UserLink username={one.username} className="path-name" /> }} />;
  };
  return (
    <span className="path-who">
      <span className="avatars overlap">
        {people.slice(0, FACES).map((p) => (
          <UserLink key={p.id} username={p.username}>
            <Avatar name={p.name || p.username} username={p.username} title={p.name || p.username} />
          </UserLink>
        ))}
      </span>
      <span>{says()}</span>
    </span>
  );
}

/** How the merge request stands, a fact for each step that is not as it should be, after its pipeline; `but` for what is
 *  said already. */
function Stands({ s, but }: { s: S["MrStatus"]; but?: ReactNode }) {
  const { t } = useTranslation(["turns", "mergeRequests"]);
  const short = s.approval_rules.filter((r) => !r.satisfied);
  const facts = readinessChecks(s).map((c): string | undefined => {
    const fine = c.tone === "ok" || c.tone === "none";
    switch (c.kind) {
      case "pipeline":
        return s.pipeline_status ? t("issue.pipeline", { status: statusWord(s.pipeline_status) }) : t("wait.no_pipeline");
      case "threads":
        return fine ? undefined : t("wait.threads", { count: s.unresolved_threads });
      case "conflicts":
        return fine ? undefined : t("wait.conflicts");
      case "review":
        // two rules may be satisfied by one approval: how many are left cannot be told
        return short.length === 1 ? t("wait.approvals", { count: short[0].required - short[0].given }) : short.length ? t("wait.more_approvals") : undefined;
      default:
        return c.reason && c.reason.kind !== "draft" ? reasonSays(c.reason) : undefined;
    }
  });
  return (
    <span className="row-meta">
      {facts.map(
        (f) =>
          f &&
          f !== but && (
            <span key={f}>
              <Ticked text={f} />
            </span>
          ),
      )}
    </span>
  );
}
