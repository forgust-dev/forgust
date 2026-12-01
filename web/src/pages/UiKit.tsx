import { AlertTriangle, Archive, Ban, Bell, CircleCheck, CircleX, Clock, Copy, GitBranch, GitMerge, Globe, HardDrive, Loader2, Lock, Milestone, Pencil, Plus, Shield, ShieldAlert, Star, Tag, Trash2, UserRound, type LucideIcon } from "lucide-react";
import { useState } from "react";
import { Badge, Card, Field, ListHead, Section, StateBadge, type Tone } from "../components/ui";
import { EmptyRow, ListSection, SaveRow, SettingSwitch, useSaved } from "../components/settings";
import { FormActions, useJustAdded } from "../components/FormDialog";
import { StateMark, StateOf, issueLook, mrLook } from "../components/states";
import { LabelChip } from "../components/labels";
import { DecideCard } from "../components/decide";
import { StatusBadge, StatusIcon } from "./project/ci/Status";
import { DecisionRow } from "./project/decisions";

/** Each tone, what it says, and its usual icon. */
const TONES: [Tone, string, LucideIcon][] = [
  ["ok", "It is fine", CircleCheck],
  ["danger", "It broke", CircleX],
  ["warn", "It waits", Clock],
  ["info", "It runs", Loader2],
  ["merged", "Merged", GitMerge],
  ["neutral", "Nothing to say", Ban],
];
const CI = ["success", "failed", "running", "pending", "scheduled", "manual", "canceled", "skipped", "created"];
const SEVERITIES = ["critical", "high", "medium", "low", "info"];
const cap = (s: string) => s[0].toUpperCase() + s.slice(1);

/** The UI convention on one page (`/-/ui`, linked from nowhere): every family, each in its one
 *  shape, to reuse rather than draw again. One shape per family, one color per meaning. */
export function UiKit() {
  return (
    <div className="page stack ui-kit">
      <ListHead title="UI convention" sub="One shape per family, one color per meaning. Reuse these; do not draw new ones." />

      <Section title="States" description="Where a thing is: a pill tinted with its tone, its icon and its word (StateBadge), before a title. In a dense list, its icon alone in the same color (StateMark).">
        <div className="ui-kit-rows">
          <div className="ui-kit-row">
            {TONES.map(([tone, word, icon]) => (
              <StateBadge key={tone} tone={tone} icon={icon}>
                {word}
              </StateBadge>
            ))}
          </div>
          <div className="ui-kit-row">
            {[mrLook("opened"), mrLook("opened", true), mrLook("merged"), mrLook("closed"), issueLook("opened"), issueLook("closed")].map((l, i) => (
              <StateOf key={i} look={l} />
            ))}
          </div>
          <div className="ui-kit-row">
            {CI.map((s) => (
              <StatusBadge key={s} status={s} />
            ))}
          </div>
          <div className="ui-kit-row">
            {SEVERITIES.map((s) => (
              <span key={s} className={`sev sev-${s}`}>
                {cap(s)}
              </span>
            ))}
          </div>
          <div className="ui-kit-row">
            {[mrLook("opened"), mrLook("merged"), mrLook("closed"), issueLook("opened")].map((l, i) => (
              <StateMark key={i} look={l} />
            ))}
            {CI.map((s) => (
              <StatusIcon key={s} status={s} />
            ))}
          </div>
        </div>
      </Section>

      <Section title="Labels" description="What a team chose to sort things by: the one family in free colors, theirs.">
        <div className="ui-kit-row">
          <LabelChip label={{ name: "bug", color: "#d1242f", description: "" }} />
          <LabelChip label={{ name: "feature", color: "#1a7f37", description: "" }} />
          <LabelChip label={{ name: "documentation", color: "#0969da", description: "" }} />
          <LabelChip label={{ name: "priority::high", color: "#cf4a10", description: "" }} />
        </div>
      </Section>

      <Section title="Attributes" description="A property of a thing: its visibility, a role, what protects it, a kind. A fine grey outline (Badge, .pill), never colored.">
        <div className="ui-kit-row">
          <Badge>
            <Globe size={11} aria-hidden /> Public
          </Badge>
          <Badge>
            <Lock size={11} aria-hidden /> Private
          </Badge>
          <Badge>
            <UserRound size={11} aria-hidden /> owner
          </Badge>
          <Badge>
            <Star size={11} aria-hidden /> default
          </Badge>
          <Badge>
            <Shield size={11} aria-hidden /> protected
          </Badge>
          <Badge>
            <HardDrive size={11} aria-hidden /> LFS
          </Badge>
          <Badge>bot</Badge>
        </div>
      </Section>

      <Section title="References" description="A branch, a tag, a commit, a milestone: a grey chip in mono, clickable, the same on every page (.ref-chip, .sha, .milestone-chip).">
        <div className="ui-kit-row">
          <a className="ref-chip" href="#references">
            <GitBranch size={12} /> main
          </a>
          <a className="ref-chip small" href="#references">
            <GitBranch size={11} /> feature/discounts
          </a>
          <a className="ref-chip small" href="#references">
            <Tag size={11} /> v1.4.0
          </a>
          <a className="sha" href="#references">
            e37a083f
          </a>
          <a className="milestone-chip" href="#references">
            <Milestone size={12} /> v1.1
          </a>
        </div>
      </Section>

      <Section title="Counters" description="How many: a small grey number right after what it counts. Unread is the one counter in color.">
        <div className="ui-kit-row">
          <span>
            Open <span className="tab-count">9</span>
          </span>
          <span>
            Your projects <span className="section-count">8</span>
          </span>
          <span className="ui-kit-bell">
            <Bell size={17} aria-hidden />
            <span className="inbox-count">9</span>
          </span>
        </div>
      </Section>

      <Section title="Buttons" description="Primary: the one main action of a page or a section; faded while it cannot act yet or while it works (aria-busy). Secondary: every other one. Ghost: an action in a list or a card. Danger: outlined in a list, solid only in the confirmation, a red word in a line of text. An icon alone has its tooltip. Three heights: large for a creation page's submit and its Cancel, and Merge; the usual one, a page head's New and Add buttons included; small in rows.">
        <div className="ui-kit-rows">
          <div className="ui-kit-row">
            <button type="button" className="btn primary large">
              <Plus size={15} /> New merge request
            </button>
            <button type="button" className="btn large">
              Cancel
            </button>
          </div>
          <div className="ui-kit-row">
            <button type="button" className="btn primary">
              Save
            </button>
            <button type="button" className="btn">
              Schedules
            </button>
            <button type="button" className="btn ghost">
              Show done
            </button>
            <button type="button" className="btn danger">
              <Trash2 size={14} /> Delete branch
            </button>
            <button type="button" className="icon-btn" title="Edit this file" aria-label="Edit this file">
              <Pencil size={16} />
            </button>
          </div>
          <div className="ui-kit-row">
            <button type="button" className="btn small primary">
              Save
            </button>
            <button type="button" className="btn small">
              Compare
            </button>
            <button type="button" className="btn small ghost">
              Mark all read
            </button>
            <button type="button" className="btn small danger">
              Remove
            </button>
            <button type="button" className="btn small danger solid">
              Delete
            </button>
            <button type="button" className="icon-btn" title="Copy" aria-label="Copy">
              <Copy size={14} />
            </button>
          </div>
          <div className="ui-kit-row">
            <button type="button" className="btn small primary" disabled>
              Add member
            </button>
            <button type="button" className="btn small primary" disabled aria-busy="true">
              Saving…
            </button>
            <button type="button" className="btn small" disabled>
              Share
            </button>
          </div>
          <div className="ui-kit-row">
            <button type="button" className="link-btn small">
              Reply
            </button>
            <button type="button" className="link-btn small danger">
              Delete
            </button>
          </div>
        </div>
      </Section>

      <Section title="A project's Overview" description="What a visitor reads first: the facts in one line under the description, each in its words and its number, none in color; beside the README, where the project is, a row each for its default branch's pipeline, its latest release and its next milestone, only those it has.">
        <div className="ui-kit-rows" style={{ alignItems: "flex-start" }}>
          <p className="repo-facts" style={{ margin: 0 }}>
            <span>
              Active <strong>5 days ago</strong>
            </span>
            <span>
              <strong>13</strong> commits
            </span>
            <span>
              Latest release <strong>v1.0.0</strong>, 1 month ago
            </span>
            <span>MIT license</span>
            <strong>Python</strong>
          </p>
          <section className="side-card where-card" style={{ width: 300 }} aria-label="Where it is">
            <h2>Where it is</h2>
            <ul>
              <li>
                <StatusIcon status="success" size={15} />
                <div>
                  <strong>main</strong>
                  <a href="#ui">Pipeline #27 passed, 5 days ago</a>
                </div>
              </li>
              <li>
                <Tag size={15} />
                <div>
                  <a href="#ui">
                    <strong>v1.0.0</strong>
                  </a>
                  <span>Released 1 month ago · 4 assets</span>
                </div>
              </li>
              <li>
                <Milestone size={15} />
                <div>
                  <a href="#ui">
                    <strong>v1.1</strong>
                  </a>
                  <span>1 of 3 done · due in 6 days</span>
                  <div className="ms-bar" role="progressbar" aria-valuenow={33} aria-valuemin={0} aria-valuemax={100} aria-label="v1.1 progress">
                    <span style={{ width: "33%" }} />
                  </div>
                </div>
              </li>
            </ul>
          </section>
        </div>
      </Section>
      <Section title="Containers" description="A card holds content; a list is a card of rows; the dark panel says what waits for you, one per page at most, at the top. A banner is the whole page's state, an alert a form's result.">
        <div className="ui-kit-rows">
          <Card title="Test summary" actions={<button type="button" className="btn small ghost">Show all tests</button>}>
            10 tests · 0 failed · 9 passed · 1 skipped
          </Card>
          <DecideCard
            label="Example"
            eyebrow="Needs an administrator"
            title="1 thing needs you"
            sub="From the health checks."
            actions={
              <button type="button" className="btn run">
                Open Health
              </button>
            }
            rows={[{ key: "email", tone: "warn", text: "Email · not configured" }]}
          />
          {/* on a project's Overview, the decisions after the first: a row each, with its action */}
          <div className="list rows">
            <DecisionRow d={{ key: "triage", label: "To triage", icon: ShieldAlert, eyebrow: "To triage", title: "2 high findings", sub: "Open on the default branch: fix them, or dismiss them with a reason.", act: { label: "Look at the first", to: "#ui" } }} />
          </div>
          <div className="banner info" role="note">
            <Loader2 size={16} className="spin" aria-hidden />
            <span className="grow small">A newer commit is being mapped: this is the map of the one before.</span>
          </div>
          <div className="banner" role="note">
            <AlertTriangle size={16} aria-hidden />
            <span className="grow small">This project's storage is 92 % full.</span>
          </div>
          <div className="banner neutral" role="note">
            <Archive size={16} aria-hidden />
            <span className="grow small">This project is archived: everything stays readable, nothing can change.</span>
          </div>
          <div className="banner danger" role="note">
            <CircleX size={16} aria-hidden />
            <span className="grow small">The commit could not be mapped.</span>
          </div>
          <div className="alert ok">
            <CircleCheck size={15} aria-hidden /> Saved.
          </div>
          <div className="alert error">
            <CircleX size={15} aria-hidden /> This name is taken: choose another.
          </div>
        </div>
      </Section>

      <SettingsDemo />
    </div>
  );
}

/** The settings' own rules (components/settings.tsx), with nothing sent anywhere. */
function SettingsDemo() {
  const form = useSaved({ name: "Marketplace" });
  const [adding, setAdding] = useState(false);
  const [rules, setRules] = useState<string[]>([]);
  const [pattern, setPattern] = useState("");
  const fresh = useJustAdded();
  return (
    <>
      <Section
        title="Settings: saving"
        description="A form of several fields has one Save, grey until something changes, then Saved beside it; the page asks before it is left with changes. A setting that is one switch saves as it is flipped."
      >
        <form
          className="stack"
          onSubmit={(e) => {
            e.preventDefault();
            form.done();
          }}
        >
          <Field label="Name">
            <input value={form.value.name} onChange={(e) => form.set({ name: e.target.value })} />
          </Field>
          <SaveRow dirty={form.dirty} saved={form.saved} />
          <SettingSwitch checked onSave={() => new Promise((done) => setTimeout(done, 300))}>
            Use the instance&apos;s shared runners
          </SettingSwitch>
        </form>
      </Section>
      <ListSection
        title="Settings: a list"
        description="What is there first, or one line when nothing is. Its button opens the form in a window; the row added is highlighted as it comes. Each rule says what it lets happen."
        add="Protect a branch"
        adding={adding}
      onClose={() => setAdding(false)}
        onAdd={() => setAdding(true)}
        form={
          <form
            className="stack"
            onSubmit={(e) => {
              e.preventDefault();
              setRules([...rules, pattern]);
              fresh.mark(pattern);
              setPattern("");
              setAdding(false);
            }}
          >
            <Field label="Branch or pattern">
              <input value={pattern} onChange={(e) => setPattern(e.target.value)} />
            </Field>
            <FormActions label="Protect" disabled={!pattern.trim()} onCancel={() => setAdding(false)} />
          </form>
        }
      >
        {rules.length === 0 ? (
          <EmptyRow>No protected branches.</EmptyRow>
        ) : (
          <div className="list">
            {rules.map((r) => (
              <div className={"item" + fresh.fresh(r)} key={r}>
                <div className="grow">
                  <code>{r}</code>
                  <div className="small muted">Maintainers can push and merge · no force push</div>
                </div>
              </div>
            ))}
          </div>
        )}
      </ListSection>
      <Section title="Settings: danger zone" description="What cannot be undone lightly, at the bottom of its page: one row per action, what it does beside it. Deleting asks to type the name." danger>
        <div className="danger-rows">
          <div className="danger-row">
            <div className="grow">
              <strong>Delete this project</strong>
              <p className="small muted">Its repository, issues, merge requests, pipelines and everything else go with it, for good.</p>
            </div>
            <button type="button" className="btn danger">
              Delete project
            </button>
          </div>
        </div>
      </Section>
    </>
  );
}
