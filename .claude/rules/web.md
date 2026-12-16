---
paths:
  - "web/src/**"
  - "web/e2e/**"
---
# Shapes and colors
- One shape per family, one color per meaning. The `/-/ui` page (`src/pages/UiKit.tsx`) shows every family with the real components: reuse what it shows, and update it when a family changes
- State (open, merged, running, failed): a pill tinted with its tone, its icon and its word: `StateBadge`, or `StateOf` with `mrLook`/`issueLook` (`components/states.tsx`); `StateMark` (icon alone) in dense lists; CI uses `StatusBadge`/`StatusIcon`
- Label: `LabelChip`, the only family in free colors (the team's own)
- Attribute (visibility, role, protected, default, a kind): a fine grey outline, never colored (`Badge`, `.pill`); if it changes over time it is a state; in a list of branches or tags, default and protected take `.pill.ref-mark` (the text's color, 600), and the default branch comes first, its name in bold
- Reference (branch, tag, commit, milestone): a grey mono chip, the same on every page (`.ref-chip`, `.sha`, `.milestone-chip`)
- Counter: a small grey number right after what it counts (`.tab-count`, `.section-count`); only unread (`.inbox-count`) is colored
- People: an `Avatar` each, side by side (`.avatars`); in a small card, overlapping and ringed with the card's color (`.avatars.overlap`), each leading to its profile, the others a counter after them (`+3`)
- A block of the Smart View: its logo and its name (`BlockName`), in a chip where it stands by itself (`.block-chip`), with the faces of who knows it (`BlockFaces`), the same on every page; what a change does to blocks is drawn (`MapCard`), the words short: one per wire
- Tones (`Tone` in `components/ui.tsx`, tokens in `src/styles.css` with `-soft` and dark values): `ok` green fine, `danger` red broke, `warn` amber waits or needs care, `info` blue runs, `merged` violet, `neutral` grey nothing to say
- Something copied: its button's icon or word fades into a green check for a moment (`CopyIcon`, `CopyLabel`, `.copy-swap`; Markdown's code blocks the same), the same everywhere; only once the copy went through (`useCopy`, `copyText`: `execCommand` where there is no clipboard API, over plain HTTP); refused, a red cross and "Failed", and the text it held, where the page shows it, selected to copy by hand
- Taking access away (removing a member, unsharing a group) asks first (`useConfirm`), saying who loses what
- A select's list takes its box's text size (`useBoxFont`, `components/controls.tsx`)
- Orange (`--accent`) means interaction only (links, focus, selected, current, unread), never a state, attribute, count, progress or decoration. Exceptions: logo, contribution heatmap, a project tile without a picture, folder icons, the page-loading bar
- Progress takes the tone of what it counts (green done, blue running)
- Never a hex color in a component (except data with its own colors: labels, code highlighting, the Smart View's kinds and logos); text on a filled tone uses `--on-tone` (or `--accent-text` on orange), never `#fff`
- README alerts keep GitHub's colors; a job log keeps its terminal palette (its base green and red are the site's)
- A dot standing for a state or a series (a stage, a legend) is round, 8 px: `.dot`, `--dot`
- On `--bg-side` (sidebar, top bar, job list) a hover uses `--side-hover`; a hovered row on a card uses `--row-hover`
- `Loader2` always has `className="spin"`
- A date is a `DateField`, never `type="date"`; a date with a time of day a `DateTimeField` (in a `FieldGroup`); a password a `PasswordInput`

# Sizes and buttons
- Controls share the height tokens `--control-h` (30), `--control-h-sm` (26, `btn small`), `--control-h-lg` (34); never write a height
- Only a creation page's submit and its Cancel are a step taller (`.form-actions`, or `btn large`); Merge is `.btn.block`; everything else the usual size, a page head's New and Add buttons too
- A list the menu names (`useNamed`) ends its filter row with its main action (`.toolbar-end`), as GitHub's New issue; a list's "New …" or "Add a …" is `btn primary` with a `Plus` of 14
- `btn primary`: the one main action of a page or section; disabled while working, add `aria-busy`. `btn`: every other action; `btn ghost` inside a list or card; `btn danger` outlined in a list, `danger solid` only in the confirmation; `link-btn danger` for a destroying word; `icon-btn` always with `title` and `aria-label`; `btn run` in a dark panel
- One that names people ("Ask @carol to review") takes `wrap`: a second line rather than out of its box
- Buttons don't scale or move when pressed

# Containers and settings
- `Card` holds content, a list is a card of rows; `DecideCard` (dark panel of what waits for you) at most one per page, at the top; `.banner` is the whole page's state; `.alert ok|error|warn` a form's result, errors with `ErrorBox`
- What a section has to decide is a hook in `pages/project/decisions.tsx` returning a `Decision` (a deployment to start or run again, findings to triage, a tag to release): its page draws it with `DecisionCard`, the project's Overview the most pressing one so and the others as `DecisionRow`s, so both say the same thing and offer the same action
- A settings page is sections (`components/settings.tsx`): a title and one sentence on the left, settings on the right; each section's id is listed in `pages/project/settingsPages.ts` (`SETTINGS_SECTIONS`)
- The admin area's settings pages are sections too (`pages/AdminSettings.tsx`): the server takes a page's settings whole, so a section sends its own fields merged into the last answer, one save after the other (`usePartSave`)
- A multi-field form has one Save (`SaveRow`, `useSaved`); a single switch saves on flip (`SettingSwitch`) and asks first if turning it off undoes something; a feature's options show once its switch is on
- A list shows what is there first, or one `EmptyRow`; its button opens its form in a window (`ListSection`); a field is as wide as what it holds (440 px, 160 for a number)
- A rule says in words what it allows ("Maintainers can push and merge · no force push")
- What can't be undone lightly goes in the page's Danger zone, at the bottom, one row per action; deleting asks to type the name

# Adding things
- What gets its own page afterwards (issue, MR, milestone, release, file, project, group) is created on a `…/new` page, button "New …"
- A list row (protected branch, key, token, webhook, variable, schedule, label, member…) is added and edited in a `FormDialog`, button with a verb ("Add a label", "Protect a branch"): title = the button's words, fields, then `FormActions`; starts on its first field, Enter sends; closes on Cancel, Esc or an outside click (not once something was typed); a secret shown once replaces the form and only Done closes it; field popups via `InWindow`
- A field naming one among many (a person, a group) suggests as you type (`Suggest`, `components/controls.tsx`), from the server (`/users?search=`, `/groups?search=` at any depth): the first is highlighted, Enter or a click fills the field and the next Enter sends; what is typed stays valid. Those already here say what they are ("Member · developer") and the button says it changes them; a group's page leaves out itself, its parents and its subgroups
- The added row comes in highlighted, then fades (`useJustAdded`)
- What is added inside a form being filled (a pipeline's variable, a release link) stays in that form

# Fields and tab titles
- A field that holds what a machine reads (username, path, branch or tag, address, code, search) takes `{...AS_TYPED}`: a phone neither capitalizes nor corrects it
- A field's own keys (Enter to pick or go, arrows) first check `composing(e)` (`shell/platform.ts`): while an input method composes (Japanese, Chinese, Korean…), its keys are its own
- Every page names its browser tab: `ListHead` does it with its title; a page without one calls `usePageTitle` (`shell/title.tsx`) with what it shows ("Fix the login · Issue #12"); its project or group and the site follow on their own

# Frame
- The top bar's card (`TopContext`, `shell/Shell.tsx`) names the project or group and opens the switcher (home, its groups, the projects you starred, recent projects: each project in one list only, the open one in none; no search, the top bar's is beside it); the admin area and your settings have a card that only names them
- A project's menu starts with its Overview (`home` in `shell/navItems.tsx`), then its sections; a section with two or more `children` is a menu one level deeper: choosing it opens its first page and the sidebar slides to its pages, under its name. Which menu shows is kept (`useSubMenu`), and changes with the navigation, in its transition
- Every menu but Home's starts with Back (`.side-link.back`): on a light tint, its arrow first and its words in the middle ("‹ Acme", "‹ Overview"); a section's "‹ Overview" goes to the project's Overview, whose menu is the project's
- Analytics, Members and Settings (`bottom`), looked at now and then, sit at the bottom of its menu, over Collapse, after a rule
- The menu names the page: a list's title it says is left to assistive tech (`ListHead`, `FrameNames`, `TAB_TITLES`); the breadcrumbs carry what is deeper ("Merge requests / !2")
- An entry says one more thing under its name only when it matters (`useSideNotes`: a failure, what waits, a risk, a close date, work given to you), from one request (`/projects/{id}/attention`, each part only for whoever may read its list) read again after a write to the project (`setOnProjectWrite`), a CI event and a page change once 10 s old; folded, a dot on its icon; on a phone, a dot on the bar's section, on More for those it holds, and the words in the More sheet. A note that comes while its entry shows opens it (`useNoteMotion`), one that goes closes it, one there when a menu slides in is part of it
- At 900 px and less, a project's sections sit in a bar at the bottom (`BottomBar`; not the Overview): up to five, else four and More, a sheet; ☰ opens the drawer on the menu the page is in; `--bottom-bar-space` keeps the bottom of a page above the bar
- A project's Overview (`pages/project/Overview.tsx`) is its own address: what it is for a visitor, where it is for a developer. Its head has the star (`StarButton`: its count a counter, none yet the word alone; given, filled in orange; signed out, a link to sign in), and Clone; For you (the decisions, for whoever can act on them); the code at a glance (`CodeGlance`: the branch's last commit on one line, then the root's folders and files by name, one per row in Files' order, each into Files, ten at most and then "+N more"; for whoever reads the code, a visitor too); the README; beside it, first, Install (a public project's: each command that installs one of its packages, read from the default branch's manifests and README, while its registry says the package is the project's, the package named like the project first; in a box with Copy, under it the registry, leading to the package's page (when it has one: a registry of the instance's own may not), with the version an install gets, and beside it "verified" in green, its tip saying what verified it: the address that confirms it when it is not the project's own (where it was imported from, what it mirrors), as written (its capitals kept); a command the registry does not verify but says nothing against (not asked, no answer, no address or another one) says "not verified" in amber, why in its tip (no address: where to write one), hidden from visitors until a Maintainer shows it (one added by hand shows at once); never one the registry lacks, withdrew or deprecated; four commands at most shown whole, else three and "Show N more commands" in place; a Maintainer hides one from visitors and shows one, a hidden one still listed for them after the others, its box dashed and Show in place of Hide, the card otherwise the visitors'; for them too, after the others, the commands never shown, each saying why, and why the default branch could not be read whole; they add a package its README does not name (`FormDialog`, "Add a package", its "Installed with" naming each registry's own commands, shown at once, verified the same way) and Remove it; no card without one, but for them), Activity (the default branch's commits each week of the last 20 whole weeks, how many people wrote them and the faces of those who wrote most, bots apart; quiet, since when; from Analytics' count, `analytics/contributors`, one person per account or name, the `.mailmap` applied; its link to Analytics in its head), Where it is (the default branch's latest pipeline; production, its address and its newest deployment that ran ("deployed" once it went through, else running or failed; one that waits, was skipped or canceled is passed over, the environment's list asked then); the Pages site; the latest release; the next milestone), About (only what the page says nowhere else: the license by name and the community files, since when the project exists by its first commit, its size) and the languages, each only when the project has it. On a phone: For you, Install, Where it is, Activity, About, then the code and the README, the languages last. It waits for what it shows and for the README's first pictures (a second at most), so nothing moves

- Starred projects (`useStarred`, `/user/starred`) come first: in the switcher, and on the Projects page while it shows them all and nothing is searched (a section of their own, the others under it, each once)

# Merge requests
- The Overview starts with what it changes to the Smart View's blocks (`SmartCard`, worked out in `pages/project/mrSmart.ts`), before its description; in one column, right under the merge box. What it may break is amber, in the drawing and in the merge box (the ring whole and amber, `Ring care`; it blocks nothing), until somebody who knows the block approves
- It stays while a push is being mapped, and nothing on the page is taken away by a loader (`mrQueries.ts`)
- The Smart View of a merge request (`?mr=`) is about its blocks alone, worked out in `mrSmart.ts` too (`onMap`, `toBlock`): one sentence in place of the counts and the legend (`MrSays`), its blocks bright and the others faded, one mark per block (the strongest: it may break, its data goes, new, changed) in place of its kind, its links in the tone of what they say, one to three words each; what it does to the block chosen comes first in its details (`MrDoes`). It opens on those blocks, and an approval moves nothing; on a phone, their cards alone

# Code views
- Code's pages are Files, the Smart View, Commits, Branches and Tags; a page opened from what it serves (Compare, the web IDE) is in the section's `unlisted`: out of the menu, found by Ctrl+K
- A ref's root is the Files page (`/-/tree/<ref>`, `filesLink`): the tree and its view, nothing about the project; its README is the Overview's
- The project's files are one tree (`CodeLayout`, `pages/project/FileTree.tsx`, `filesTree.ts`), on the left wherever there is room (701 px and more; 220 px under 1200), from a folder to a file and back: it never changes place. It shows on every visit (folded, it stays so only while the files are browsed). On a big screen the code stays in the middle at a page's width, the page wider by twice the tree (`.page-code`). Its head holds the branch picker, the search and the fold; a folder's view beside it stays empty until a file is picked (`FolderAside`), under a bar with the folder's name and History on the left, Edit and Clone on the right (`FilesBar`); its folders open in place by their arrow (→ and ← once focused), their name opens the folder; j and k walk it from anywhere, its other keys work while it has focus; no "..". Folded, the branch and the search come above the view (and Edit and Clone on a folder). On a phone the tree is a folder's page (`FolderView`: each entry and when it last changed, a folder in place, the page going down to it)
- No path above a file: the tree says where it is (on a phone, Back)
- A file's page has one head (`BlobView`): Preview | Code | Blame, its name and Copy the path, Raw and History (once), then its icons, under ⋯ where there is no room; a narrow card (a phone, or beside the tree on a small screen) puts its head on two lines (container `blob`, not the window). Its last commit is inside the card. Blame is the same page at `/-/blame/…` (its margin: who, when, why; who and when on a narrow card). The head stays under the top bar while the file is read (not on a phone)
- A branch or tag is one line; Branches-page extras come with `?details=true`, not in the shared branch list
- The project's one search beside its files (`FilesSearch`, in the tree's head): the file finder, `t`, a file by its name, then the code, the folder's first; the top bar's search goes everywhere. Branches and Tags are Code's menu, not counts in the toolbar; no New file: files are added in the web IDE
- Edit (`EditLink`, for those who can commit) opens the web IDE on the ref; Clone holds the address (HTTPS or SSH, `clone.protocol`, kept per browser), the editors on your computer that clone it (a grid under "Open in an editor on your computer"), and the archives
- A file's pencil opens it in the web IDE; the single-file editor (`/-/edit`, `/-/new`, `/-/delete`, `pages/project/Edit.tsx`) is out of the toolbar: the Smart View writes its corrections to assay.toml through it, and a file's Delete asks its commit there
- Long lines wrap by default (the toggle is remembered); without wrap each file scrolls sideways on its own and dragging a selection scrolls the code: reuse `components/hscroll.tsx`, never `overflow-x: auto` on a virtualized list

# Numbers
- A breakdown is a grey bar per part, largest first; empty parts are one line
- Numbers over time are `ColumnChart` and `LineChart` (`components/charts.tsx`, drawn by Recharts, never its own tooltip or legend): a series in the tone of what it counts, columns side by side or `stacked` when they are the parts of a whole (pipelines by outcome), round values on the axis, a step's values in one tip (hover, tap, arrow keys), weeks named "Week of …" (`per="week"`); no chart moves
- Recharts is about 450 kB: only pages loaded on their own (`chunk`) import `components/charts.tsx`; a page of the main bundle loads it with `chunk` and waits for it with its data (`useChunk`, the Overview's Activity); `components/numbers.ts` writes durations, days and percentages without it

# Checking
- Check new UI in light and dark, at desktop width and at 390 px
