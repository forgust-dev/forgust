/* What Forgust writes in an activity ("assigned to @bob"), in the language chosen. The server keeps
 * these notes in English, in a few fixed forms (services/issues.rs, people.rs, milestones.rs,
 * refs.rs); a form this does not know shows as it is written. */
import i18next from "i18next";
import { inLocale, listed } from "../words";

const t = i18next.getFixedT(null, "common");

/** People as the server lists them ("@a, @b and @c"), as the language chosen does. */
const people = (s: string) => listed(s.match(/@[\w.-]*\w/g) ?? []);
const PEOPLE = String.raw`@[\w.-]*\w(?:(?:, | and )@[\w.-]*\w)*`;
const LABELS = String.raw`~"[^"]+"(?: ~"[^"]+")*`;

const FORMS: [RegExp, (m: RegExpExecArray) => string][] = [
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
  [/^mentioned in (\S+)$/, (m) => t("note.mentioned", { ref: m[1] })],
];

export function noteWords(body: string): string {
  for (const [form, say] of FORMS) {
    const m = form.exec(body);
    if (m) return say(m);
  }
  return body;
}
