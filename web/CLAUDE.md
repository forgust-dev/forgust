# The web UI

Forgust's UI follows one convention: **one shape per family, one color per meaning**, so
that a glance tells what a thing is. The `/-/ui` page (`src/pages/UiKit.tsx`, linked from
nowhere) shows every family with the real components. Look at it before drawing anything,
reuse what it shows, and change it too when a family changes.

## Families

- **State**, where a thing is (open, merged, running, failed): a pill tinted with its tone,
  with its icon and its word. Use `StateBadge`, or `StateOf` with `mrLook`/`issueLook`
  (`src/components/states.tsx`). In a dense list, use `StateMark`, the icon alone in the same
  color. CI has `StatusBadge`/`StatusIcon`. The older classes `.mr-state`, `.status-badge`,
  `.thread-state` and `.instance-status` draw the same pill.
- **Label**, what a team sorts things by: the one family in free colors, the team's own
  (`LabelChip`).
- **Attribute**, a property (visibility, a role, protected, default, a kind): a fine grey
  outline, never colored (`Badge`, `.pill`). If it changes over time, it is a state.
- **Reference**, a branch, a tag, a commit or a milestone: a grey mono chip, the same on every
  page (`.ref-chip`, `.sha`, `.milestone-chip`).
- **Counter**, how many: a small grey number right after what it counts (`.tab-count`,
  `.section-count`). The unread counter (`.inbox-count`) is the one in color.

## Colors

Each tone has one meaning on every page (`Tone` in `src/components/ui.tsx`). Its token in
`src/styles.css` has a `-soft` background and a dark value:

- `ok`, green `--ok`: it is fine (open, passed, enabled).
- `danger`, red `--danger`: it broke (failed, rejected).
- `warn`, amber `--warn`: it waits or needs care (pending, manual, needs a rebase).
- `info`, blue `--info`: it runs (running, being mapped), or something to know.
- `merged`, violet `--merged`: merged.
- `neutral`, grey: nothing to say (closed, canceled, skipped, draft). Every attribute is grey
  too.

Orange (`--accent`) means interaction: links, focus, what is selected or current, and unread.
It is never a state, an attribute, a count, progress or decoration. A few marks keep the logo's
orange on purpose: the logo, the contribution heatmap, a project's tile without a picture,
folder icons (they open) and the page-loading bar (it answers a click). Progress takes the tone
of what it counts: green for what is done and fine (the readiness ring), blue for what runs (an
import).

A tone has one color per theme (`--ok`, `--danger`…), charts included: one green and one red
on light, one of each on dark. On the dark panel, in light, `--emph-*` takes the dark theme's
color, as its text does. Text on a filled tone uses `--on-tone` (or `--accent-text` on orange),
never `#fff`. README alerts keep GitHub's colors, and a job log keeps its terminal palette, whose
base green and red are the site's. A dot that stands for a state or a series (a stage, a
legend) is round and 8 px (`.dot`, `--dot`): at 125 or 150 %, 9 or 10 px fall on half pixels
and come out uneven.

The sidebar, the top bar and the job list are painted `--bg-side`, which in light is the color
of `--bg-hover`: a hover there takes `--side-hover`, or it does not show.
On a card, a hovered row takes `--row-hover`: in light, `--bg-subtle` is almost the page's
color, and the card seemed to fade.

Never put a hex color in a component. Data that carries its own color is the exception: a label
and its swatches, code highlighting, the Smart View's block kinds and logos.

A spinner (`Loader2`) always turns, with `className="spin"`. `StateBadge` adds it on its own.

A date is a `DateField` (typed, or picked on a calendar), never `type="date"` and its browser
picker; a password a `PasswordInput`, with its Show button.

## Sizes

Buttons, fields and menus share one height, from tokens in `src/styles.css`: `--control-h`
(30 px), `--control-h-sm` (26 px, `btn small`) and `--control-h-lg` (34 px). On a touch screen
they are 36 px. Button text is 13 px, a field's label 13 px, what is typed 14 px. A control
next to another takes its height from the same token, so they line up; never write a height.
A page's title (`ListHead`) is 24 px. A row's line of details (`.row-meta`) is in the page's
letters at 12.5 px; a sha, a branch or a path in it keep code's, by their own class.

A creation page's submit and its Cancel are a step taller (`.form-actions`, on its own, or
`btn large`). Merge has its own full-width button in its box (`.btn.block`). Everything else is
the usual size: the buttons of a page's head (`.list-head`: New milestone, Add a label, New
release), Save in a section, a window's buttons. A list whose title the menu says (`useNamed`)
ends its filter row with its main action instead, as GitHub puts "New issue", the height of the
controls beside it and wrapping with the search (`.toolbar-end`); shown, the title keeps it
beside it (a phone, the menu folded). Either way, a list's "New …" or "Add a …" is the same
button: `btn primary`, the usual size, a `Plus` of 14 when it has one.

## Buttons

- `btn primary`: the one main action of a page or a section. It is black on light and white
  on dark. Disabled, it keeps its color, faded, like every disabled button. When it is
  disabled because it is working, also give it `aria-busy={busy}`, so assistive tech says so.
- `btn`: every other action. `btn ghost`: an action inside a list or a card.
- `btn danger`: outlined in a list. `btn danger solid` only in the confirmation.
  `link-btn danger` is a word that destroys something, such as deleting a comment.
- `icon-btn`: an icon alone, always with a `title` and an `aria-label`.
- In a dark panel, use `btn run`, the primary inverted.
- Buttons do not scale or move when pressed.

## Containers

- `Card` holds content. A list is a card of rows.
- `DecideCard` is the dark panel that says what waits for you. A page has at most one, at the top.
  What a section has to decide is a hook in `pages/project/decisions.tsx` (`useDeployDecision`,
  `useTriageDecision`, `useUnreleasedDecision`) that returns a `Decision`: its page draws it with
  `DecisionCard`, the project's Overview the most pressing one so and the others as rows
  (`DecisionRow`), so both say the same thing and offer the same action.
- `.banner` is the state of the whole page, in the tone of what it says: amber by default,
  `info`, `neutral` or `danger`.
- `.alert ok|error|warn` is a form's result, under the form. Errors use `ErrorBox`.

## Frame

- The top bar names the project or group you are in, after the logo: its card (`TopContext`
  in `shell/Shell.tsx`), with the groups it sits in, opens the switcher: home, those groups,
  recent projects, the search. While the next page loads, the card keeps the one shown, as the
  sidebar keeps its menu (`useShellView`). The admin area and your settings have their card
  there too, which only names them.
- A project's menu starts with its Overview (`home` in `shell/navItems.tsx`), at the project's own
  address; the phone's bar keeps to the sections, and ☰ has it. Then its sections. A section with
  pages of its own (two or more of its `children` in `shell/navItems.tsx`: Code, Issues, Deploy,
  Settings; Pipelines with Schedules, Security with the audit log) is a menu one level deeper:
  choosing it opens its first page and the sidebar slides to its pages, under its name, as it
  slides from an organization to a project. Every menu but Home's starts with Back
  (`.side-link.back`), on a light tint, its arrow first and its words in the middle, so it reads as
  the way back rather than as an entry: "‹ Acme" in Shop's menu, "‹ Shop" in a section's, "‹ Home"
  in an organization's; folded, the arrow on its tint. "‹ <project>" brings the project's menu back
  and leaves the page as it is. Which menu shows is kept, not read from the address (`useSubMenu`):
  opening the project shows the project's menu, choosing Code shows Code's. A page reached another
  way (a link, the palette, the browser's Back) keeps the menu while it is in its section, else
  opens its section's. Merge requests and Members stay one entry each. Members and Settings, the
  project's own management (`bottom` in `navItems.tsx`), sit at the bottom of the project's menu,
  over Collapse, after a rule; on a short window they follow the other sections. A section is
  opened with the navigation, in its transition: the menu changes as the next page shows, not while
  the page being left still does. A sub-menu's entries have their icon, for the folded rail. Signed
  out, a public project has the same frame.
- A project's Overview (`pages/project/Overview.tsx`) tells a visitor what the project is and a
  developer where it is. Its head: the name, Clone, the description, then the facts in one line
  (`.repo-facts`: active when, how many commits, the latest release, the license, the language),
  each keeping its place until it is known. For whoever can act on them, For you: the sections'
  decisions (`useForYou`: a deployment of production to start or run again, critical or high
  findings, a tag or commits to release), a failure or a critical finding first; the first as the
  page's dark card, the others as rows; none, and no heading, when nothing waits. "Look at the
  first" opens the finding on the Security page (`?finding=<id>`). The README, and beside it Where
  it is (the default branch's latest pipeline, the latest release, the next milestone, only those
  the project has), About and the languages. It waits for what it shows and for the README's first
  pictures (a second at most): an image has no size until it loads, and the README is at the top.
  On a phone, in one column: For you, Where it is, the README, About and the languages. The branch
  you just pushed greets you there, as on Files.
- The menu names the page: the breadcrumbs carry what is deeper ("Merge requests / !2"), and a
  list page's title that names its section or its entry, word for word or by a name listed in
  `TAB_TITLES` ("CI/CD settings"), is not shown: `ListHead` reads `FrameNames`
  (`useFrameNames`) and leaves it to assistive tech. Only what the menu shows names it: the
  section's pages and the page's entry in a sub-menu, the section in the project's menu. Folded,
  or on a phone, the menu shows no words: every title shows. What the menu does on a page shows
  no title in place, which would push the page down: after "← <project>" the page keeps the
  names of the pages it left, and a fold counts from the next page. A title from people's own words never matches. The admin area's
  menu sits under headings (`group` in `adminPages.ts`).
- An entry says one more thing under its name only when it matters (`useSideNotes`, by the
  entry's address): main's pipeline failed, a schedule still on whose last run failed,
  production waits or failed, critical or high findings, the next milestone within two weeks or
  late, issues given to you, merge requests waiting for your review (as Home counts them),
  files changed in the web IDE and not committed (under Files, where Clone opens it). In the
  project's menu a section says the most pressing of its pages'. Folded, the line gives way to
  a dot on the icon, in the note's tone (blue: something to know). Most entries say nothing: a
  count or the latest item is not worth a line. They are asked while the menu shows, kept a
  minute.
- On a screen of 900 px or less, a project's sections sit in a bar at the bottom (`BottomBar`):
  all of them up to five, else the first four and More, which slides up a sheet with the others
  under the bar (the bar stays; More again, the dimmed page, Escape, a page or ☰ close it), with
  the drawer's curve and time; Members and Settings after a rule. ☰ opens the drawer on the menu
  the page is in: a section's pages, in a section that has them. The section's button tapped
  again opens it there too. A section chosen in the drawer keeps it open on its pages; a page
  chosen closes it. What sits at the bottom of a page (its last rows, the toasts, a sticky
  scrollbar, the web IDE) keeps above the bar with `--bottom-bar-space`, set only while the bar
  is there.

## Settings

`components/settings.tsx` holds their rules; `/-/ui` shows them.

- A settings page is sections: a title and one sentence on the left (`Section`), the settings on
  the right. Each section has an id listed in `pages/project/settingsPages.ts`
  (`SETTINGS_SECTIONS`): the Ctrl+K palette finds it, and `#id` scrolls to it.
- A form of several fields has one Save (`SaveRow`, values in `useSaved`): grey until something
  changes, then "Saved" beside it. Leaving the page with changes not saved asks first.
- A setting that is one switch saves as it is flipped (`SettingSwitch`); if turning it off undoes
  something, it asks first.
- A feature is turned on by a switch; its options show once it is on, and are still sent as they
  are while it is off.
- A list shows what is there first, or one line when nothing is (`EmptyRow`). Its button, under
  the section's description, opens its form in a window (`ListSection`, see Adding).
- A field is as wide as what it holds (440 px, 160 for a number), not the whole column.
- A rule says in words what it lets happen ("Maintainers can push and merge · no force push").
- What cannot be undone lightly is in the page's Danger zone, at the bottom: one row per action,
  with what it does. Deleting asks to type the name.
- The admin area's pages of settings are laid out the same (`pages/AdminSettings.tsx`). The
  server takes each page's settings whole: a section sends only its own fields, merged into what
  the server answered last, one save after the other (`usePartSave`), so a change not saved in
  another section is neither sent nor lost. There a feature's settings show while it is off:
  they are set before it is offered (AI review is turned on only once an endpoint and a model
  are saved).

## Adding

What is created gets its own page afterwards? It is created on a page (`…/new`): an issue, a
merge request, a milestone, a release, a file, a project, a group. Its button says "New …".

A row of a list (a protected branch, a key, a token, a webhook, a variable, a schedule, a
label, a branch, a member…) is added, and changed, in a window (`FormDialog`,
`components/FormDialog.tsx`). Its button says what it does with a verb, not "New": "Add a
label", "Protect a branch", "Create a token". The window:

- has the button's words as its title, then the fields, then `FormActions`: Cancel and what it
  does. It starts on its first field; Enter sends it.
- closes with Cancel, Esc or a click outside, except that a click outside does nothing once
  something was typed.
- shows a secret shown once (a token, a runner's) in place of its form, as `result`; only Done
  closes it then, and the secret is never left on the page.
- shows the popups of its fields above it (`InWindow`, read by `controls.tsx`).

The row added comes in highlighted, then fades back (`useJustAdded`: `mark` its key, give each
row `fresh(key)`).

What is added inside a form being filled stays in it: a variable of a pipeline to run, a link
of a release, a project to import. So do comments and reactions.

## Code

- Code's pages are where the code is read: Files, the Smart View (its map), Commits, Branches,
  Tags. A page opened from what it serves goes in the section's `unlisted`
  (`shell/navItems.tsx`): out of the menu, still found by Ctrl+K. Compare is opened from a
  branch, a release or Commits; the web IDE from Clone or a file's header.
- A ref's root is the Files page, however it is reached: its files and README, and nothing else:
  what the project is and how it is doing are its Overview's. Link to it with `filesLink`:
  `/-/tree/<ref>`, the default branch's too. Code's Files entry keeps the ref being read. It comes
  in one piece (`FilesRoot` waits for what stands above the files: the entries, the recent
  branches' banner).
- A folder, a file and its blame have the project's files beside them (`CodeLayout`,
  `pages/project/FileTree.tsx`), kept mounted from one to the next. Its keys work only while
  focus is in it: the page's own `j`, `k` and arrows stay theirs.
- A file's header stays under the top bar while it is read, with the file's name.
- A branch or a tag is one line. What only the Branches page shows (distance, pipeline, merge
  request) comes with `?details=true`, not with the list every branch picker shares.

## Numbers

A breakdown (what takes a project's storage) is a bar per part, the largest first, in one
grey: a part is not a state. The parts that hold nothing are one line.

Check new UI in light and dark, at desktop width and at 390 px.
