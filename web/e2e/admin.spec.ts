import { test, expect, P, isMobile, apiCall } from "./fixtures";
import type { Page } from "@playwright/test";

/** An admin page from the sidebar, where the area lists them (on a phone, on its own page). */
async function adminNav(page: Page, name: string) {
  if (isMobile(page)) await page.goto("/admin");
  await page.locator(isMobile(page) ? ".menu-page" : ".sidebar").getByRole("link", { name, exact: true }).click();
}

// The administrator's views of the instance.

test("admin: overview, storage, jobs and health", async ({ page, errors }) => {
  await page.goto("/admin");
  if (isMobile(page)) await adminNav(page, "Overview");
  await expect(page).toHaveTitle("Overview · Admin area · Forgust");
  await expect(page.locator(".side-facts dt", { hasText: /^Projects$/ })).toBeVisible();
  await expect(page.getByLabel(/Pipelines per day/)).toBeVisible();

  await adminNav(page, "Storage");
  await expect(page.locator(".stat-label", { hasText: /^Git repositories$/ })).toBeVisible();
  // every project is listed (the seed's among them)
  await expect(page.getByRole("link", { name: P.slice(1), exact: true }).first()).toBeVisible();
  await page.getByRole("button", { name: /^(Scan|Scan again)$/ }).click();
  await expect(page.getByText(/^Scanned /)).toBeVisible({ timeout: 20_000 });
  // with what nothing references (a report)
  await expect(page.getByRole("heading", { name: "Not referenced" })).toBeVisible();

  await page.goto("/admin/projects");
  // the order is a menu
  await page.getByRole("combobox", { name: "Sort by" }).click();
  await page.getByRole("option", { name: "Largest first" }).click();
  await expect(page.getByRole("link", { name: P.slice(1), exact: true })).toBeVisible();
  await page.getByRole("navigation", { name: "Show" }).getByRole("button", { name: "Groups", exact: true }).click();
  await expect(page.getByRole("table").getByRole("link", { name: P.slice(1).split("/")[0], exact: true })).toBeVisible();

  await adminNav(page, "Jobs");
  await expect(page.getByText("Failed jobs")).toBeVisible();
  // each task says how often it runs on its own, from the server's schedule
  const task = (name: string) => page.locator(".item", { has: page.getByText(name, { exact: true }) });
  await expect(task("mirror_sweep")).toContainText("Every 5 minutes");
  await expect(task("update_check")).toContainText("Every 6 hours");
  await expect(task("reindex_code")).toContainText("On demand only");
  await page.getByRole("button", { name: "Run cleanup now" }).click();
  await expect(page.getByText("cleanup queued")).toBeVisible();

  // from a page of the area to another, the tab still says which area
  await adminNav(page, "Secret storage");
  await expect(page).toHaveTitle("Secret storage · Admin area · Forgust");
  await adminNav(page, "Health");
  await expect(page).toHaveTitle("Health · Admin area · Forgust");
  for (const name of ["Database", "Blob store", "Git"]) {
    await expect(page.locator(".item", { hasText: name }).getByLabel("OK")).toBeVisible();
  }
  // a check that fails is not the last one's answer
  await page.route(/\/admin\/health$/, (route) => route.fulfill({ status: 503, body: "<h1>no server</h1>" }));
  await page.getByRole("button", { name: "Check again" }).click();
  await expect(page.locator("main .alert.error")).toHaveText("The server could not be reached. Check your connection.", { timeout: 10_000 });
  await expect(page.getByLabel("OK")).toHaveCount(0);
  errors.length = 0;
});

test("admin: a project's storage quota", async ({ page }) => {
  await page.goto("/admin/storage");
  const edit = page.getByRole("button", { name: `Edit Quota of ${P.slice(1)}`, exact: true });
  await edit.click();
  const field = page.getByLabel(`Quota of ${P.slice(1)} (GB)`);
  const save = page.locator("form", { has: field }).getByRole("button", { name: "Save", exact: true });
  await field.fill("1000");
  await save.click();
  await expect(edit).toContainText("1000 GB");
  try {
    await page.goto(`${P}/-/settings/general`);
    await expect(page.getByRole("meter", { name: "This project's quota" })).toBeVisible();
  } finally {
    await page.goto("/admin/storage");
    await edit.click();
    await field.fill("");
    await save.click();
    await expect(edit).toHaveText("—");
  }
});

test("admin: people", async ({ page }) => {
  await page.goto("/admin/users");
  await page.getByRole("button", { name: "Admins", exact: true }).click();
  await expect(page.locator(".admin-user").first()).toContainText("admin");
  await page.locator(".admin-user").first().getByRole("button", { name: /^Actions for / }).click();
  await expect(page.getByRole("menuitem", { name: "Remove admin rights" })).toBeVisible();
  await page.keyboard.press("Escape");
});

// The banner is instance-wide: one run sets it (the mobile run would race this one).
test("admin: the banner", async ({ page }) => {
  test.skip(isMobile(page), "instance-wide setting: desktop run only");
  await page.goto("/admin/settings");
  const banner = page.locator("#banner");
  const text = `Maintenance window ${Date.now() % 100000}`;
  await banner.getByLabel("Message").fill(text);
  // until a day: the end of it, then a time typed over it
  const until = banner.getByRole("group", { name: "Until" });
  await until.getByLabel("Date", { exact: true }).fill("2099-01-02");
  await expect(until.getByLabel("Time", { exact: true })).toHaveValue("23:59");
  const time = until.getByLabel("Time", { exact: true });
  await time.fill("10:30");
  // changed in place, it stays as typed: 10:30 → 1:30 → 11:30, not 01:30 then 01:301
  await time.press("Home");
  await time.press("ArrowRight");
  await time.press("Delete");
  await expect(time).toHaveValue("1:30");
  await time.press("1");
  await expect(time).toHaveValue("11:30");
  // half typed, the form is not sent
  await time.fill("11:3");
  await banner.getByRole("button", { name: "Save", exact: true }).click();
  expect(await time.evaluate((e: HTMLInputElement) => e.validity.valid)).toBe(false);
  await time.fill("11:30");
  await banner.getByRole("button", { name: "Save", exact: true }).click();
  await expect(banner.getByRole("status")).toHaveText("Saved");
  await page.goto("/");
  await expect(page.getByRole("status").filter({ hasText: text })).toBeVisible();
  await page.goto("/admin/settings");
  await expect(until.getByLabel("Date", { exact: true })).toHaveValue("2099-01-02");
  await expect(until.getByLabel("Time", { exact: true })).toHaveValue("11:30");
  await banner.getByRole("button", { name: "Remove the banner" }).click();
  await expect(banner.getByRole("status")).toHaveText("Saved");
  await page.goto("/");
  await expect(page.getByText(text)).toHaveCount(0);
});

// What the server keeps from GitHub is stood in for: the test server asks nobody.
test("admin: a new release is announced until dismissed", async ({ page }) => {
  const version = `99.0.${Date.now() % 100000}`;
  await page.route("**/api/v1/admin/update", (route) =>
    route.fulfill({ json: { current: "0.1.0", available: version, url: "https://example.com/release" } }),
  );
  await page.goto("/");
  const notice = page.locator(".toast.info");
  await expect(notice).toContainText("Update available");
  await expect(notice).toContainText(`Forgust ${version} is available.`);
  await expect(notice.getByRole("link", { name: "View release notes" })).toHaveAttribute("href", "https://example.com/release");
  // the sidebar says so too, next to this server's version (on a phone, the foot of the area's list)
  const side = page.locator(".side-version");
  if (!isMobile(page)) {
    await expect(side).toContainText("v0.1.0");
    await expect(side.getByRole("link", { name: "Update available" })).toHaveAttribute("href", "https://example.com/release");
  }
  // it stays (a toast would be gone by now), until dismissed: then not again for this release
  await page.waitForTimeout(4000);
  await expect(notice).toBeVisible();
  await notice.getByRole("button", { name: "Dismiss" }).click();
  await expect(notice).toHaveCount(0);
  await page.reload();
  await expect(page.getByRole("button", { name: /^Notifications/ })).toBeVisible();
  await expect(notice).toHaveCount(0);
  if (isMobile(page)) await page.goto("/admin");
  await expect(side.getByRole("link", { name: "Update available" })).toBeVisible();
  // administrators can turn the check off
  await page.goto("/admin/settings");
  await expect(page.getByRole("switch", { name: /Check for new releases/ })).toBeVisible();
});

// The Install card asks crates.io, npm and PyPI unless an administrator turns that off: on by
// default, off and on again, each held over a reload.
test("admin: the Install card's registries can be turned off", async ({ page }) => {
  test.skip(isMobile(page), "instance-wide setting: desktop run only");
  await page.goto("/admin/settings#install-card");
  const ask = page.getByRole("switch", { name: "Ask the package registries" });
  await expect(ask).toBeChecked();
  for (const on of [false, true]) {
    await ask.click();
    await expect(ask).toBeChecked({ checked: on });
    // saved once it can be flipped again
    await expect(ask).toBeEnabled();
    await page.reload();
    await expect(ask).toBeChecked({ checked: on });
  }
});

test("admin: the version shows signed out once turned on", async ({ page, browser }) => {
  const admin = await apiCall(page);
  const { version } = await admin("get", "/version");
  const guest = await (await browser.newContext({ storageState: { cookies: [], origins: [] } })).newPage();
  const foot = guest.locator(".auth-foot");
  await guest.goto("/login");
  await expect(foot).toHaveText(/· Forgust$/);
  await page.goto("/admin/settings#releases");
  const show = page.getByRole("switch", { name: /Show the version to people who are not signed in/ });
  await expect(show).not.toBeChecked();
  const saved = page.waitForResponse((r) => r.url().endsWith("/api/v1/admin/settings") && r.request().method() === "PUT");
  await show.click();
  await saved;
  try {
    await guest.reload();
    await expect(foot).toHaveText(`${new URL(guest.url()).host} · Forgust ${version}`);
  } finally {
    await admin("put", "/admin/settings", { ...(await admin("get", "/admin/settings")), show_version_signed_out: false });
  }
  await guest.reload();
  await expect(foot).toHaveText(/· Forgust$/);
});

// Sign-up, once open: the sign-in page offers an account, made on a page of its own and signed in at
// once; closed, that page says whom to ask.
test("admin: open sign-up makes an account from the sign-in page", async ({ page, browser }) => {
  const admin = await apiCall(page);
  const guest = await (await browser.newContext({ storageState: { cookies: [], origins: [] } })).newPage();
  await guest.goto("/login");
  await expect(guest.getByLabel("Username or email")).toBeVisible();
  await expect(guest.getByRole("link", { name: "Create an account" })).toHaveCount(0);
  await guest.goto("/users/sign_up");
  await expect(guest.getByText("Accounts here are made by an administrator: ask one for yours.")).toBeVisible();
  const username = `newcomer${Date.now() % 1_000_000}`;
  await admin("put", "/admin/settings", { ...(await admin("get", "/admin/settings")), signup_enabled: true });
  try {
    await guest.goto("/login");
    // each page is centered in the window by itself (a phone's starts near the top)
    const centered = async () => {
      const [above, below] = await guest.locator(".auth-center").evaluate((e) => [getComputedStyle(e).marginTop, getComputedStyle(e).marginBottom]);
      if (!isMobile(guest)) expect(above).toBe(below);
    };
    await expect(guest.getByRole("link", { name: "Create an account" })).toBeVisible();
    await centered();
    await guest.getByRole("link", { name: "Create an account" }).click();
    await expect(guest.getByRole("heading", { name: "Create your account" })).toBeVisible();
    await centered();
    // the longer form shows whole, without scrolling, in a laptop's window or a phone's
    const size = guest.viewportSize()!;
    for (const height of [780, 730, 660]) {
      await guest.setViewportSize({ width: size.width, height });
      expect(await guest.evaluate(() => document.scrollingElement!.scrollHeight - innerHeight), `scrolls at ${height}`).toBe(0);
    }
    await guest.setViewportSize(size);
    await guest.getByLabel("Username").fill(username);
    await guest.getByLabel("Name", { exact: true }).fill("New Comer");
    await guest.getByLabel("Email").fill(`${username}@example.com`);
    await guest.getByLabel("Password").fill("a long enough password");
    await guest.getByRole("button", { name: "Create account" }).click();
    // signed in, at home
    await expect.poll(async () => (await (await guest.request.get("/api/v1/session")).json()).user?.username).toBe(username);
    await expect(guest).not.toHaveURL(/sign_up|login/);
  } finally {
    await admin("put", "/admin/settings", { ...(await admin("get", "/admin/settings")), signup_enabled: false });
    const made = ((await admin("get", `/admin/users?search=${username}`)) as { id: number; username: string }[]).find((u) => u.username === username);
    if (made) await admin("delete", `/admin/users/${made.id}`);
  }
});

// The admin area's settings pages are sections, as a project's: each form has its Save, grey
// until something changes in it; an address names a section (the palette leads there).
test("admin: a settings page's sections", async ({ page }) => {
  await page.goto("/admin/ai-review#model");
  await expect(page.locator(".settings-section")).toHaveCount(4);
  await expect.poll(() => page.locator("#model").evaluate((e) => Math.round(e.getBoundingClientRect().top))).toBeLessThan(160);
  const reviews = page.locator("#reviews");
  await expect(reviews.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
  await reviews.getByLabel("Comments per review").fill("7");
  await expect(reviews.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
});

test("admin: the secret storage, not set up, then with a key it can't use", async ({ page }) => {
  let answer: object = { connection: null, uses: [], root_key: null, jobs_holding: 0, jobs_unrevoked: 0 };
  await page.route("**/api/v1/admin/secret_storage", (route) => route.fulfill({ json: answer }));
  await page.goto("/admin");
  await adminNav(page, "Secret storage");
  await expect(page.getByRole("heading", { name: "No secret storage is set up" })).toBeVisible();

  answer = {
    connection: { address: "https://bao.example.com:8200", namespace: "", auth: "approle", error: null, millis: 3 },
    uses: [
      { kind: "root_key", on: true, uses: "forgust", error: null },
      { kind: "id_tokens", on: true, uses: "forgust-ci", error: "the secret storage refused (403): permission denied" },
      { kind: "commits", on: false, uses: null, error: null },
    ],
    root_key: { version: 2, since: "2026-12-01T10:00:00Z", loading: false, resealing: true },
    jobs_holding: 1,
    jobs_unrevoked: 0,
  };
  await page.reload();
  await expect(page.getByText("https://bao.example.com:8200")).toBeVisible();
  const use = (name: string) => page.locator(".secret-storage-use", { has: page.locator("strong", { hasText: name }) });
  await expect(use("Root key").locator(".state")).toHaveText("On");
  await expect(use("CI ID tokens").locator(".state")).toHaveText("Failing");
  await expect(use("CI ID tokens")).toContainText("permission denied");
  await expect(use("Signed commits").locator(".state")).toHaveText("Off");
  await expect(page.getByText("Re-encrypting stored secrets")).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test("admin: the actions pipelines use, and one no longer allowed", async ({ page }) => {
  const used = (id: number, full_path: string, digest: string) => ({ id, full_path, digest, last_used_at: "2026-12-20T10:00:00Z" });
  const actions = [
    {
      reference: "actions/setup-node@v7",
      kind: "action",
      url: "https://github.com/actions/setup-node",
      allowed: true,
      projects: 3,
      last_used_at: "2026-12-20T10:00:00Z",
      used_by: [used(1, "e2e/shop", "a".repeat(40)), used(2, "e2e/blog", "b".repeat(40))],
    },
    { reference: "docker://ghcr.io/acme/a-rather-long-name-of-an-image/lint:1", kind: "image", url: null, allowed: false, projects: 1, last_used_at: "2026-12-20T10:00:00Z", used_by: [used(1, "e2e/shop", `sha256:${"c".repeat(64)}`)] },
  ];
  await page.route("**/api/v1/admin/actions*", (route) => {
    const search = new URL(route.request().url()).searchParams.get("search") ?? "";
    return route.fulfill({ json: { default_source: "https://github.com", allowed_sources: ["github.com/actions"], kept_days: 90, actions: actions.filter((a) => a.reference.includes(search)) } });
  });
  await page.goto("/admin");
  await adminNav(page, "Actions");
  await expect(page.getByText("github.com/actions", { exact: true })).toBeVisible();
  const row = (name: string) => page.locator("tbody tr", { hasText: name });
  await expect(row("setup-node").getByText("Not allowed")).toHaveCount(0);
  await expect(row("ghcr.io").getByText("Not allowed")).toBeVisible();
  await row("setup-node").getByText("3 projects").click();
  await expect(row("setup-node").getByRole("link", { name: "e2e/blog" })).toBeVisible();
  await expect(row("setup-node")).toContainText("bbbbbbbb");
  await expect(row("setup-node")).toContainText("and 1 more");
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  await page.getByPlaceholder("Action, commit or project").fill("nothing-like-it");
  await expect(page.getByText("No action matches “nothing-like-it”.")).toBeVisible();
});
