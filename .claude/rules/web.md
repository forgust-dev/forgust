---
paths:
  - "web/src/**"
  - "web/e2e/**"
---
# Shapes and colors
- One shape per family, one color per meaning. The `/-/ui` page (`src/pages/UiKit.tsx`) shows every family with the real components: reuse what it shows, and update it when a family changes
- State (open, merged, running, failed): a pill tinted with its tone, its icon and its word: `StateBadge`, or `StateOf` with `mrLook`/`issueLook` (`components/states.tsx`); `StateMark` (icon alone) in dense lists; CI uses `StatusBadge`/`StatusIcon`
- Label: `LabelChip`, the only family in free colors (the team's own)
- Attribute (visibility, role, protected, default, a kind): a fine grey outline, never colored (`Badge`, `.pill`); if it changes over time it is a state
- Reference (branch, tag, commit, milestone): a grey mono chip, the same on every page (`.ref-chip`, `.sha`, `.milestone-chip`)
- Counter: a small grey number right after what it counts (`.tab-count`, `.section-count`); only unread (`.inbox-count`) is colored
- Tones (`Tone` in `components/ui.tsx`, tokens in `src/styles.css` with `-soft` and dark values): `ok` green fine, `danger` red broke, `warn` amber waits or needs care, `info` blue runs, `merged` violet, `neutral` grey nothing to say
- Orange (`--accent`) means interaction only (links, focus, selected, current, unread), never a state, attribute, count, progress or decoration. Exceptions: logo, contribution heatmap, a project tile without a picture, folder icons, the page-loading bar
- Progress takes the tone of what it counts (green done, blue running)
- Never a hex color in a component (except data with its own colors: labels, code highlighting, the Smart View's kinds and logos); text on a filled tone uses `--on-tone` (or `--accent-text` on orange), never `#fff`
- README alerts keep GitHub's colors; a job log keeps its terminal palette (its base green and red are the site's)
- A dot standing for a state or a series (a stage, a legend) is round, 8 px: `.dot`, `--dot`
- On `--bg-side` (sidebar, top bar, job list) a hover uses `--side-hover`; a hovered row on a card uses `--row-hover`
- `Loader2` always has `className="spin"`
- A date is a `DateField`, never `type="date"`; a password a `PasswordInput`

# Sizes and buttons
- Controls share the height tokens `--control-h` (30), `--control-h-sm` (26, `btn small`), `--control-h-lg` (34); never write a height
- A page's one main action is `btn large` (its head, a creation page's submit and Cancel); Merge is `.btn.block`; everything else the usual size
- `btn primary`: the one main action of a page or section; disabled while working, add `aria-busy`. `btn`: every other action; `btn ghost` inside a list or card; `btn danger` outlined in a list, `danger solid` only in the confirmation; `link-btn danger` for a destroying word; `icon-btn` always with `title` and `aria-label`; `btn run` in a dark panel
- Buttons don't scale or move when pressed

# Containers and settings
- `Card` holds content, a list is a card of rows; `DecideCard` (dark panel of what waits for you) at most one per page, at the top; `.banner` is the whole page's state; `.alert ok|error|warn` a form's result, errors with `ErrorBox`
- A settings page is sections (`components/settings.tsx`): a title and one sentence on the left, settings on the right; each section's id is listed in `pages/project/settingsPages.ts` (`SETTINGS_SECTIONS`)
- A multi-field form has one Save (`SaveRow`, `useSaved`); a single switch saves on flip (`SettingSwitch`) and asks first if turning it off undoes something; a feature's options show once its switch is on
- A list shows what is there first, or one `EmptyRow`; its button opens its form in a window (`ListSection`); a field is as wide as what it holds (440 px, 160 for a number)
- A rule says in words what it allows ("Maintainers can push and merge · no force push")
- What can't be undone lightly goes in the page's Danger zone, at the bottom, one row per action; deleting asks to type the name

# Adding things
- What gets its own page afterwards (issue, MR, milestone, release, file, project, group) is created on a `…/new` page, button "New …"
- A list row (protected branch, key, token, webhook, variable, schedule, label, member…) is added and edited in a `FormDialog`, button with a verb ("Add a label", "Protect a branch"): title = the button's words, fields, then `FormActions`; starts on its first field, Enter sends; closes on Cancel, Esc or an outside click (not once something was typed); a secret shown once replaces the form and only Done closes it; field popups via `InWindow`
- The added row comes in highlighted, then fades (`useJustAdded`)
- What is added inside a form being filled (a pipeline's variable, a release link) stays in that form

# Fields and tab titles
- A field that holds what a machine reads (username, path, branch or tag, address, code, search) takes `{...AS_TYPED}`: a phone neither capitalizes nor corrects it
- A field's own keys (Enter to pick or go, arrows) first check `composing(e)` (`shell/platform.ts`): while an input method composes (Japanese, Chinese, Korean…), its keys are its own
- Every page names its browser tab: `ListHead` does it with its title; a page without one calls `usePageTitle` (`shell/title.tsx`) with what it shows ("Fix the login · Issue #12"); its project or group and the site follow on their own

# Code views
- A ref's root is the Files page; link to it with `filesLink`
- Folders, files and blame keep the file tree beside them (`CodeLayout`, `pages/project/FileTree.tsx`); its keys work only while it has focus
- A file's header stays under the top bar while it is read
- A branch or tag is one line; Branches-page extras come with `?details=true`, not in the shared branch list
- Long lines wrap by default (the toggle is remembered); without wrap each file scrolls sideways on its own and dragging a selection scrolls the code: reuse `components/hscroll.tsx`, never `overflow-x: auto` on a virtualized list

# Numbers
- A breakdown is a grey bar per part, largest first; empty parts are one line

# Checking
- Check new UI in light and dark, at desktop width and at 390 px
