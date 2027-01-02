---
paths:
  - "web/src/**"
  - "web/e2e/**"
---
The site's charter: what every page shares. Each family of it in detail is in `web/src/components/README.md`. How a page works today is in the `web-*.md` of this folder, loaded with that page: it is there so that a change undoes nothing by mistake, not to limit what may change. Asked to redo a page, start from what is asked and from this charter. A sentence is added here only when it is true of every page: what is true of one goes in its file, and what no longer is true goes away

# Words
- Every page is translated: its words are in `src/locales/en/*.json`, read with `t("…")` (`<Trans>` around a link or code), a whole sentence a string, `_one`, `_many` and `_other` for what counts. `npm run locales` and `npm run words` check it, a new page goes in `e2e/words.spec.ts`; the rest is in `TRANSLATING.md`
- Moments and sizes are written with `ago`, `until`, `moment`, `size` (`src/words.ts`), durations and percentages with `span`, `percent` (`components/numbers.ts`)

# Colors and shapes
- One shape per family, one color per meaning, all on the `/-/ui` page (`src/pages/UiKit.tsx`) with the real components: reuse them, and update it when a family changes
- Tones (`Tone`, tokens in `src/styles.css`, light and dark): green fine, red broke, amber waits or needs care, blue runs, violet merged, grey nothing to say
- Orange (`--accent`) is interaction only: a link, the focus, what is selected, current or unread. Never a state, a count or decoration
- No hex color in a component; text on a filled tone is `--on-tone`; a hover is `--row-hover` on a card, `--side-hover` on `--bg-side`
- A state is a tinted pill, its icon and its word (`StateBadge`, `StatusBadge`; `StateMark` in a dense list); a label, `LabelChip`; an attribute (visibility, role, protected), a grey outline (`Badge`); a reference (branch, tag, sha), a grey mono chip (`.ref-chip`, `.sha`); a count, a small grey number; a person, an `Avatar`
- One thing is drawn by one component everywhere: a project `ProjectRow`, how long it took `Lasted`, how full it is `QuotaBar`, numbers over time `ColumnChart` and `LineChart`, commands to run `Commands`, what is copied `CopyIcon`
- What a machine reads (code, a path, a sha, a command) is in `--mono`, without ligatures

# Controls
- Heights are `--control-h` (30), `--control-h-sm` (26) and `--control-h-lg` (34), never one of its own
- One `btn primary` a page or a section; `btn` for the rest, `btn ghost` inside a list; `btn danger`, outlined, for a verb that takes something away, a trash for Delete; an `icon-btn` has a `title` and an `aria-label`; at work, a button is disabled and `aria-busy`
- A button never moves when pressed; what a hover says is said otherwise on a touch screen, where a finger takes 32 px
- `Select`, `Combobox`, `Menu`, `Suggest`, `DateField`, `DateTimeField`, `PasswordInput`, never the browser's own. A field that holds what a machine reads takes `{...AS_TYPED}`; a field's own keys first check `composing(e)`
- What deletes, removes or cuts asks first (`useConfirm`): the verb and the name, one sentence on who loses what, the verb on the button
- What a box sends goes through `useSend`, what is copied through `useCopy`, what happened is said by `useToast`

# Pages
- A list is a `Card` of rows, one `EmptyRow` when there is none; its filters come in one order (tabs, selects, search, main action) and live in the address (`useListAddress`); it keeps its rows until the next ones come
- A page about one thing starts with `DetailHead`; what gets a page of its own is made on one (`CreatePage`), what is a row in a window (`FormDialog`); settings are sections (`components/settings.tsx`), one `SaveRow` a form
- One dark panel at most (`DecideCard`); `.banner` is the whole page's state, `ErrorBox` an error, `Lost` an address with nothing to show
- Every page names its browser tab (`ListHead`, `usePageTitle`)
- A page arrives whole (`shell/arrive.ts`): no skeleton, nothing pushed down after it. `useQuery` and its kin come from `api/query`; what is slow, or comes last and moves nothing, says `meta: { later: true }`
- Only a page loaded on its own (`chunk`) imports `components/charts.tsx`

# Motion
- Motion shows where something comes from or what just changed: `transform` and `opacity` only, under 300 ms, on `--ease-out` or `--ease-in-out`, with its answer under `prefers-reduced-motion`. What is used all day doesn't move (tabs, the palette, a diff, going from a page to another)

# Widths
- At 900 px and less the menu is a bar at the bottom (`useNarrow`), at 1000 px and less a page has one column (`useOneColumn`); what depends on the room a thing has asks its container
- Look at new UI in light and dark, at desktop width, at 1024, 920 and 390 px
