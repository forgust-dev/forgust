import { readFileSync } from "node:fs";
import type { Page } from "@playwright/test";
import { test, expect, apiCall, isMobile, P } from "./fixtures";
import { name, push, pushTo } from "./image";

// The translated pages, in the test language (src/pseudo.ts): its words are all in accents, so
// what shows in plain letters is not in the catalogs. A page goes here once it is translated,
// with everything it can say: the answers below fill what the seeded data leaves empty.
// Code, a log and what people wrote in Markdown are not read. `npm run words` reads the code for
// the same thing.

/** Plain words that are right: names, each language in its own (the test's is its code), what an image runs on, and what `Intl` writes (it has no test language). */
const FINE = [/\b(Forgust|Ctrl|ghost|localhost|English|Français|en-XA|[AP]M)\b/g, /\b(amd64|arm64)\b/g, /#[0-9a-f]{6}\b/g, /\b\d+\s(minutes?|hours?|days?|months?|years?) ago\b/g, /\bin \d+\s(minutes?|hours?|days?|months?)\b/g, /\b((Jan|Febr)(uary)?|Feb|Mar(ch)?|Apr(il)?|May|June?|July?|Aug(ust)?|Sep(tember)?|Oct(ober)?|(Nov|Dec)(ember)?|(Mon|Tues?|Wed(nes)?|Thu(rs)?|Fri|Sat(ur)?|Sun)(day)?|Mo|Tu|We|Th|Fr|Sa|Su)\b/g, /\b(to|yester)day\b/gi];

/** The strings the API answered with, longest first: names, titles, what the server says. A state
 *  or a kind among them is a word the page has to say in its own language. */
function answers(page: Page) {
  const said = new Set<string>();
  const keep = (v: unknown, key = "") => {
    if (Array.isArray(v)) for (const x of v) keep(x, key);
    // what Forgust writes in an activity is said in the page's language (noteWords)
    else if (v && typeof v === "object" && "system" in v && v.system) keep({ ...v, system: false, body: "", body_html: "" });
    else if (v && typeof v === "object") for (const [k, x] of Object.entries(v)) keep(x, k);
    // with code in backticks, shown as code (Ticked), it is read in pieces; a description's first lines may be shown as plain words
    else if (typeof v === "string" && !/state|status|kind|type|role|visibility|action/.test(key)) for (const x of [v, v.replaceAll("*", ""), ...v.split("`")]) if (/[a-z]{2}/i.test(x)) said.add(x);
  };
  const reading: Promise<void>[] = [];
  page.on("response", (r) => {
    if (r.url().includes("/api/v1/") && r.headers()["content-type"]?.includes("json")) reading.push(r.json().then((v) => keep(v), () => {}));
  });
  return async () => {
    await Promise.all(reading);
    return [...said];
  };
}

/** What `within` shows, or says on hover and to screen readers, in plain letters, but for what the server answered. */
async function plain(page: Page, within: string, said: () => Promise<string[]>, known: string[] = []) {
  const texts = await page.evaluate((within) => {
    const out: string[] = [];
    for (const root of document.querySelectorAll(within)) {
      const walk = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
      for (let n: Node | null = root; n; n = walk.nextNode()) {
        if (n instanceof Text) {
          if (!n.parentElement?.closest("style, script, code, pre, kbd, .markdown, .thread-line > .ellipsis, .cm-editor, .hs-x, .code-hit-chunk, .log, .diff-tree")) out.push(n.data);
        } else if (n instanceof Element && !n.closest(".markdown")) for (const a of ["title", "aria-label", "placeholder", "alt", "aria-valuetext", "aria-description"]) if (n.hasAttribute(a)) out.push(n.getAttribute(a)!);
      }
    }
    return out;
  }, within);
  // read after the page (an answer that came in between would be taken for words of its own), the longest first
  const data = [...(await said()), ...known].sort((a, b) => b.length - a.length);
  return [
    ...new Set(
      texts.filter((t) => {
        let left = t;
        for (const d of data) left = left.replaceAll(d, " ");
        for (const f of FINE) left = left.replace(f, " ");
        return /[a-z]{2}/i.test(left);
      }),
    ),
  ];
}

test.beforeEach(({ page }) => page.addInitScript(() => localStorage.setItem("forgust.language", '"en-XA"')));

const ago = (days: number) => new Date(Date.now() - days * 86_400_000).toISOString();
const mr = (iid: number, more: object = {}) => ({
  project_id: 1, project_name: "Shop", project_path: "e2e/shop", iid, title: `Change ${iid}`, draft: false, author_username: "alice",
  source_branch: "topic", target_branch: "main", updated_at: ago(iid), review_state: null, ...more,
});
const todo = (id: number, action: string, more: object = {}) => ({
  id, action, state: "pending", author_name: "Alice Martin", author_username: "alice", body: "Look at this", created_at: ago(id), project_id: 1,
  project_name: "Shop", project_path: "e2e/shop", target_iid: 100 + id, target_state: "opened", target_title: `Task ${id}`, target_type: "issue", ...more,
});
const broken = (id: string, tests: number) => ({
  project_path: "e2e/shop",
  broken: { block: BLOCK(id), job: "unit", job_id: 1, pipeline_iid: 7, tests, first: [], ask: null, at: ago(1) },
});
const BLOCK = (id: string) => ({
  id, name: id, kind: "service", roots: [{ path: `src/${id}` }], manifests: [], files: 1, languages: [], jobs: [], owners: [], people: [], reviewers: [], configured: false,
});

test("Home says nothing outside the catalogs, all it can say on it", async ({ page }) => {
  const said = answers(page);
  await page.route("**/api/v1/user/work", (r) =>
    r.fulfill({
      json: {
        todos_pending: 3,
        review_requests: [mr(1, { review_state: "unreviewed" }), mr(2, { review_state: "reviewed" }), mr(3, { review_state: "requested_changes" }), mr(4, { review_state: "approved", author_username: null })],
        your_merge_requests: [mr(5, { author_username: "root" }), mr(6, { draft: true })],
        assigned_merge_requests: [mr(8)],
        assigned_issues: [{ project_id: 1, project_name: "Shop", project_path: "e2e/shop", iid: 9, title: "Crash", author_username: "alice", updated_at: ago(400) }],
      },
    }),
  );
  await page.route(/\/user\/todos\?state=pending/, (r) =>
    r.fulfill({ json: [todo(1, "assigned"), todo(2, "review_requested", { target_type: "merge_request" }), todo(3, "mentioned", { author_name: null, author_username: null })] }),
  );
  await page.route(/\/user\/todos\?state=done/, (r) =>
    r.fulfill({ json: [todo(4, "assigned", { state: "done", target_state: "closed" }), todo(5, "mentioned", { state: "done", target_state: "merged", target_type: "merge_request" })] }),
  );
  await page.route("**/api/v1/user/broken_blocks", (r) => r.fulfill({ json: [broken("api", 3), broken("web", 0)] }));
  await page.goto("/");
  await expect(page.locator(".decide-card")).toBeVisible();
  await expect(page.locator("#projects")).toBeVisible();
  expect.soft(await plain(page, "body", said)).toEqual([]);
  // the done to-dos, then what an empty Home says
  await page.locator("#todos .link-btn").first().click();
  await expect(page.getByText("Task 5")).toBeVisible();
  expect.soft(await plain(page, "body", said)).toEqual([]);

  await page.unrouteAll();
  await page.route("**/api/v1/user/work", (r) => r.fulfill({ json: { todos_pending: 0, review_requests: [], your_merge_requests: [], assigned_merge_requests: [], assigned_issues: [] } }));
  await page.route(/\/user\/todos\?/, (r) => r.fulfill({ json: [] }));
  await page.route(/\/user\/projects(\?|$)/, (r) => r.fulfill({ json: [] }));
  await page.goto("/");
  await expect(page.locator(".list-page h1").first()).toBeVisible();
  await expect(page.locator(".list-page .spinner")).toHaveCount(0);
  expect.soft(await plain(page, "body", said)).toEqual([]);
});

test("the frame says nothing outside the catalogs, on a project, a group, the admin area and your settings", async ({ page }) => {
  const said = answers(page);
  const due = (days: number) => ago(-days).slice(0, 10);
  let round = 0;
  // each of the notes an entry can carry, one kind after the other
  const rounds = [
    { default_branch_failed: true, production: { name: "production", status: "failed" }, findings: { critical: 2, high: 1 }, milestones: [{ title: "v1", due_date: due(-3), left: 2, done: 1 }], assigned_issues: 2, review_requests: 1, failed_schedules: ["nightly"] },
    { default_branch_failed: false, production: { name: "production", status: "waiting" }, findings: { critical: 0, high: 3 }, milestones: [{ title: "v1", due_date: due(3), left: 2, done: 1 }], assigned_issues: 0, review_requests: 0, failed_schedules: ["nightly", "weekly"] },
    { default_branch_failed: false, production: null, findings: null, milestones: [{ title: "v1", due_date: due(5), left: 0, done: 3 }], assigned_issues: 1, review_requests: 2, failed_schedules: [] },
  ];
  await page.route(/\/projects\/\d+\/attention/, (r) => r.fulfill({ json: { pushed_branches: [], ...rounds[round] } }));
  const frame = ".sidebar, .bottom-bar, .phone-back, .menu-page, header.topbar";
  for (; round < rounds.length; round++) {
    await page.goto(P);
    await expect(page.locator(isMobile(page) ? ".bottom-bar" : ".sidebar .side-note").first()).toBeVisible();
    expect.soft(await plain(page, frame, said), `notes, round ${round + 1}`).toEqual([]);
  }
  for (const path of [`${P}/-/issues`, `${P}/-/branches`, `${P}/-/settings`, `${P}/-/settings/ci_cd`, "/e2e", "/e2e/-/settings", "/admin", "/admin/users", "/profile", "/dashboard/projects"]) {
    await page.goto(path);
    await expect(page.locator("main h1, main h2").first()).toBeAttached();
    expect.soft(await plain(page, frame, said), path).toEqual([]);
  }
  // what opens from the top bar
  await page.goto("/");
  for (const button of [page.locator(".avatar-btn"), page.locator("header.topbar .lucide-plus").locator(".."), page.locator("header.topbar .lucide-bell").locator("..")]) {
    await button.click();
    await page.waitForTimeout(250);
    expect.soft(await plain(page, "body", said)).toEqual([]);
    await page.keyboard.press("Escape");
  }
});

test("issues, labels and milestones say nothing outside the catalogs", async ({ page }) => {
  test.slow();
  const said = answers(page);
  const call = await apiCall(page);
  const id = (await call("get", `/projects/${encodeURIComponent(P.slice(1))}`)).id;
  const at = `/projects/${id}`;
  const n = Date.now() % 100000;
  const due = (days: number) => ago(-days).slice(0, 10);
  const label = await call("post", `${at}/labels`, { name: `zz${n}`, color: "#22c55e", description: "" });
  const late = await call("post", `${at}/milestones`, { title: `M${n}`, description: "", start_date: due(-9), due_date: due(-2) });
  const empty = await call("post", `${at}/milestones`, { title: `N${n}`, description: "", start_date: "", due_date: "" });
  const issue = await call("post", `${at}/issues`, { title: `I${n}`, description: "", labels: [label.name], milestone_id: late.id, due_date: due(-1), confidential: true });
  const note = (i: number, body: string, more: object = {}) => ({ id: i, body, body_html: body, system: true, internal: false, parent_id: null, author_id: 1, author_username: "root", author_name: "Root", author_bot: false, imported_author: null, created_at: ago(20 - i / 2), ...more });
  const system = [
    "closed", "closed via merge request !1", "reopened", "assigned to @ann, @bob and @cyd", "unassigned @ann", "assigned to @ann and unassigned @bob", "added ~\"q1\"", "removed ~\"q1\"", "added ~\"q1\" and removed ~\"q2\"",
    "changed milestone to %\"q3\"", "removed milestone %\"q3\"", "changed due date to June 1, 2031", "removed due date", "mentioned in merge request !1", "mentioned in issue #1",
  ].map((b, i) => note(i + 1, b));
  const people = { system: false, body: "Q1", body_html: "Q1" };
  await page.route(/\/issues\/\d+\/notes$/, (r) =>
    r.request().method() === "GET" ? r.fulfill({ json: [...system, note(30, "", people), note(31, "", { ...people, parent_id: 30 }), note(32, "", { ...people, internal: true, author_id: null, author_username: null, author_name: null, imported_author: "Q2" })] }) : r.continue(),
  );
  // names of the test's own, which the mocked notes hold
  const names = ["ann", "bob", "cyd", "root", "Root"];
  const check = async (what: string) => expect.soft(await plain(page, "body", said, names), what).toEqual([]);
  const open = async (path: string) => {
    await page.goto(`${P}/-/${path}`);
    await expect(page.locator("main h1").first()).toBeAttached();
    await expect(page.locator("main .spinner")).toHaveCount(0);
    await check(path);
  };
  try {
    await open(`issues?milestone=M${n}`);
    for (const path of ["issues?state=closed&label=q9", "issues/new", `issues/${issue.iid}`]) await open(path);
    // editing, a reply, the pickers, a question
    await page.locator(".detail-actions .icon-btn").first().click();
    await page.locator(".thread .link-btn").last().click();
    await check("an issue being edited");
    await page.locator(".md-tabs [role=tab]").nth(1).click();
    await check("a preview");
    for (const b of await page.locator(".path-card .link-btn, .mr-facts .link-btn, .mr-facts .date-field .icon-btn").all()) {
      await b.click();
      await page.waitForTimeout(250);
      await check("a picker");
      await page.keyboard.press("Escape");
    }
    await page.locator(".thread .link-btn.danger").first().click();
    await check("deleting a comment");
    await page.keyboard.press("Escape");

    await open("labels");
    await page.locator(".label-row .icon-btn").first().click();
    await check("a label being edited");
    await page.keyboard.press("Escape");
    await page.locator(".label-row .icon-btn").nth(1).click();
    await check("deleting a label");
    await page.keyboard.press("Escape");

    for (const path of ["milestones", "milestones?state=closed", "milestones/new", `milestones/${late.id}`, `milestones/${late.id}/edit`, `milestones/${empty.id}`]) await open(path);
    await call("put", `${at}/issues/${issue.iid}`, { state_event: "close" });
    await open(`milestones/${late.id}`);
    await open("milestones");
  } finally {
    await call("delete", `${at}/milestones/${late.id}`);
    await call("delete", `${at}/milestones/${empty.id}`);
    await call("delete", `${at}/labels/${label.id}`);
  }
});

/** Every step a merge request may wait for (`Step`, services/turns.rs): the viewer's to do or not, with nobody, one,
 *  two or three people whose turn it is, and as many of what it counts. */
const PEOPLE = ["ann", "bob", "cyd"].map((username, i) => ({ id: 900 + i, username, name: username }));
const STEPS = ["review", "draft", "train", "branch_gone", "conflicts", "failed", "changes", "after", "hold", "running", "threads", "reviewer", "approvals", "no_pipeline", "findings", "blocked", "ready"];
const TURNS = STEPS.flatMap((step) =>
  [0, 1, 2, 3].flatMap((n) =>
    [true, false].map((yours) => ({
      step,
      yours,
      whose: yours ? [] : PEOPLE.slice(0, n),
      people: ["changes", "ready"].includes(step) ? PEOPLE.slice(0, n) : [],
      count: n,
      after: step === "after" ? 5 : null,
      pipeline: n > 0 && ["failed", "running", "no_pipeline"].includes(step) ? { iid: 7, status: step === "failed" ? (n === 3 ? "canceled" : "failed") : step === "running" ? "running" : "manual", job: n < 3 ? { id: 70, name: "ann" } : null, failed: n } : null,
      auto: n === 2,
    })),
  ),
);

test("whose turn it is says nothing outside the catalogs, whatever a merge request or an issue waits for", async ({ page }) => {
  test.slow();
  const said = answers(page);
  // what the answers below name, the seed's, and an example of a branch
  const names = [...PEOPLE.map((p) => p.username), "root", "e2e", "shop", "main", "feature/my-change"];
  const check = async (what: string, within = "main, [role=dialog], [role=alertdialog]") => expect.soft((await plain(page, within, said, names)).filter((t) => !/^(MR|SSH)$/.test(t)), what).toEqual([]);
  const at = (i: number) => ({ created_at: ago(i % 9), updated_at: ago(i % 9) });
  const base = { author_id: 900, author_username: "ann", author_name: "ann", labels: [], milestone_id: null, milestone_title: null };
  const listed = TURNS.map((turn, i) => ({ id: 5000 + i, iid: 500 + i, title: `N${i}`, state: "opened", draft: turn.step === "draft", source_branch: "n", target_branch: i % 5 ? "main" : "n1", assignees: i % 3 ? [] : PEOPLE.slice(0, 1 + (i % 2)), reviewers: [], stack: null, notes_count: i % 4, merged_at: null, closed_at: null, ...base, ...at(i), turn }));
  const of = <T,>(key: string, rows: T[], total = rows.length) => ({ total, [key]: rows });
  await page.route(/\/merge_requests_by_turn(\?|$)/, (r) => {
    const by = (yours: boolean) => listed.filter((m) => m.turn.yours === yours && !m.draft);
    void r.fulfill({ json: { yours: of("merge_requests", by(true), 999), others: of("merge_requests", by(false)), nobody: of("merge_requests", []), drafts: of("merge_requests", listed.filter((m) => m.draft)) } });
  });
  // an issue: its merge request at each step, its branch, or nobody on it
  const issue = (i: number, more: object) => ({ id: 6000 + i, iid: 600 + i, title: `I${i}`, state: "opened", confidential: i % 7 === 0, due_date: i % 4 ? null : ago(i % 8 ? 3 : -3).slice(0, 10), closed_at: null, assignees: [], notes_count: i % 3, merge_request: null, branch: null, ...base, ...at(i), ...more });
  const closed = TURNS.map((turn, i) => issue(i, { merge_request: { iid: 500 + i, title: `N${i}`, draft: turn.step === "draft", author: PEOPLE[0], turn } }));
  const root = { id: (await (await apiCall(page))("get", "/session")).user.id, username: "root", name: "root" };
  const alone = [{ assignees: [root] }, { assignees: [root], branch: { name: "n", ahead: false } }, { assignees: [root], branch: { name: "n", ahead: true } }, { assignees: [PEOPLE[0]] }, { assignees: [root, ...PEOPLE] }, { author_id: root.id }, {}].map((more, i) => issue(200 + i, more));
  await page.route(/\/issues_by_turn(\?|$)/, (r) => r.fulfill({ json: { opened: 9, closed: 9, can_take: true, yours: of("issues", closed.filter((_, i) => TURNS[i].yours)), others: of("issues", closed.filter((_, i) => !TURNS[i].yours), 999), nobody: of("issues", alone) } }));
  const merged = (i: number, environment: string | null) => ({ ...issue(300 + i, { assignees: [PEOPLE[0]] }), merged_by: 700 + i, merged_by_title: `N${i}`, merged_by_author: PEOPLE[0], environment });
  let until = "production";
  await page.route(/\/issues_board(\?|$)/, (r) =>
    r.fulfill({ json: { opened: 9, closed: 9, nobody: of("issues", alone.slice(-2), 40), in_progress: of("issues", alone.slice(0, 5), 400), in_review: of("issues", closed), merged: { until, ...of("issues", [merged(1, "n"), merged(2, null)]) } } }),
  );

  await page.goto(`${P}/-/merge_requests`);
  await expect(page.locator(".mr-row")).toHaveCount(TURNS.length);
  await check("the merge requests");
  await page.goto(`${P}/-/issues?view=list`);
  await expect(page.locator(".issue-row")).toHaveCount(TURNS.length + alone.length);
  await check("the issues");
  // the window that makes a branch
  await page.locator(".issue-row .btn:has(.lucide-git-branch-plus)").first().click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await check("a branch for an issue");
  await page.keyboard.press("Escape");
  for (until of ["production", "release"]) {
    await page.goto(`${P}/-/issues?view=board`);
    await expect(page.locator(".turn-card")).toHaveCount(TURNS.length + 9);
    await check(`the board, until ${until}`);
  }

  // the card of a merge request's page, at each step
  const status = await (await apiCall(page))("get", `/projects/${encodeURIComponent(P.slice(1))}`).then(async ({ id }) => (await apiCall(page))("get", `/projects/${id}/merge_requests/1/merge_status`));
  let turn = TURNS[0];
  const holds = (step: string) => {
    if (step === "draft" || step === "conflicts" || step === "archived") return [{ kind: step }];
    if (step === "after") return [{ kind: "after", iid: 5 }];
    if (step === "hold") return [{ kind: "on_hold", by: turn.yours ? "ann" : null }];
    if (step === "branch_gone") return [{ kind: turn.yours ? "source_gone" : "target_gone", branch: "n" }];
    if (step === "findings") return [{ kind: "findings", count: 2 }];
    if (step === "blocked") return turn.yours ? [{ kind: "archived" }, { kind: "quota_reached", used: 9e9, quota: 8e9 }] : [{ kind: "pull_mirror", url: "https://e2e.test/n" }, { kind: "merge_rule", branch: "main", may: "maintainers" }];
    return [];
  };
  await page.route(/\/merge_requests\/1\/merge_status$/, (r) =>
    r.fulfill({
      json: {
        ...status,
        can_merge: turn.step === "ready",
        user_can_merge: turn.yours,
        reasons: holds(turn.step),
        conflicts: turn.step === "conflicts" ? ["n.md", "m.md"] : [],
        unresolved_threads: turn.step === "threads" ? 2 : 0,
        approval_rules: turn.step === "approvals" ? [{ name: "ann", required: 2, min_access_level: "developer", given: 1, satisfied: false }, { name: "bob", required: 1, min_access_level: "developer", given: 1, satisfied: true }] : [],
        reviews_awaited: turn.step === "review" ? 1 : 0,
        fast_forward: turn.yours,
        pipeline_required: turn.step === "no_pipeline",
        pipeline_status: turn.pipeline?.status ?? null,
        train_position: turn.step === "train" ? 2 : null,
        merge_trains_enabled: turn.step === "train",
        turn,
      },
    }),
  );
  // one of each, the viewer's and somebody else's
  for (turn of TURNS.filter((t) => t.count === (t.yours ? 1 : 2) || (t.count === 1 && !t.yours && ["ready", "failed", "review"].includes(t.step)))) {
    await page.goto(`${P}/-/merge_requests/1`);
    await expect(page.locator(".path-card .path-step").first()).toBeVisible();
    await check(`${turn.step}, ${turn.yours ? "theirs" : `waited for from ${turn.whose.length}`}`, ".path-card");
  }
  // what the steps hold behind a button, and how it merges
  for (const b of await page.locator(".path-card :is(.flow-fold, .path-says .link-btn)").all()) await b.click();
  await check("the steps, unfolded", ".path-card");
});

/** What a machine reads, shown as it is: a command (the tip of the button that copies it), addresses, paths,
 *  scopes, events, variables, keys, commits, and what the other specs leave behind (`e2e-…`). */
const TYPED = [/^(docker pull|helm install) .+/g, /\b[0-9a-f]{8}\b/g, /\be2e-[\w./-]+/g, /SHA256:\S+|sha256=HMAC\(.*?\)|ssh-ed25519 \S+|\bwhsec_/g, /\^\(.*/g, /\S*[a-z0-9][_/@=.:\\|]+[a-z0-9]\S*/gi, /\$\w+/g, /-----[A-Z ]+-----/g, /@\w+\S*/g];
/** Said the same in every language: products, the examples of a form, an event's name. */
const NAMES = /\b(UTC|SSH|X-Forgust-Signature|docker|twine|gitlab-ci-token|linux|login|Claude Code|GitLab|Git|Vim|Web IDE|Playwright|SHA|HMAC|HH|MM|Acme|Marketplace|you|AAAA)\b/g;

/** Reads each page and, with `forms`, the window each of its "Add …" buttons opens. */
async function reads(page: Page, paths: string[], forms = false) {
  const said = answers(page);
  // whom and what the seed names; a log's sections, a commit's message proposed, what the server says
  const seed = ["root", "Root", "e2e", "E2E", "shop", "Shop", "main", "cart"];
  const check = async (what: string) => {
    const read = async () => (await plain(page, "body", said, ["Executing \"step_script\" stage of the job script", "Preparing environment", "Update README.md", "Delete long.txt", "Merge !1 first: a stack merges from the bottom up", ...seed])).filter((t) => /[a-z]{3}/i.test([...TYPED, NAMES, ...FINE, /\b(root|e2e|shop|main|cart)\b/gi].reduce((t, x) => t.replace(x, " "), t)));
    // what is loading still counts as said once its answer is in
    let left = await read();
    for (let i = 0; i < 3 && left.length; i++) {
      await page.waitForTimeout(200);
      left = await read();
    }
    expect.soft(left, what).toEqual([]);
  };
  for (const path of paths) {
    await page.goto(path);
    await expect(page.locator("main h1, main h2, main .card, main .btn, .ide").first()).toBeAttached();
    await expect(page.locator("main .spinner")).toHaveCount(0);
    await check(path);
    if (!forms) continue;
    const adds = page.locator("main button.btn:has(.lucide-plus):enabled:visible");
    for (let i = 0; i < (await adds.count()); i++) {
      const words = await adds.nth(i).textContent();
      await adds.nth(i).click();
      const form = page.locator("[role=dialog]:visible").first();
      if (!(await form.waitFor({ timeout: 1000 }).then(() => true, () => false))) break;
      await check(`${path}: ${words}`);
      await page.keyboard.press("Escape");
      await expect(form).toHaveCount(0);
    }
  }
}

const PAGES: [string, string, string[], boolean?][] = [
  ["a project's code", `${P}`, ["", "/-/tree/main", "/-/tree/main/docs", "/-/blob/main/README.md", "/-/blob/main/src/cart.rs", "/-/blame/main/src/cart.rs", "/-/commits/main", "/-/commits/main?view=tree", "/-/branches", "/-/tags", "/-/compare", "/-/compare/main...feature%2Fcheckout"]],
  ["writing a project's code", `${P}/-`, ["/edit/main/README.md", "/new/main", "/delete/main/long.txt", "/ide/main", "/releases", "/releases/new", "/container_registry", "/smart_view"]],
  ["merge requests", `${P}/-/merge_requests`, ["", "?state=merged", "/new", "/1", "/1/commits", "/1/pipelines", "/1/diffs", "/2"]],
  ["pipelines", `${P}/-`, ["/pipelines", "/pipelines/new", "/pipelines/lint", "/pipelines/1", "/pipelines/1?view=timeline", "/pipeline_schedules", "/environments", "/environments/stopped"], true],
  ["a project's security, members and analytics", `${P}/-`, ["/security", "/audit", "/members", "/analytics", "/analytics/ci", "/analytics/coverage"], true],
  ["a project's settings", `${P}/-/settings`, ["", "/general", "/repository", "/merge_requests"], true],
  ["a project's settings for its pipelines and beyond", `${P}/-/settings`, ["/ci_cd", "/automation", "/machine_access", "/integrations"], true],
  ["a group", "/e2e", ["", "/-/analytics", "/-/members", "/-/settings", "/-/settings/general", "/-/settings/organization", "/-/settings/ci_cd", "/-/settings/automation", "/-/settings/machine_access", "/-/settings/integrations"], true],
  ["projects, search and what is new", "", ["/dashboard/projects", "/dashboard/groups", "/explore", "/search?q=cart", "/search?q=cart&scope=code", "/search?q=cart&project_id=e2e%2Fshop", "/search?q=cart&project_id=e2e%2Fshop&in=organization", "/new/project", "/new/group", "/import", "/root"]],
  ["the admin area", "/admin", ["", "/overview", "/health", "/users", "/projects", "/storage", "/runners", "/actions", "/dependency-updates"], true],
  ["the admin area's settings", "/admin", ["/security-scanning", "/ai-review", "/smart-view", "/settings", "/secret-storage", "/jobs", "/backups", "/audit"], true],
  ["your settings", "/profile", ["", "/profile", "/keys", "/gpg_keys", "/tokens", "/assistants", "/security", "/sessions", "/notifications", "/appearance"], true],
];
for (const [what, under, paths, forms] of PAGES)
  test(`${what}: nothing outside the catalogs`, async ({ page }) => {
    test.slow();
    await reads(page, paths.map((x) => under + x), forms);
  });

test("every event of the audit log is a whole sentence, even with none of its details", async ({ page }) => {
  test.skip(isMobile(page), "the sentences are the same on a phone");
  const { event } = JSON.parse(readFileSync(new URL("../src/locales/en/audit.json", import.meta.url), "utf8"));
  const actions = [...new Set(Object.keys(event).map((k) => k.replace(/_(one|many|other)$/, "")))];
  const of = { details: {}, created_at: ago(1), principal_kind: "user", principal_name: "root", target_type: "project", target_id: 1, target_name: name };
  await page.route("**/api/v1/admin/audit", (r) => r.fulfill({ json: actions.map((action, i) => ({ id: i + 1, action, ...of })) }));
  await page.goto("/admin/audit");
  const rows = page.locator("main .list > .item");
  await expect(rows).toHaveCount(actions.length);
  // a value the sentence is not given shows by its name: "{{tag}}"
  expect((await rows.allTextContents()).filter((x) => x.includes("{{"))).toEqual([]);
});

test("a job, a commit and Ctrl+K say nothing outside the catalogs", async ({ page }) => {
  const call = await apiCall(page);
  const { id } = await call("get", `/projects/${encodeURIComponent(P.slice(1))}`);
  const [commit] = await call("get", `/projects/${id}/repository/commits?ref=main`);
  const { jobs } = await call("get", `/projects/${id}/pipelines/1`);
  await reads(page, [`commit/${commit.id}`, ...jobs.map((j: { id: number }) => `jobs/${j.id}`)].map((x) => `${P}/-/${x}`));
  if (isMobile(page)) return;
  const said = answers(page);
  await page.goto(P);
  await expect(page.locator("main h1").first()).toBeAttached();
  await page.keyboard.press("Control+k");
  await expect(page.locator(".palette input")).toBeVisible();
  expect.soft((await plain(page, ".palette", said)).filter((t) => !/^(root|main|e2e|shop|Tab|Web IDE)$/i.test(t))).toEqual([]);
});

test("what a registry holds says nothing outside the catalogs", async ({ page, request }) => {
  const id = `e2e-words-${isMobile(page) ? "m" : "d"}`;
  await push(request, id);
  await pushTo(request, `${name}/${id}`, ["0.1.0"], { chart: true });
  await pushTo(request, `${name}/${id}`, ["1.0.0", "main-e37a083f"]);
  const call = await apiCall(page);
  const { id: project } = await call("get", `/projects/${encodeURIComponent(name)}`);
  const at = async (charts: boolean, path: string) => (await call("get", `/projects/${project}/registry?charts=${charts}`)).repositories.find((r: { name: string }) => r.name === path).id;
  const [image, both, chart] = [await at(false, ""), await at(false, id), await at(true, id)];
  const images = [`new`, image, `${image}/${id}`, both, `${both}?by=sha`, `${both}/main-e37a083f`].map((x) => `container_registry/${x}`);
  await reads(page, [...images, `helm_charts`, `helm_charts/new`, `helm_charts/${chart}`, `helm_charts/${chart}/0.1.0`].map((x) => `${P}/-/${x}`));
  await reads(page, [`python_packages`, `python_packages/new`].map((x) => `${P}/-/${x}`));
});

test.describe("signed out", () => {
  test.use({ storageState: { cookies: [], origins: [] } });
  test("the sign-in pages say nothing outside the catalogs", async ({ page }) => {
    const said = answers(page);
    for (const path of ["/login", "/users/sign_up", "/forgot-password", "/reset-password?token=x", "/verify-email?token=x"]) {
      await page.goto(path);
      await expect(page.locator(".auth-card, h1").first()).toBeVisible();
      expect.soft(await plain(page, "body", said), path).toEqual([]);
    }
  });
});
