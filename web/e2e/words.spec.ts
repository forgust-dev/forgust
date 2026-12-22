import type { Page } from "@playwright/test";
import { test, expect, isMobile, P } from "./fixtures";

// The translated pages, in the test language (src/pseudo.ts): its words are all in accents, so
// what shows in plain letters is not in the catalogs. A page goes here once it is translated,
// with everything it can say: the answers below fill what the seeded data leaves empty.
// `npm run words` reads the code for the same thing.

/** Plain words that are right: names, each language in its own, and what `Intl` writes (it has no test language). */
const FINE = [/\b(Forgust|Ctrl|ghost|localhost|English|Français|[AP]M)\b/g, /\b\d+\s(minutes?|hours?|days?|months?|years?) ago\b/g];

/** The strings the API answered with, longest first: names, titles, what the server says. A state
 *  or a kind among them is a word the page has to say in its own language. */
function answers(page: Page) {
  const said = new Set<string>();
  const keep = (v: unknown, key = "") => {
    if (Array.isArray(v)) for (const x of v) keep(x, key);
    else if (v && typeof v === "object") for (const [k, x] of Object.entries(v)) keep(x, k);
    else if (typeof v === "string" && /[a-z]{2}/i.test(v) && !/state|status|kind|type|role|visibility|action/.test(key)) said.add(v);
  };
  const reading: Promise<void>[] = [];
  page.on("response", (r) => {
    if (r.url().includes("/api/v1/") && r.headers()["content-type"]?.includes("json")) reading.push(r.json().then((v) => keep(v), () => {}));
  });
  return async () => {
    await Promise.all(reading);
    return [...said].sort((a, b) => b.length - a.length);
  };
}

/** What `within` shows, or says on hover and to screen readers, in plain letters. */
async function plain(page: Page, within: string, data: string[]) {
  const texts = await page.evaluate((within) => {
    const out: string[] = [];
    for (const root of document.querySelectorAll(within)) {
      const walk = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
      for (let n: Node | null = root; n; n = walk.nextNode()) {
        if (n instanceof Text) {
          if (!n.parentElement?.closest("style, script")) out.push(n.data);
        } else if (n instanceof Element) for (const a of ["title", "aria-label", "placeholder", "alt", "aria-valuetext", "aria-description"]) if (n.hasAttribute(a)) out.push(n.getAttribute(a)!);
      }
    }
    return out;
  }, within);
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
  expect.soft(await plain(page, "body", await said())).toEqual([]);
  // the done to-dos, then what an empty Home says
  await page.locator("#todos .link-btn").first().click();
  await expect(page.getByText("Task 5")).toBeVisible();
  expect.soft(await plain(page, "body", await said())).toEqual([]);

  await page.unrouteAll();
  await page.route("**/api/v1/user/work", (r) => r.fulfill({ json: { todos_pending: 0, review_requests: [], your_merge_requests: [], assigned_merge_requests: [], assigned_issues: [] } }));
  await page.route(/\/user\/todos\?/, (r) => r.fulfill({ json: [] }));
  await page.route(/\/user\/projects(\?|$)/, (r) => r.fulfill({ json: [] }));
  await page.goto("/");
  await expect(page.locator(".list-page h1").first()).toBeVisible();
  await expect(page.locator(".list-page .spinner")).toHaveCount(0);
  expect.soft(await plain(page, "body", await said())).toEqual([]);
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
  const frame = ".sidebar, .bottom-bar, header.topbar";
  for (; round < rounds.length; round++) {
    await page.goto(P);
    await expect(page.locator(isMobile(page) ? ".bottom-bar" : ".sidebar .side-note").first()).toBeVisible();
    expect.soft(await plain(page, frame, await said()), `notes, round ${round + 1}`).toEqual([]);
  }
  for (const path of [`${P}/-/issues`, `${P}/-/branches`, `${P}/-/settings`, "/e2e", "/e2e/-/settings", "/admin", "/profile", "/dashboard/projects"]) {
    await page.goto(path);
    await expect(page.locator("main h1, main h2").first()).toBeAttached();
    expect.soft(await plain(page, frame, await said()), path).toEqual([]);
  }
  // what opens from the top bar
  await page.goto("/");
  for (const button of [page.locator(".avatar-btn"), page.locator("header.topbar .lucide-plus").locator(".."), page.locator("header.topbar .lucide-bell").locator("..")]) {
    await button.click();
    await page.waitForTimeout(250);
    expect.soft(await plain(page, "body", await said())).toEqual([]);
    await page.keyboard.press("Escape");
  }
});

test.describe("signed out", () => {
  test.use({ storageState: { cookies: [], origins: [] } });
  test("the sign-in pages say nothing outside the catalogs", async ({ page }) => {
    const said = answers(page);
    for (const path of ["/login", "/users/sign_up", "/forgot-password", "/reset-password?token=x", "/verify-email?token=x"]) {
      await page.goto(path);
      await expect(page.locator(".auth-card, h1").first()).toBeVisible();
      expect.soft(await plain(page, "body", await said()), path).toEqual([]);
    }
  });
});
