/* The one card of a merge request's page, at the top of its side column: whose turn it is, then the steps to its merge, down
 * a line. A step done takes a line; the one it waits for is open, with its buttons. It never changes place, and once merged
 * it says how far the change got. */
import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { CheckCircle2, CircleAlert, Pencil, RotateCcw, UserPlus } from "lucide-react";
import { api, ApiError, qs, refLink, type S } from "../../api/client";
import { useQuery } from "../../api/query";
import { Popover, Segmented, Switch } from "../../components/controls";
import { Ring } from "../../components/decide";
import { Ticked } from "../../components/labels";
import { PathStep, StepIcon, type StepState } from "../../components/path";
import { EditPeopleButton, PeoplePicker } from "../../components/people";
import { isReady, mergeRule, readinessChecks, readinessScore, reasonSays, trainBlockers, type ReadyCheck } from "../../components/readiness";
import { Avatar, Q, UserLink } from "../../components/ui";
import { useSession } from "../../session";
import { useCiLive } from "../../shell/live";
import { glideTo } from "../../shell/scroll";
import { useToast } from "../../shell/toast";
import { ago, moment } from "../../words";
import { isSystemPipeline, usePipeline } from "./ci/Pipelines";
import { Lasted, StatusIcon, isActive, statusWord } from "./ci/Status";
import { ClashWords } from "./clashes";
import { FactWords, askWords } from "./MrSmartCard";
import { sinceReview, useNotes } from "./mrNotes";
import type { Fact } from "./mrSmart";
import { clashesQuery, mrStatusQuery, useAskToReview, useMrAct, useMrCodeOwners, useMrSmart } from "./mrQueries";
import type { Ctx } from "./Project";
import { ReachLine, goesOn, reachQuery } from "./reach";
import { approvedBy, called, howItMerges, plainTitle, reviewedBy, waitOf, whoseTurn } from "./turns";

type Mr = S["MrDetail"];
type Status = S["MrStatus"];
type Turn = S["Turn"];

/** The merge request's CI: each workflow's pipeline for its latest commit, which the merge check
 *  reads, else the newest it had; not an AI review or a scan. */
export const ciPipelines = (s?: S["MergeStatus"], all?: S["PipelineSummary"][]): S["WorkflowPipeline"][] =>
  s?.pipelines.length ? s.pipelines : (all ?? []).filter((x) => !isSystemPipeline(x)).slice(0, 1);

/** Pipelines of this MR (MR and branch pipelines), newest first. */
export function useMrPipelines(ctx: Ctx, m: { iid: number }) {
  useCiLive(ctx.p.id);
  return useQuery({
    queryKey: ["mr-pipelines", ctx.p.id, m.iid],
    queryFn: () => api.get<S["PipelineSummary"][]>(`/projects/${ctx.p.id}/merge_requests/${m.iid}/pipelines`),
  });
}

// ------------------------------------------------------------------ whose turn it is

/** The step of the card that what comes next belongs to. */
function stepOf(t: Turn, checks: ReadyCheck[]): string {
  const other = (...kinds: string[]) => checks.find((c) => kinds.includes(c.key))?.key ?? "merge";
  switch (t.step) {
    case "review":
    case "reviewer":
    case "approvals":
    case "changes":
      return "review";
    case "failed":
    case "running":
    case "no_pipeline":
      return "pipeline";
    case "threads":
    case "conflicts":
      return t.step;
    case "draft":
      return other("draft");
    case "after":
      return other("after");
    case "hold":
      return other("on_hold");
    case "branch_gone":
      return other("source_gone", "target_gone");
    case "findings":
      return other("findings");
    case "blocked":
      return other("archived", "pull_mirror", "quota_reached");
    default:
      return "merge";
  }
}

/** What the card is called: what it waits for, as its list says it, with what only its page can add. */
function useTitle(m: Mr, turn: Turn | null | undefined, s: Status, me?: number): string {
  const { t } = useTranslation(["turns", "mergeRequests"]);
  if (!turn) return t(isReady(s) ? "mergeRequests:ready.yes" : "mergeRequests:ready.no");
  switch (turn.step) {
    case "review":
      return turn.yours ? t("path.title.your_review") : waitOf(turn).says;
    case "conflicts":
      return t("path.title.conflicts", { target: m.target_branch });
    case "failed":
      return turn.pipeline?.failed && turn.pipeline.failed > 1
        ? t("path.title.jobs_failed", { count: turn.pipeline.failed })
        : turn.pipeline?.job
          ? t("path.title.job_failed", { name: turn.pipeline.job.name })
          : t(turn.pipeline?.status === "canceled" ? "path.title.canceled" : "path.title.failed");
    case "changes":
      // who asked for them, but the viewer: the server leaves them out
      return turn.people.length || !m.reviewers.some((r) => r.id === me && r.changes_pending) ? waitOf(turn).says : t("path.title.your_changes");
    case "draft":
      return t("path.title.draft");
    case "ready":
      return t(turn.auto ? "wait.auto" : "wait.ready");
    default:
      return waitOf(turn).says;
  }
}

/** What stands between this merge request and its merge, whose turn it is, and the merge itself. */
function Path({ ctx, ...now }: { ctx: Ctx; m: Mr; s: Status; all?: S["PipelineSummary"][] }) {
  const { t } = useTranslation(["turns", "mergeRequests"]);
  const { user } = useSession();
  // whom to ask is chosen in a list that stays open: the card stays as it was under it, whatever each one asked changes
  const [held, setHeld] = useState<typeof now>();
  const { m, s, all } = held ?? now;
  const turn = s.turn;
  const ci = ciPipelines(s, all);
  const alerts = useMrSmart(ctx, m)?.alerts ?? [];
  // where the check leads: to the one that tells the status
  const p = ci.find((x) => x.iid === s.pipeline_iid) ?? ci[0];
  const status = s.pipeline_status ?? p?.status;
  const checks = readinessChecks(s, status, m.approvals.length);
  const { passed, total } = readinessScore(checks);
  const at = turn ? stepOf(turn, checks) : undefined;
  // a draft is nobody's turn in a list; on its page, it is its author's to say that it is ready
  const yours = !!turn && (turn.yours || (turn.step === "draft" && !turn.whose.length && m.can_edit));
  const ready = isReady(s) && (!turn || turn.step === "ready");
  // what no check sees: it holds nothing back, but "Ready to merge" would hide it
  const care = ready ? alerts : [];
  const title = useTitle(m, turn, s, user?.id);
  // the one it waits for, and those after it
  const left = 1 + checks.filter((c) => c.tone !== "none" && c.tone !== "ok" && c.key !== at).length;
  const ran = (all ?? []).find((x) => x.iid === p?.iid);
  const sub = (): ReactNode => {
    if (care.length) return t(care.length === 1 ? "mergeRequests:ready.care_one" : "mergeRequests:ready.care_none", { count: care.length });
    if (!turn) return null;
    // whose turn it is, unless the title names them
    const who = turn.step === "review" ? undefined : whoseTurn(turn);
    if (who) return t("path.whose", { who });
    if (turn.step === "ready") return m.approvals.length ? approvedBy(m.approvals, user?.username) : null;
    if (at === "pipeline" && p && ran) return t("path.pipeline_when", { iid: p.iid, when: ago(ran.finished_at ?? ran.created_at) });
    if (turn.step === "train" || turn.step === "blocked") return null;
    return t(turn.auto ? "path.left_auto" : "path.left", { count: left });
  };
  const said = sub();
  const st = (c: ReadyCheck): StepState => {
    if (c.tone === "ok") return "done";
    const failing = c.kind === "conflicts" || (c.kind === "pipeline" && ["failed", "canceled"].includes(status ?? ""));
    if (failing) return "bad";
    if (c.key === at) return yours ? "now" : "run";
    // nobody has to review it: done once somebody did
    if (c.tone === "none") return m.reviewers.length ? "done" : "free";
    // on its way, whatever comes before it
    return (c.kind === "pipeline" && status && isActive(status)) || (c.kind === "review" && s.reviews_awaited > 0) ? "run" : "todo";
  };
  const merges: StepState = at !== "merge" && !ready ? "todo" : yours || (!turn && s.can_merge) ? "now" : "run";
  return (
    <section className="mr-card ready-card path-card" aria-label={t("mergeRequests:ready.title")}>
      <div className="readiness-head">
        <Ring done={passed} total={total} care={care.length > 0} title={t("mergeRequests:ready.pass", { count: passed, total })} />
        <div className="grow">
          <h2 className={`mr-card-title${care.length ? " care" : ""}`}>
            {care.length === 1 ? <FactWords f={care[0]} max={1} /> : care.length ? t("mergeRequests:ready.care", { count: care.length }) : title}
          </h2>
          {said && <p className="readiness-sub">{said}</p>}
        </div>
      </div>
      <ol className="path">
        {checks.map((c) => {
          const step = { st: st(c), current: c.key === at, yours: yours && c.key === at };
          switch (c.kind) {
            case "pipeline":
              return <PipelineStep key={c.key} ctx={ctx} m={m} s={s} ci={ci} none={all?.length === 0} {...step} />;
            case "threads":
              return <ThreadsStep key={c.key} ctx={ctx} iid={m.iid} count={s.unresolved_threads} {...step} />;
            case "conflicts":
              return <ConflictsStep key={c.key} ctx={ctx} m={m} s={s} {...step} />;
            case "review":
              return <ReviewStep key={c.key} ctx={ctx} m={m} s={s} turn={turn} counted={c.tone !== "none"} asked={now.m.reviewers} onAsking={(open) => setHeld(open ? now : undefined)} {...step} />;
            default:
              return <OtherStep key={c.key} ctx={ctx} m={m} of={c} {...step} />;
          }
        })}
        <MergeStep ctx={ctx} m={m} s={s} status={status} st={merges} current={at === "merge" || ready} yours={merges === "now"} alerts={care.length === 1 ? [] : alerts} />
      </ol>
    </section>
  );
}

// ------------------------------------------------------------------ the steps

/** `current`: the next one, open; `yours`: it is for the viewer to do, its button is the card's white one. */
type StepProps = { ctx: Ctx; st: StepState; current: boolean; yours: boolean };

/** Its pipeline, or one for each of its workflows; the jobs of one that failed or runs. */
function PipelineStep({ ctx, m, s, ci, none, st, current, yours }: StepProps & { m: Mr; s: Status; ci: S["WorkflowPipeline"][]; none: boolean }) {
  const { t } = useTranslation(["turns", "mergeRequests", "ci"]);
  const act = useMrAct(ctx, m.iid);
  const [busy, setBusy] = useState(false);
  const p = ci.find((x) => x.iid === s.pipeline_iid) ?? ci[0];
  const status = s.pipeline_status ?? p?.status;
  // a pipeline must pass and none ran: has the branch a workflow to run one at all?
  const head = s.pipeline_required && !s.pipeline_status && none ? s.head_sha : undefined;
  const workflows = useQuery({
    queryKey: ["tree", ctx.p.id, head, ".forgust/workflows"],
    queryFn: () =>
      api.get<S["TreeResponse"]>(`${ctx.base}/tree${qs({ ref: head, path: ".forgust/workflows" })}`).then(
        (tree) => tree.entries.length > 0,
        (e) => (e instanceof ApiError && e.status === 404 ? false : Promise.reject(e)),
      ),
    enabled: !!head,
  });
  if (!p || !status) {
    // required, and nothing to run one: what to do about it, for whoever can
    const missing = workflows.data === false;
    const next = `btn${yours ? " run" : ""}`;
    return (
      <PathStep st={st} current={current} name={t(missing ? "mergeRequests:ready.no_workflow" : "mergeRequests:ready.no_pipeline")}>
        {ctx.p.can_push && (
          <div className="path-acts">
            {missing ? (
              <Link className={next} to={refLink(ctx.web, "new", m.source_branch, ".forgust/workflows")}>
                {t("mergeRequests:ready.add_workflow")}
              </Link>
            ) : (
              <Link className={next} to={`${ctx.web}/-/pipelines/new${qs({ ref: m.source_branch })}`}>
                {t("act.run")}
              </Link>
            )}
            {missing && ctx.p.can_admin && (
              <Link className="btn" to={`${ctx.web}/-/settings/merge_requests#merge-checks`}>
                {t("mergeRequests:ready.merge_checks")}
              </Link>
            )}
          </div>
        )}
      </PathStep>
    );
  }
  const over = (x: { status: string }) => x.status === "failed" || x.status === "canceled";
  // what failed or runs shows its jobs; what passed, only that it did
  const open = ci.filter((x) => over(x) || isActive(x.status));
  const retry = async () => {
    setBusy(true);
    await act(() => Promise.all(ci.filter(over).map((x) => api.post(`/projects/${ctx.p.id}/pipelines/${x.iid}/retry`))), t("ci:header.retrying"));
    setBusy(false);
  };
  const job = current ? s.turn?.pipeline?.job : undefined;
  const several = ci.length > 1;
  const page = `${ctx.web}/-/pipelines/`;
  return (
    <PathStep
      st={st}
      current={current}
      name={several ? t("mergeRequests:ready.workflows", { count: ci.length, status: statusWord(status) }) : t("mergeRequests:ready.pipeline_n", { iid: p.iid, status: statusWord(status) })}
      aside={
        !several && (
          <Link className="small" to={page + p.iid}>
            {t("mergeRequests:ready.checks")}
          </Link>
        )
      }
      fold={
        several && !open.length
          ? {
              says: t("mergeRequests:ready.checks"),
              of: (
                <div className="path-jobs">
                  {ci.map((x) => (
                    <WorkflowName key={x.iid} of={x} to={page + x.iid} />
                  ))}
                </div>
              ),
            }
          : undefined
      }
    >
      {several && open.length > 0 && (
        <>
          {open.map((x) => (
            <div key={x.iid} className="path-workflow">
              <WorkflowName of={x} to={page + x.iid} />
              <Jobs ctx={ctx} iid={x.iid} />
            </div>
          ))}
          {ci.length > open.length && (
            <div className="path-jobs">
              {ci.map((x) => !open.includes(x) && <WorkflowName key={x.iid} of={x} to={page + x.iid} />)}
            </div>
          )}
        </>
      )}
      {!several && open.length > 0 && <Jobs ctx={ctx} iid={p.iid} />}
      {current && over({ status }) && (job || ctx.p.can_push) && (
        <div className="path-acts">
          {job && (
            <Link className={`btn${yours ? " run" : ""}`} to={`${ctx.web}/-/jobs/${job.id}`}>
              {t("path.see_log")}
            </Link>
          )}
          {ctx.p.can_push && (
            <button type="button" className="btn" disabled={busy} aria-busy={busy} title={t(status === "canceled" ? "ci:header.retry_canceled" : "ci:header.retry_failed")} onClick={() => void retry()}>
              <RotateCcw size={13} aria-hidden /> {t("ci:retry")}
            </button>
          )}
        </div>
      )}
    </PathStep>
  );
}

const WorkflowName = ({ of: x, to }: { of: S["WorkflowPipeline"]; to: string }) => (
  <span>
    <StatusIcon status={x.status} size={14} />
    <Link className="ellipsis" to={to} title={statusWord(x.status)}>
      {x.workflow}
    </Link>
  </span>
);

/** The jobs named: the others are on the pipeline's page. */
const JOBS = 8;

/** A pipeline's jobs, each leading to its log: what failed, then what runs, first. */
function Jobs({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const { t } = useTranslation("turns");
  const first = (status: string) => (status === "failed" ? 0 : isActive(status) ? 1 : 2);
  const jobs = (usePipeline(ctx, iid).data?.jobs ?? []).filter((j) => !j.retried).sort((a, b) => first(a.status) - first(b.status) || a.depth - b.depth || a.id - b.id);
  // a workflow that doesn't read has no job: its pipeline says why
  if (!jobs.length) return null;
  return (
    <div className="path-jobs">
      {jobs.slice(0, JOBS).map((j) => (
        <span key={j.id}>
          <StatusIcon status={j.status} size={14} />
          <Link className="ellipsis" to={`${ctx.web}/-/jobs/${j.id}`} title={`${j.name}: ${statusWord(j.status)}`}>
            {j.name}
          </Link>
          {j.duration != null && (
            <em>
              <Lasted of={j} />
            </em>
          )}
        </span>
      ))}
      {jobs.length > JOBS && <Link to={`${ctx.web}/-/pipelines/${iid}`}>{t("path.more_jobs", { count: jobs.length - JOBS })}</Link>}
    </div>
  );
}

/** To a comment of the page, which comes into view. */
function ToNote({ id, className, title, children }: { id: number; className?: string; title?: string; children: ReactNode }) {
  return (
    <a
      href={`#note_${id}`}
      className={className}
      title={title}
      onClick={(e) => {
        e.preventDefault();
        glideTo(document.getElementById(`note_${id}`), "center");
      }}
    >
      {children}
    </a>
  );
}

function ThreadsStep({ ctx, iid, count, st, current }: StepProps & { iid: number; count: number }) {
  const { t } = useTranslation(["turns", "mergeRequests"]);
  const notes = useNotes(ctx, iid).data;
  const first = count > 0 ? notes?.find((n) => !n.parent_id && !n.system && !n.resolved_at && (n.new_line != null || n.old_line != null))?.id : undefined;
  return (
    <PathStep
      st={st}
      current={current}
      name={count > 0 ? t("mergeRequests:ready.threads", { count }) : t("mergeRequests:ready.threads_ok")}
      aside={
        first && (
          <ToNote id={first} className="small">
            {t("path.see", { count })}
          </ToNote>
        )
      }
    />
  );
}

/** The files in conflict that are named. */
const FILES = 20;

function ConflictsStep({ m, s, st, current }: StepProps & { m: Mr; s: Status }) {
  const { t } = useTranslation(["turns", "mergeRequests", "common"]);
  const target = m.target_branch;
  const count = s.conflicts.length;
  if (!count) return <PathStep st={st} current={current} name={t("mergeRequests:ready.no_conflicts", { target })} />;
  const files = (
    <ul className="path-notes">
      {s.conflicts.slice(0, FILES).map((f) => (
        <li key={f} className="mono">
          {f}
        </li>
      ))}
      {count > FILES && <li>{t("common:more_files", { count: count - FILES })}</li>}
    </ul>
  );
  const says = t("path.files", { count });
  return (
    <PathStep st={st} current={current} name={t("path.conflicts", { target })} aside={current && <span className="small faint">{says}</span>} fold={current ? undefined : { says, of: files }}>
      {current && files}
    </PathStep>
  );
}

/** Who reviews it and what each answered, what its rules still ask for, and the viewer's own answer; `asked`: those the
 *  list to choose from ticks, while it is open (`onAsking`). */
function ReviewStep({ ctx, m, s, turn, counted, asked, onAsking, st, current, yours }: StepProps & { m: Mr; s: Status; turn?: Turn | null; counted: boolean; asked: S["Reviewer"][]; onAsking: (open: boolean) => void }) {
  const { t } = useTranslation(["turns", "mergeRequests", "common"]);
  const { user } = useSession();
  const act = useMrAct(ctx, m.iid);
  const owners = useMrCodeOwners(ctx, m.iid).data;
  const askToReview = useAskToReview(ctx, m, t("mergeRequests:owners.asked"));
  const notes = useNotes(ctx, m.iid).data;
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const { reviewers, approvals } = m;
  const awaited = reviewers.filter((r) => r.state === "unreviewed");
  const changes = reviewers.filter((r) => r.changes_pending && r.state !== "unreviewed");
  const short = s.approval_rules.filter((r) => !r.satisfied);
  const says = (step: Turn["step"], people: S["UserBrief"][], count = 0) => waitOf({ step, people, whose: people, count, yours: false, auto: false }).says;
  const others = (of: S["UserBrief"][]) => of.filter((r) => r.id !== user?.id);
  // the next step, the card's title says what it waits for
  const name = () => {
    if (current) return t("path.review");
    if (changes.length) return others(changes).length ? says("changes", others(changes)) : t("path.title.your_changes");
    if (others(awaited).length < awaited.length) return t("path.title.your_review");
    if (awaited.length) return says("review", awaited);
    // two rules may be satisfied by one approval: how many are left cannot be told
    if (short.length) return says(reviewers.length || approvals.length ? "approvals" : "reviewer", [], short.length === 1 ? short[0].required - short[0].given : 0);
    if (approvals.length) return approvedBy(approvals, user?.username);
    return reviewers.length ? reviewedBy(reviewers, user?.username) : t(counted ? "path.no_approval" : "path.no_review");
  };
  const [rule, ...rules] = s.approval_rules;
  const given = rule && !rules.length ? `${Math.min(rule.given, rule.required)}/${rule.required}` : undefined;
  const since = user && notes && user.username !== m.author_username ? sinceReview(notes, m.versions, user.username) : undefined;
  const picker = m.can_edit && (
    <PeoplePicker
      projectId={ctx.p.id}
      label={t("path.reviewers")}
      selected={asked}
      leaveOut={m.author_id ? [m.author_id] : []}
      onOpen={onAsking}
      onChange={(ids) => void act(() => api.put(path, { reviewer_ids: ids }))}
      trigger={
        reviewers.length ? (
          <EditPeopleButton title={t("path.edit_reviewers")} />
        ) : (
          <button type="button" className={`btn${yours && !m.can_approve ? " run" : ""}`}>
            <UserPlus size={13} aria-hidden /> {t("act.ask")}
          </button>
        )
      }
    />
  );
  const again = (who: S["Reviewer"][]) => void act(() => Promise.all(who.map((r) => api.post(`${path}/reviewers/${r.id}/rerequest`))), t("mergeRequests:facts.asked_again", { name: called(who) }));
  // changes to make: what they are, then, once something was pushed, whoever asked for them looks again
  const toMake = yours && turn?.step === "changes" ? changes.find((r) => !notes || !sinceReview(notes, m.versions, r.username)) : undefined;
  const suggested = owners?.suggested_reviewers.filter((r) => r.id !== user?.id) ?? [];
  const all = (
    <>
      <Reviews m={m} me={user?.id} onAgain={m.can_edit ? (r) => again([r]) : undefined} />
      {rules.length > 0 && (
        <ul className="path-notes">
          {s.approval_rules.map((r) => (
            <li key={r.name}>
              <StepIcon st={r.satisfied ? "done" : "todo"} />
              <span className="grow">{r.satisfied ? t("mergeRequests:ready.rule_ok", { name: r.name }) : t("mergeRequests:ready.rule_left", { name: r.name, count: r.required - r.given })}</span>
              <span className="mono small faint">
                {r.given}/{r.required}
              </span>
            </li>
          ))}
        </ul>
      )}
      {/* theirs is asked for: else the page's details name them */}
      {owners?.approval_required && <OwnerLines of={owners} />}
      {since && (
        <Link className="small" to={`${ctx.web}/-/merge_requests/${m.iid}/diffs?since=review`}>
          {since.commits ? t(since.approved ? "path.since_approved" : "path.since_review", { count: since.commits }) : t(since.approved ? "path.changed_since_approved" : "path.changed_since_review")}
        </Link>
      )}
      {(m.can_approve || (m.can_edit && (!current || !reviewers.length || suggested.length > 0 || (yours && changes.length > 0)))) && (
        <div className="path-acts">
          {yours &&
            changes.length > 0 &&
            (toMake ? (
              toMake.review_note_id && (
                <ToNote id={toMake.review_note_id} className="btn run">
                  {t("act.changes")}
                </ToNote>
              )
            ) : (
              <button type="button" className="btn run wrap" onClick={() => again(changes)}>
                {t("common:people.ask_again", { name: called(changes) })}
              </button>
            ))}
          {m.can_approve && <Answers ctx={ctx} m={m} main={yours && !changes.length} />}
          {/* the next step, its line has it once there are some */}
          {(!current || !reviewers.length) && picker}
          {m.can_edit && suggested.length > 0 && (
            <button type="button" className="btn small wrap" onClick={() => askToReview(suggested)}>
              {askWords(suggested)}
            </button>
          )}
        </div>
      )}
    </>
  );
  return (
    <PathStep
      st={st}
      current={current}
      name={name()}
      aside={
        current && (
          <>
            {given && <span className="mono small faint">{given}</span>}
            {reviewers.length > 0 && picker}
          </>
        )
      }
      fold={current ? undefined : { says: given ?? t("path.reviewers"), name: given && t("path.reviewers"), of: all }}
    >
      {current && all}
    </PathStep>
  );
}

/** Everybody who reviews it, or approved it unasked, the viewer first: what each did, and since when one is waited for. */
export function Reviews({ m, me, onAgain }: { m: Mr; me?: number; onAgain?: (r: S["Reviewer"]) => void }) {
  const { t } = useTranslation(["turns", "common"]);
  const unasked = m.approvals.filter((a) => !m.reviewers.some((r) => r.id === a.user_id));
  const all = [
    ...m.reviewers.map((r) => ({ id: r.id, username: r.username, name: r.name, did: r.state, at: r.since, note: r.review_note_id, asked: r })),
    ...unasked.map((a) => ({ id: a.user_id, username: a.username, name: a.name, did: "approved", at: a.created_at, note: undefined, asked: undefined })),
  ].sort((a, b) => Number(b.id === me) - Number(a.id === me));
  if (!all.length) return null;
  return (
    <ul className="path-people">
      {all.map(({ id, username, name, did, at, note, asked }) => {
        const says = t(`path.did.${(did === "unreviewed" && id === me ? "unreviewed_you" : did) as "approved"}`, { when: ago(at), defaultValue: did });
        return (
          <li key={id}>
            <Avatar name={name || username} username={username} ok={did === "approved"} />
            <UserLink username={username} className="ellipsis">
              {id === me ? t("path.you") : name || username}
            </UserLink>
            <span className="path-end">
              {note ? (
                <ToNote id={note} className="path-did" title={t("common:people.changes_hint", { name: username })}>
                  {says}
                </ToNote>
              ) : (
                <span className="path-did" title={moment(at)}>
                  {says}
                </span>
              )}
              {onAgain && asked && did !== "unreviewed" && id !== me && (
                <button type="button" className="icon-btn" title={t("common:people.ask_again", { name: name || username })} aria-label={t("common:people.rerequest", { name: username })} onClick={() => onAgain(asked)}>
                  <RotateCcw size={13} />
                </button>
              )}
            </span>
          </li>
        );
      })}
    </ul>
  );
}

/** Who owns the changed files (CODEOWNERS), a line for each section, and whether they approved. */
export function OwnerLines({ of: co }: { of: S["CodeOwners"] }) {
  const { t } = useTranslation("mergeRequests");
  if (!co.file) return null;
  return co.sections.map((s) => (
    <div key={s.name} className="small" title={s.files.join("\n")}>
      <Trans
        t={t}
        i18nKey="owners.line"
        components={{
          section: (
            <>
              <strong>{s.name || t("owners.default")}</strong>
              {s.optional ? (
                <span className="faint"> {t("owners.optional")}</span>
              ) : (
                co.approval_required && <span className="faint"> {t("owners.approved", { done: s.approved_by.length, total: Math.min(s.approvals_required, Math.max(s.owners.length, 1)) })}</span>
              )}
            </>
          ),
          people: (
            <>
              {s.owners.length === 0 ? (
                <span className="faint">{t("owners.none")}</span>
              ) : (
                s.owners.map((o) => (
                  <span key={o} className={s.approved_by.includes(o) ? "ic-ok" : undefined}>
                    @{o}{" "}
                  </span>
                ))
              )}
            </>
          ),
        }}
      />
      <span className="faint">· {t("owners.files", { count: s.files.length })}</span>
    </div>
  ));
}

/** The two answers of a review; `main`: they are what the viewer has to do next. Under the changes (`last`), the one that
 *  goes on comes last, as in a form. */
export function Answers({ ctx, m, main, last }: { ctx: Ctx; m: Mr; main?: boolean; last?: boolean }) {
  const { t } = useTranslation("mergeRequests");
  const act = useMrAct(ctx, m.iid);
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const approve = m.approved_by_me ? (
    <button key="approve" type="button" className="btn" onClick={() => void act(() => api.post(`${path}/unapprove`), t("facts.revoked"))}>
      {t("facts.revoke")}
    </button>
  ) : (
    <button key="approve" type="button" className={`btn${last ? " primary" : main ? " run" : ""}`} onClick={() => void act(() => api.post(`${path}/approve`), t("facts.approved"))}>
      {t("facts.approve")}
    </button>
  );
  const changes = <RequestChanges key="changes" onSubmit={async (body) => void (await act(() => api.post(`${path}/request_changes`, { body }), t("facts.changes_requested")))} />;
  return <>{last ? [changes, approve] : [approve, changes]}</>;
}

/** "Request changes" asks what to change: the comment goes on the timeline
 *  with the verdict, and the reviewer's state links to it. */
function RequestChanges({ onSubmit }: { onSubmit: (body: string) => Promise<void> }) {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const [open, setOpen] = useState(false);
  const [body, setBody] = useState("");
  const [busy, setBusy] = useState(false);
  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      label={t("request.title")}
      trigger={
        <button className="btn" type="button">
          {t("request.title")}
        </button>
      }
    >
      <form
        className="request-changes"
        onSubmit={async (e) => {
          e.preventDefault();
          setBusy(true);
          await onSubmit(body.trim());
          setBusy(false);
          setBody("");
          setOpen(false);
        }}
      >
        <strong>{t("request.title")}</strong>
        <p className="small muted">{t("request.text")}</p>
        <textarea autoFocus rows={5} value={body} onChange={(e) => setBody(e.target.value)} placeholder={t("request.placeholder")} aria-label={t("request.label")} />
        <div className="row" style={{ justifyContent: "flex-end" }}>
          <button type="button" className="btn small" onClick={() => setOpen(false)}>
            {t("common:actions.cancel")}
          </button>
          <button className="btn small danger" disabled={!body.trim() || busy}>
            {t("request.title")}
          </button>
        </div>
      </form>
    </Popover>
  );
}

/** What else holds it back, in a sentence, and what one does about it. */
function OtherStep({ ctx, m, of, st, current, yours }: StepProps & { m: Mr; of: ReadyCheck }) {
  const { t } = useTranslation("turns");
  const act = useMrAct(ctx, m.iid);
  const r = of.reason;
  if (!r) return null;
  if (r.kind === "draft")
    return (
      <PathStep st={st} current={current} name={reasonSays(r)}>
        {m.can_edit && (
          <div className="path-acts">
            <button
              type="button"
              className={`btn${yours ? " run" : ""}`}
              onClick={() => void act(() => api.put(`/projects/${ctx.p.id}/merge_requests/${m.iid}`, { title: plainTitle(m.title), draft: false }), t("path.marked_ready"))}
            >
              {t("path.mark_ready")}
            </button>
          </div>
        )}
      </PathStep>
    );
  return (
    <PathStep
      st={st}
      current={current}
      name={r.kind === "after" ? <Trans t={t} i18nKey="path.after" values={{ iid: r.iid }} components={{ a: <Link to={`${ctx.web}/-/merge_requests/${r.iid}`} /> }} /> : <Ticked text={reasonSays(r) ?? ""} />}
      aside={
        r.kind === "findings" && (
          <a
            href="#new-findings"
            className="small"
            onClick={(e) => {
              e.preventDefault();
              glideTo(document.getElementById("new-findings"));
            }}
          >
            {t("path.see", { count: r.count })}
          </a>
        )
      }
    />
  );
}

const METHODS: S["MergeMethod"][] = ["merge", "squash", "rebase", "fast_forward"];

/** The merge: how it is done, what it does to others, and its button; before it is ready, the switch that merges it then. */
function MergeStep({ ctx, m, s, status, alerts, st, current, yours }: StepProps & { m: Mr; s: Status; status?: string; alerts: Fact[] }) {
  const { t } = useTranslation(["turns", "mergeRequests", "common"]);
  const toast = useToast();
  const act = useMrAct(ctx, m.iid);
  const clashes = useQuery(clashesQuery(ctx, m.iid)).data ?? [];
  const [method, setMethod] = useState<S["MergeMethod"]>(m.squash ? "squash" : "merge");
  const [remove, setRemove] = useState(m.remove_source_branch);
  const [choosing, setChoosing] = useState(false);
  const [busy, setBusy] = useState(false);
  const run = async (f: () => Promise<unknown>, done: string) => {
    setBusy(true);
    await act(f, done);
    setBusy(false);
  };
  const target = m.target_branch;
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const trains = s.merge_trains_enabled;
  // the train tests the very commit that lands: a merge commit, one squashed commit, or the merge request's commits
  // rebased onto what is ahead (rebase and fast-forward alike)
  const by = trains && method === "fast_forward" ? "rebase" : method;
  const behind = method === "fast_forward" && !s.fast_forward && !trains;
  // the head of the version shown, not the live branch: the server refuses if they differ
  const reviewed = m.versions[0]?.head_sha ?? s.head_sha;
  const rule = mergeRule(s);
  const code = <code />;

  // the target gone on since the branch left it: why one would rebase, with the button
  const rebase = !s.fast_forward && s.conflicts.length === 0 && (
    <p className="path-says">
      {t("mergeRequests:ready.behind", { target })}
      <button
        type="button"
        className="link-btn"
        disabled={busy}
        title={t("mergeRequests:ready.rebase_hint", { target })}
        onClick={() => void run(() => api.post(`${path}/rebase`), t("mergeRequests:ready.rebased", { target }))}
      >
        {t("mergeRequests:ready.rebase")}
      </button>
    </p>
  );
  const how = () => (
    <>
      {choosing ? (
        <>
          <Segmented
            label={t("mergeRequests:method.label")}
            value={by}
            onChange={setMethod}
            options={METHODS.filter((value) => !trains || value !== "fast_forward").map((value) => ({
              value,
              label: t(`mergeRequests:method.${value}`),
              ...(value === "fast_forward" && !s.fast_forward && { disabled: true, hint: t("mergeRequests:method.rebase_first", { target }) }),
            }))}
          />
          <Switch checked={remove} onChange={setRemove}>
            <Trans t={t} i18nKey="mergeRequests:method.delete_after" values={{ branch: m.source_branch }} components={{ code }} />
          </Switch>
        </>
      ) : (
        <p className="path-says">{howItMerges(by, remove)}</p>
      )}
      {rebase}
    </>
  );
  const merge = () => run(() => api.post(`${path}/merge`, { method, sha: reviewed, remove_source_branch: remove }), t("mergeRequests:ready.merged", { target }));
  const button = (says: string, onClick: () => void, off = false, title?: string) => (
    <button type="button" className={`btn${yours ? " run" : ""} path-wide`} disabled={busy || off} aria-busy={busy} title={title} onClick={onClick}>
      {says}
    </button>
  );

  const controls = () => {
    if (s.train_position != null)
      return (
        <p className="path-says">
          <span>
            {s.train_position === 1 ? (
              <Trans t={t} i18nKey="mergeRequests:train.first" values={{ target }} components={{ code }} />
            ) : (
              <Trans t={t} i18nKey="mergeRequests:train.nth" count={s.train_position - 1} values={{ n: s.train_position, target }} components={{ code }} />
            )}
          </span>
          {s.can_leave_train && (
            <button type="button" className="link-btn" disabled={busy} onClick={() => void run(() => api.del(`${path}/merge_train`), t("mergeRequests:train.removed"))}>
              {t("mergeRequests:train.remove")}
            </button>
          )}
        </p>
      );
    const auto = m.auto_merge_user;
    if (auto)
      return (
        <>
          <Switch checked disabled={busy || !(s.user_can_merge || m.can_edit)} onChange={() => void run(() => api.del(`${path}/auto_merge`), t("mergeRequests:auto.canceled"))}>
            {t("path.auto")}
          </Switch>
          <p className="path-says">
            <span>{howItMerges((m.auto_merge_method ?? "merge") as S["MergeMethod"], m.remove_source_branch)}</span>
            <span>{t("path.auto_by", { name: auto.name || auto.username })}</span>
          </p>
          <p className="path-says">{t("path.auto_ends")}</p>
        </>
      );
    if (!s.user_can_merge) return null;
    if (trains) {
      const over = status === "failed" || status === "canceled";
      // what else holds it back is said above, a line each
      const why = over ? t(status === "failed" ? "mergeRequests:train.failed" : "mergeRequests:train.canceled") : trainBlockers(s).length > 0 ? t("mergeRequests:train.checks_first") : null;
      const add = () =>
        run(() => api.post(`${path}/merge_train`, { squash: by === "squash", rebase: by === "rebase", remove_source_branch: remove }), t("mergeRequests:train.added"));
      return (
        <>
          {how()}
          {button(t("mergeRequests:train.add"), () => void add(), why != null, t("mergeRequests:train.hint"))}
          {why && <p className="path-says">{why}</p>}
        </>
      );
    }
    const runs = status != null && isActive(status);
    if (s.can_merge && !runs)
      return (
        <>
          {how()}
          {button(t("act.merge"), () => void merge(), behind)}
        </>
      );
    // waiting for a pipeline, approvals or threads: merge once they pass
    const set = () =>
      run(async () => {
        const r = await api.post<S["AutoMergeResult"]>(`${path}/auto_merge`, { method, sha: reviewed, remove_source_branch: remove });
        if (r.outcome === "merged") toast.ok(t("mergeRequests:ready.merged", { target }));
      }, t("mergeRequests:auto.set_done"));
    const why = m.draft ? reasonSays({ kind: "draft" }) : s.conflicts.length ? t("path.conflicts", { target }) : behind ? t("mergeRequests:method.rebase_first", { target }) : undefined;
    return (
      <>
        <Switch checked={false} disabled={busy || !!why} title={why} onChange={() => void set()}>
          {t("path.auto")}
        </Switch>
        {how()}
        {s.can_merge && (
          <button type="button" className="link-btn" disabled={busy || behind} onClick={() => void merge()}>
            {t("mergeRequests:ready.merge_now")}
          </button>
        )}
      </>
    );
  };
  const shown = controls();
  // how it merges is chosen by whoever merges it, until it is set to
  const chosen = s.user_can_merge && s.train_position == null && !m.auto_merge_user;
  const notes = [
    ...alerts.map((a) => <FactWords key={a.kind} f={a} max={1} />),
    // what merging it does to others: nothing is wrong with this one
    ...(s.user_can_merge && clashes.length ? [<ClashWords key="clash" ctx={ctx} iid={m.iid} clashes={clashes} />] : []),
  ];
  return (
    <PathStep
      st={st}
      current={current}
      name={t("mergeRequests:ready.merge", { target })}
      aside={
        chosen &&
        !choosing && (
          <button type="button" className="link-btn small" title={t("path.edit_how")} onClick={() => setChoosing(true)}>
            <Pencil size={13} aria-hidden /> {t("common:actions.edit")}
          </button>
        )
      }
    >
      {(shown || notes.length > 0 || rule) && (
        <>
          {notes.length > 0 && (
            <ul className="path-notes">
              {notes.map((n) => (
                <li key={n.key}>
                  <CircleAlert size={14} className="check-icon warn" aria-label={t("common:ring.care")} />
                  <span className="grow">{n}</span>
                </li>
              ))}
            </ul>
          )}
          {shown}
          {/* who may merge, for one who may not: the rule, in grey, not an error */}
          {rule && (
            <p className="path-says">
              <span>
                <Ticked text={reasonSays(rule) ?? ""} />
              </span>
            </p>
          )}
        </>
      )}
    </PathStep>
  );
}

// ------------------------------------------------------------------ the card

/** Where it stands (open), or how it ended; `card`, what goes under. */
export function MrPath({ ctx, m, card }: { ctx: Ctx; m: Mr; card?: ReactNode }) {
  const open = m.state === "opened";
  const status = useQuery({ ...mrStatusQuery(ctx, m.iid), enabled: open });
  const all = useMrPipelines(ctx, m).data;
  return (
    <div className="readiness">
      {open ? <Q q={status}>{(s) => <Path ctx={ctx} m={m} s={s} all={all} />}</Q> : <Ended ctx={ctx} m={m} pipeline={ciPipelines(undefined, all)[0]} />}
      {card}
    </div>
  );
}

/** Closed; or merged: who approved it, and how far it got since. */
function Ended({ ctx, m, pipeline }: { ctx: Ctx; m: Mr; pipeline?: S["WorkflowPipeline"] }) {
  const { t } = useTranslation("mergeRequests");
  const { user } = useSession();
  const merged = m.state === "merged";
  const reach = useQuery({ ...reachQuery(ctx, { merge_request: m.iid }), enabled: merged && ctx.p.can_read_code }).data;
  return (
    <section className="mr-card">
      <h2 className="mr-card-title">{merged ? t("merged") : t("closed")}</h2>
      {merged && (m.approvals.length > 0 || pipeline?.status === "success") && (
        <p className="path-how">
          <CheckCircle2 size={14} className="ic-ok" aria-hidden />
          {m.approvals.length > 0 && <span>{approvedBy(m.approvals, user?.username)}</span>}
          {pipeline?.status === "success" && (
            <span>
              <Link to={`${ctx.web}/-/pipelines/${pipeline.iid}`}>{t("ready.pipeline_n", { iid: pipeline.iid, status: statusWord(pipeline.status) })}</Link>
            </span>
          )}
        </p>
      )}
      {merged && reach && goesOn(reach, m.target_branch) ? (
        <ReachLine web={ctx.web} reach={reach} into={{ branch: m.target_branch, commit: m.merge_commit_sha, at: m.merged_at }} />
      ) : (
        <p className="small muted" style={{ margin: "6px 0 0" }}>
          {merged ? (
            <>
              <Trans
                t={t}
                i18nKey={m.merge_commit_sha ? "facts.merged_as" : "facts.merged"}
                values={{ target: m.target_branch, sha: m.merge_commit_sha?.slice(0, 8) }}
                components={{ code: <code />, a: <Link to={`${ctx.web}/-/commit/${m.merge_commit_sha}`} /> }}
              />
              {m.merged_at && ` · ${ago(m.merged_at)}`}
            </>
          ) : (
            m.closed_at && ago(m.closed_at)
          )}
        </p>
      )}
    </section>
  );
}
