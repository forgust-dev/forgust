/* What Forgust writes in an activity ("assigned to @bob"), in the language chosen. The server keeps
 * these notes in English, in a few fixed forms (services/issues.rs, people.rs, milestones.rs,
 * refs.rs, and for merge requests mr.rs, auto_merge.rs, merge_train.rs, stack.rs, suggestions.rs and
 * bot/mod.rs, bot/backports.rs, ai_review/mod.rs); a form this does not know shows as it is written. */
import i18next from "i18next";
import { inLocale, listed } from "../words";

const t = i18next.getFixedT(null, "common");

/** People as the server lists them ("@a, @b and @c"), as the language chosen does. */
const people = (s: string) => listed(s.match(/@[\w.-]*\w/g) ?? []);
const PEOPLE = String.raw`@[\w.-]*\w(?:(?:, | and )@[\w.-]*\w)*`;
const LABELS = String.raw`~"[^"]+"(?: ~"[^"]+")*`;

/** Why Forgust canceled an auto-merge, or took a merge request off its merge train. */
const WHY: [RegExp, (m: RegExpExecArray) => string][] = [
  [/^the target branch changed$/, () => t("note.why.target")],
  [/^the person who set it can no longer merge$/, () => t("note.why.setter")],
  [/^new commits were pushed$/, () => t("note.why.pushed")],
  [/^there are merge conflicts$/, () => t("note.why.conflicts")],
  [/^the pipeline failed$/, () => t("note.why.pipeline_failed")],
  [/^the pipeline canceled$/, () => t("note.why.pipeline_canceled")],
  [/^the merge failed \((.*)\)$/s, (m) => t("note.why.merge_failed", { why: m[1] })],
  [/^its target branch changed$/, () => t("note.why.train_target")],
  [/^it was closed$/, () => t("note.why.closed")],
  [/^it is on hold$/, () => t("note.why.hold")],
  [/^its source branch is gone$/, () => t("note.why.source_gone")],
  [/^its source branch was updated; add it again$/, () => t("note.why.source_updated")],
  [/^no common history with its target$/, () => t("note.why.no_history")],
  [/^it is no longer open$/, () => t("note.why.not_open")],
  [/^who added it is gone$/, () => t("note.why.adder_gone")],
  [/^its latest commit says to skip ci, so no pipeline tests it$/, () => t("note.why.skip_ci")],
  [/^its pipeline failed$/, () => t("note.why.train_failed")],
  [/^its pipeline canceled$/, () => t("note.why.train_canceled")],
  [/^its pipeline skipped$/, () => t("note.why.train_skipped")],
  [/^it does not rebase onto the merge requests ahead of it \((.*)\)$/s, (m) => t("note.why.not_rebase", { why: m[1] })],
  [/^it conflicts with the merge requests ahead of it \((.*)\)$/s, (m) => t("note.why.ahead", { files: m[1] })],
  [/^it could not merge \((.*)\)$/s, (m) => t("note.why.not_merged", { why: m[1] })],
];
/** The note with its reason in words; none (it shows as it is written) when the reason is not known here. */
const because = (why: string, note: (why: string) => string) => {
  const said = inWords(WHY, why);
  return said === undefined ? undefined : note(said);
};

const FORMS: [RegExp, (m: RegExpExecArray) => string | undefined][] = [
  [/^closed$/, () => t("note.closed")],
  [/^closed via merge request (!\d+)$/, (m) => t("note.closed_via", { ref: m[1] })],
  [/^reopened$/, () => t("note.reopened")],
  [new RegExp(`^assigned to (${PEOPLE}) and unassigned (${PEOPLE})$`), (m) => t("note.assigned_both", { on: people(m[1]), off: people(m[2]) })],
  [new RegExp(`^assigned and unassigned (${PEOPLE})$`), (m) => t("note.assigned_back", { on: people(m[1]) })],
  [new RegExp(`^assigned to (${PEOPLE})$`), (m) => t("note.assigned", { on: people(m[1]) })],
  [new RegExp(`^unassigned (${PEOPLE})$`), (m) => t("note.unassigned", { off: people(m[1]) })],
  [new RegExp(`^requested review from (${PEOPLE}) and removed review request for (${PEOPLE})$`), (m) => t("note.review_both", { on: people(m[1]), off: people(m[2]) })],
  [new RegExp(`^requested review from (${PEOPLE}) and took it back$`), (m) => t("note.review_back", { on: people(m[1]) })],
  [new RegExp(`^requested review from (${PEOPLE})$`), (m) => t("note.review", { on: people(m[1]) })],
  [new RegExp(`^removed review request for (${PEOPLE})$`), (m) => t("note.unreview", { off: people(m[1]) })],
  [new RegExp(`^added (${LABELS}) and removed (${LABELS})$`), (m) => t("note.labeled_both", { on: m[1], off: m[2] })],
  [new RegExp(`^added and removed (${LABELS})$`), (m) => t("note.labeled_back", { on: m[1] })],
  [new RegExp(`^added (${LABELS})$`), (m) => t("note.labeled", { on: m[1] })],
  [new RegExp(`^removed (${LABELS})$`), (m) => t("note.unlabeled", { off: m[1] })],
  [/^changed milestone to (%".*")$/, (m) => t("note.milestone", { to: m[1] })],
  [/^removed milestone (%".*")$/, (m) => t("note.no_milestone", { to: m[1] })],
  // "June 1, 2031"
  [/^changed due date to (\w+ \d+, \d+)$/, (m) => t("note.due", { to: inLocale(new Date(m[1]), { day: "numeric", month: "long", year: "numeric" }) })],
  [/^removed due date$/, () => t("note.no_due")],
  [/^mentioned in merge request (!\d+)$/, (m) => t("note.mentioned_mr", { ref: m[1] })],
  [/^mentioned in issue (#\d+)$/, (m) => t("note.mentioned_issue", { ref: m[1] })],
  [/^approved$/, () => t("note.approved")],
  [/^revoked approval$/, () => t("note.unapproved")],
  [/^requested changes$/, () => t("note.requested_changes")],
  [/^made the issue confidential$/, () => t("note.confidential")],
  [/^made the issue visible to everyone$/, () => t("note.visible")],
  [/^set auto-merge: it merges when every check passes$/, () => t("note.auto")],
  [/^canceled auto-merge$/, () => t("note.auto_off")],
  [/^removed from its stack$/, () => t("note.unstacked")],
  [/^added this merge request to the merge train$/, () => t("note.train")],
  [/^added this merge request to the merge train \(squashed\)$/, () => t("note.train_squashed")],
  [/^added this merge request to the merge train \(rebased\)$/, () => t("note.train_rebased")],
  [/^removed this merge request from the merge train$/, () => t("note.train_off")],
  [/^put this merge request on hold$/, () => t("note.hold")],
  [/^took this merge request off hold$/, () => t("note.unhold")],
  [/^took this merge request off hold: the Forgust bot was turned off$/, () => t("note.unhold_off")],
  [/^asked for a backport to (`.+`) once this is merged$/, (m) => t("note.backport_asked", { target: m[1] })],
  [/^canceled the backport to (`.+`)$/, (m) => t("note.backport_off", { target: m[1] })],
  [/^opened (!\d+), the backport to (`.+`)$/, (m) => t("note.backport_opened", { ref: m[1], target: m[2] })],
  [/^opened (!\d+), which reverts this$/, (m) => t("note.revert_opened", { ref: m[1] })],
  // "`main`", which SystemText shows as a branch
  [/^merged into (`.+`) \(([0-9a-f]+)\)$/, (m) => t("note.merged", { target: m[1], sha: m[2] })],
  // the version a push made is for its link (`pushOf`), not to be read
  [/^pushed (\d+) commits? \(version \d+\)$/, (m) => t("note.pushed", { count: Number(m[1]) })],
  [/^force-pushed (\d+) commits? \(version \d+\)$/, (m) => t("note.forced", { count: Number(m[1]) })],
  [/^updated the branch \(version \d+\)$/, () => t("note.branch_updated")],
  // by nobody known (a mirror, a deploy key)
  [/^(\d+) commits? (?:was|were) pushed \(version \d+\)$/, (m) => t("note.commits_pushed", { count: Number(m[1]) })],
  [/^(\d+) commits? (?:was|were) force-pushed \(version \d+\)$/, (m) => t("note.commits_forced", { count: Number(m[1]) })],
  [/^the branch was updated \(version \d+\)$/, () => t("note.branch_was_updated")],
  // an older note of a push, without who pushed
  [/^added version \d+ \(\d+ commits?\)$/, () => t("note.new_commits")],
  [/^changed the target branch to (`.+`)$/, (m) => t("note.new_target", { target: m[1] })],
  [/^applied a suggestion to (`.+`) \(([0-9a-f]+)\)$/, (m) => t("note.suggestion", { path: m[1], sha: m[2] })],
  // the AI, where the project has it applied without a person
  [/^wrote the description \((`.+`)\)$/, (m) => t("note.ai_description", { model: m[1] })],
  [/^wrote the title and the description \((`[^`]+`)\): the title was (`.+`)$/, (m) => t("note.ai_title", { model: m[1], was: m[2] })],
  [/^stacked on (!\d+)$/, (m) => t("note.stacked", { ref: m[1] })],
  [/^(!\d+) stacked on top$/, (m) => t("note.stacked_on_top", { ref: m[1] })],
  [/^retargeted to (`.+`) after (!\d+) merged$/, (m) => t("note.retargeted", { target: m[1], ref: m[2] })],
  [/^could not be rebased after (!\d+) merged \((.*)\): use Rebase stack$/s, (m) => t("note.not_rebased", { ref: m[1], why: m[2] })],
  [/^canceled auto-merge: (.+)$/s, (m) => because(m[1], (why) => t("note.auto_off_why", { why }))],
  [/^removed this merge request from the merge train: (.+)$/s, (m) => because(m[1], (why) => t("note.train_off_why", { why }))],
];

/** What the first form that fits says; none when none does. */
function inWords(forms: [RegExp, (m: RegExpExecArray) => string | undefined][], body: string): string | undefined {
  for (const [form, say] of forms) {
    const m = form.exec(body);
    if (m) return say(m);
  }
  return undefined;
}

export const noteWords = (body: string): string => inWords(FORMS, body) ?? body;
