/* What comes next on an open issue: take it, make its branch, open its merge request, then what that one waits for. The
 * list of issues says it at the end of each row, an issue's page in its card. */
import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { CircleDashed, GitBranch, GitBranchPlus, GitPullRequest, GitPullRequestArrow, Hand } from "lucide-react";
import { api, filesLink, qs, refLink, type S } from "../../api/client";
import { queryOptions, useQueryClient } from "../../api/query";
import { FormDialog } from "../../components/FormDialog";
import { Avatar, Commands } from "../../components/ui";
import { useToast } from "../../shell/toast";
import { day, slug } from "../../words";
import { NewBranch } from "./Branches";
import { lateBy, overdue } from "./milestones/stands";
import type { Ctx } from "./Project";
import { NextStep, Said, called, type Around } from "./turns";

/** An open one comes with the merge request that closes it, or its branch; not among those of every state. */
export type Issue = S["IssueDto"] & Partial<Pick<S["IssueOfTurn"], "merge_request" | "branch">>;

/** Who has an issue in hand: whom it is assigned to, else who wrote the merge request that closes it. */
export const onIt = (i: Issue) => i.assignees[0] ?? i.merge_request?.author;

/** Their face, or that nobody has it. */
export function OnIt({ who }: { who?: S["UserBrief"] | null }) {
  const { t } = useTranslation("turns");
  if (who) return <Avatar name={who.name || who.username} username={who.username} title={who.name || who.username} />;
  return (
    <span className="turn-nobody" role="img" title={t("row.nobody")} aria-label={t("row.nobody")}>
      <CircleDashed size={24} strokeWidth={1.25} aria-hidden />
    </span>
  );
}

/** When an open issue is due: in red once that is past. */
export function DueFact({ i }: { i: S["IssueDto"] }) {
  const { t } = useTranslation("issues");
  if (!i.due_date || i.state !== "opened") return null;
  const due = t("row.due", { date: day(i.due_date) });
  return overdue(i.due_date) ? (
    <span className="error-text nowrap" title={due}>
      {lateBy(i.due_date)}
    </span>
  ) : (
    <span className="nowrap">{due}</span>
  );
}

/** The first who takes it has it: who has it by now is read first, the page may have been open for an hour. */
export function TakeIt({ ctx, iid, me, className }: { ctx: Ctx; iid: number; me: number; className?: string }) {
  const { t } = useTranslation("turns");
  const qc = useQueryClient();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const path = `/projects/${ctx.p.id}/issues/${iid}`;
  const take = async () => {
    const { assignees } = await api.get<S["IssueDetail"]>(path);
    if (!assignees.length) await api.put(path, { assignee_ids: [me] });
    if (!assignees.length || assignees.some((a) => a.id === me)) toast.ok(t("taken", { iid }));
    else toast.error(t("taken_by", { iid, who: called(assignees) }));
    // its page, and the lists it is in
    for (const queryKey of [["issue", ctx.p.id, iid], ["issues", ctx.p.id], ["work"]]) void qc.invalidateQueries({ queryKey });
  };
  return (
    <button
      type="button"
      className={className ?? "btn small turn-take"}
      disabled={busy}
      aria-busy={busy}
      onClick={() => {
        setBusy(true);
        void take()
          .catch(toast.error)
          .finally(() => setBusy(false));
      }}
    >
      <Hand size={13} aria-hidden /> {t("act.take")}
    </button>
  );
}

/** A branch by its number and its title: "12-remember-the-cart", cut between two words. */
export function branchFor(iid: number, title: string) {
  const words = slug(title).replace(/[^a-z0-9]+/g, "-");
  const cut = words.length > 48 ? words.slice(0, 48).replace(/-[^-]*$/, "") : words;
  return `${iid}-${cut || "issue"}`;
}

/** The number of the issue a branch is named after, by the server's own rule (`branches` in services/issue_turns.rs). */
export const issueOfBranch = (branch: string) => Number(/^(\d+)-/.exec(branch)?.[1] ?? 0);

export const issueQuery = (ctx: Ctx, iid: number) => queryOptions({ queryKey: ["issue", ctx.p.id, iid], queryFn: () => api.get<S["IssueDetail"]>(`/projects/${ctx.p.id}/issues/${iid}`) });

/** The branch of an issue one works on: the button that makes it, then its name, then, once it has a commit, its merge
 *  request to open. The window that made it stays until it is closed, whatever its row says by then. */
export function IssueBranch({ ctx, i }: { ctx: Ctx; i: Pick<Issue, "iid" | "title" | "branch"> }) {
  const { t } = useTranslation("turns");
  const qc = useQueryClient();
  const [open, setOpen] = useState(false);
  const [made, setMade] = useState<string>();
  const { branch: b } = i;
  const commands = made && ["git fetch", `git switch ${made}`].join("\n"); // not words: commands
  return (
    <>
      {b?.ahead ? (
        <Link className="btn small" to={`${ctx.web}/-/merge_requests/new${qs({ source: b.name })}`}>
          <GitPullRequestArrow size={13} aria-hidden /> {t("act.open_mr")}
        </Link>
      ) : b ? (
        <BranchChip ctx={ctx} name={b.name} />
      ) : (
        <button type="button" className="btn small" onClick={() => setOpen(true)}>
          <GitBranchPlus size={13} aria-hidden /> {t("act.branch")}
        </button>
      )}
      <FormDialog
        open={open}
        onClose={() => setOpen(false)}
        title={t("act.branch")}
        result={
          commands && (
            <>
              <p>{t("branch.created")}</p>
              <Commands text={commands} />
              <p className="muted small">
                <Trans t={t} i18nKey="branch.or" components={{ ide: <Link to={refLink(ctx.web, "ide", made)} /> }} />
              </p>
            </>
          )
        }
      >
        {open && !made && (
          <NewBranch
            ctx={ctx}
            named={branchFor(i.iid, i.title)}
            hint={t("branch.hint", { iid: i.iid })}
            onCancel={() => setOpen(false)}
            onCreated={(name) => {
              setMade(name);
              void qc.invalidateQueries({ queryKey: ["issues", ctx.p.id] });
              void qc.invalidateQueries({ queryKey: ["issue", ctx.p.id, i.iid] });
            }}
          />
        )}
      </FormDialog>
    </>
  );
}

export const BranchChip = ({ ctx, name }: { ctx: Ctx; name: string }) => (
  <Link className="ref-chip small turn-branch" to={filesLink(ctx.web, name)} title={name}>
    <GitBranch size={11} aria-hidden /> <span className="ellipsis">{name}</span>
  </Link>
);

/** The number of a merge request, in the color of an open one. */
export const MrNumber = ({ ctx, iid, title, icon }: { ctx: Ctx; iid: number; title: string; icon?: ReactNode }) => (
  <Link className="turn-by" to={`${ctx.web}/-/merge_requests/${iid}`} title={title}>
    {icon ?? <GitPullRequest size={13} className="ic-ok" aria-hidden />} !{iid}
  </Link>
);

/** At the end of an open issue's row. */
export function IssueNext({ ctx, i, me, canTake, around }: { ctx: Ctx; i: Issue; me?: number; canTake: boolean; around: Around }) {
  const { t } = useTranslation("turns");
  const mr = i.merge_request;
  if (mr)
    return (
      <>
        <MrNumber ctx={ctx} iid={mr.iid} title={mr.title} />
        <NextStep ctx={ctx} m={mr} turn={mr.turn} bare around={around} />
      </>
    );
  if (i.assignees.length === 0) return canTake && me !== undefined ? <TakeIt ctx={ctx} iid={i.iid} me={me} /> : null;
  if (ctx.p.can_write_repository && i.assignees.some((a) => a.id === me)) return <IssueBranch ctx={ctx} i={i} />;
  if (i.branch) return <BranchChip ctx={ctx} name={i.branch.name} />;
  return ctx.p.can_read_code ? <Said icon={GitPullRequest}>{t("wait.no_mr")}</Said> : null;
}
