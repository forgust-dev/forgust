import type { CDPSession, Locator, Page } from "@playwright/test";
import { test, expect, P, at, freshProject, isMobile } from "./fixtures";

// The menu of a phone (shell/Phone.tsx): a bar at the bottom, a section's own pages as tabs at the top of each,
// or as a list for the settings; an entry held shows them over the bar, and the finger slides to one.

test.beforeEach(({ page }) => test.skip(!isMobile(page), "a phone's menu"));

const bar = (page: Page) => page.locator(".bottom-bar");
// an entry's name goes on with what it has to say, if anything ("Issues: 1 assigned to you")
const entry = (page: Page, name: string) => bar(page).getByRole("link", { name: new RegExp(`^${name}( ?:|$)`) });
const held = (page: Page) => page.locator(".held-pages.open");
const tabs = (page: Page) => page.locator(".page-tabs a");

/** A finger on the screen: `down` on something, `to` something else (or a point), `up`. */
class Finger {
  private x = 0;
  private y = 0;
  private constructor(
    private page: Page,
    private cdp: CDPSession,
  ) {}
  static of = async (page: Page) => new Finger(page, await page.context().newCDPSession(page));
  private send = (type: "touchStart" | "touchMove" | "touchEnd") => this.cdp.send("Input.dispatchTouchEvent", { type, touchPoints: type === "touchEnd" ? [] : [{ x: this.x, y: this.y }] });
  private async middle(of: Locator) {
    const b = (await of.boundingBox())!;
    return { x: b.x + b.width / 2, y: b.y + b.height / 2 };
  }
  async down(on: Locator) {
    ({ x: this.x, y: this.y } = await this.middle(on));
    await this.send("touchStart");
  }
  /** as a finger goes: by small steps */
  async to(where: Locator | { x: number; y: number }) {
    const end = "x" in where ? where : await this.middle(where);
    const from = { x: this.x, y: this.y };
    for (let i = 1; i <= 6; i++) {
      this.x = from.x + ((end.x - from.x) * i) / 6;
      this.y = from.y + ((end.y - from.y) * i) / 6;
      await this.send("touchMove");
      await this.page.waitForTimeout(16);
    }
  }
  up = () => this.send("touchEnd");
}

test("the bar has a project's sections, and each of their pages the others as tabs", async ({ page }) => {
  await page.goto("/dashboard/projects");
  // outside a project, the main ones, and no other menu
  await expect(bar(page).getByRole("link")).toHaveText(["Home", "Projects", "Organizations", "Explore", "Admin"]);
  await expect(entry(page, "Projects")).toHaveAttribute("aria-current", "page");
  await expect(page.locator(".sidebar, .dash-tabs")).toHaveCount(0);
  await page.locator(".page").getByRole("link", { name: P.slice(1) }).click();
  await at(page, P);

  await expect(bar(page).locator(".bottom-bar-label")).toHaveText(["Overview", "Code", "Issues", "MR", "Pipelines", "More"]);
  await expect(page.locator(".page-tabs")).toHaveCount(0);
  await entry(page, "Code").click();
  await at(page, `${P}/-/tree/main`);
  await expect(tabs(page).filter({ hasText: "Files" })).toHaveAttribute("aria-current", "page");
  await tabs(page).filter({ hasText: "Branches" }).click();
  await at(page, `${P}/-/branches`);
  await expect(page.locator(".page-tabs a.active")).toHaveText("Branches");
  await expect(entry(page, "Code")).toHaveAttribute("aria-current", "page");
  // the tab names the page: its title is for assistive tech
  await expect(page.getByRole("heading", { level: 1, name: "Branches" })).toHaveClass("visually-hidden");

  // what one opens from a page has no tabs, its section still lit; lit, it leads back to the list
  await page.goto(`${P}/-/tree/main/src`);
  await page.getByRole("link", { name: "cart.rs", exact: true }).click();
  await expect(page.locator(".code-line").first()).toBeVisible();
  await expect(page.locator(".page-tabs")).toHaveCount(0);
  await entry(page, "Code").click();
  await at(page, /\/-\/tree\/main$/);

  // on a page already, its entry leads to its top
  await page.goto(`${P}/-/tree/main`);
  await expect(tabs(page).first()).toBeVisible();
  await page.evaluate(() => (document.body.style.minHeight = "4000px"));
  await page.evaluate(() => window.scrollTo(0, 900));
  await entry(page, "Code").click();
  await expect.poll(() => page.evaluate(() => window.scrollY)).toBe(0);

  // More: the other sections, in words
  await bar(page).getByRole("button", { name: /^More/ }).click();
  const sheet = page.getByRole("dialog", { name: "More in Shop" });
  await expect(sheet.getByRole("link", { name: "Settings" })).toBeInViewport();
  await page.keyboard.press("Escape");
  await expect(sheet.getByRole("link", { name: "Settings" })).not.toBeInViewport();
});

test("an entry held shows its pages: the finger slides to one, and lifts there", async ({ page }) => {
  await page.goto(P);
  await expect(page.locator(".page-head h1")).toBeVisible();
  const finger = await Finger.of(page);
  const issues = entry(page, "Issues");

  await finger.down(issues);
  await expect(held(page).getByRole("link")).toHaveText([/^Issues/, /^Milestones/, /^Labels/]);
  await finger.to(held(page).getByRole("link", { name: "Labels" }));
  await expect(held(page).locator(".over")).toHaveText("Labels");
  await finger.to(held(page).getByRole("link", { name: "Milestones" }));
  await expect(held(page).locator(".over")).toHaveText(/^Milestones/);
  await finger.up();
  await at(page, `${P}/-/milestones`);
  await expect(held(page)).toHaveCount(0);
  await expect(page.locator(".page-tabs a.active")).toHaveText(/^Milestones/);

  // lifted elsewhere, or after going nowhere: nothing is opened
  await finger.down(issues);
  await expect(held(page)).toBeVisible();
  await finger.to({ x: 200, y: 300 });
  await expect(page.locator(".over")).toHaveCount(0);
  await finger.up();
  await expect(held(page)).toHaveCount(0);
  await finger.down(entry(page, "Code"));
  await expect(held(page).getByRole("link", { name: "Files" })).toBeVisible();
  await finger.up();
  await page.waitForTimeout(300);
  await at(page, `${P}/-/milestones`);
  // they stay then, to be tapped; a tap beside them closes them, and only that
  await expect(held(page)).toBeVisible();
  await page.touchscreen.tap(200, 300);
  await expect(held(page)).toHaveCount(0);
  await finger.down(entry(page, "Code"));
  await expect(held(page)).toBeVisible();
  await finger.up();
  await held(page).getByRole("link", { name: "Tags" }).tap();
  await at(page, `${P}/-/tags`);
  await expect(held(page)).toHaveCount(0);

  // a tap goes to the section, as ever; a finger that slides before the time holds nothing
  await issues.tap();
  await at(page, `${P}/-/issues`);
  await finger.down(entry(page, "Code"));
  await finger.to({ x: 200, y: 700 });
  await page.waitForTimeout(500);
  await expect(held(page)).toHaveCount(0);
  await finger.up();
  await at(page, `${P}/-/issues`);

  // More holds the other sections; one without pages holds nothing
  await finger.down(bar(page).getByRole("button", { name: /^More/ }));
  await expect(held(page).getByRole("link", { name: "Settings" })).toBeVisible();
  await finger.to(held(page).getByRole("link", { name: "Members" }));
  await finger.up();
  await at(page, `${P}/-/members`);
  await expect(page.getByRole("dialog", { name: "More in Shop" })).toHaveCount(0);
  await finger.down(entry(page, "Overview"));
  await page.waitForTimeout(500);
  await expect(held(page)).toHaveCount(0);
  await finger.up();
});

test("the settings open on the list of their pages, and each of those leads back to it", async ({ page }) => {
  await page.goto(`${P}/-/settings`);
  const list = page.locator(".menu-page");
  await expect(list.locator("strong")).toHaveText(["General", "Repository", "Merge requests", "CI/CD", "Automation", "Machine access", "Integrations"]);
  await expect(page).toHaveTitle(`Settings · ${P.slice(1)} · Forgust`);
  await list.getByRole("link", { name: /^General/ }).click();
  await at(page, `${P}/-/settings/general`);
  await expect(page.getByRole("heading", { name: "General settings" })).toBeVisible();
  await page.getByRole("link", { name: "Settings", exact: true }).and(page.locator(".phone-back")).click();
  await at(page, /\/-\/settings$/);
  await expect(list).toBeVisible();
  // an address that says a section of the first of them opens it there
  await page.goto(`${P}/-/settings#danger-zone`);
  await expect(page.locator("#danger-zone")).toBeInViewport();
  await expect(page.locator(".phone-back")).toHaveText("Settings");

  await page.goto("/profile");
  await expect(page).toHaveTitle("Your settings · Forgust");
  await list.getByRole("link", { name: "SSH keys" }).click();
  await at(page, "/profile/keys");
  await expect(page.locator(".phone-back")).toHaveText("Your settings");
});

test("what is typed in the settings is not lost: sliding to a page asks, holding does not, a narrower window keeps it", async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 800 });
  await page.goto(`${P}/-/settings`);
  const about = page.getByRole("textbox", { name: "Description" });
  await about.fill("not saved yet");
  // the window gets a phone's width: the form stays, at its own address, with the way to the list
  await page.setViewportSize({ width: 390, height: 844 });
  await at(page, `${P}/-/settings/general`);
  await expect(page.locator(".phone-back")).toHaveText("Settings");
  await expect(about).toHaveValue("not saved yet");

  const leaves = page.getByRole("alertdialog", { name: "Leave without saving?" });
  // with a mouse too, whose button lifted is a click wherever it is
  const over = async (on: Locator) => {
    const b = (await on.boundingBox())!;
    await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2, { steps: 4 });
  };
  await over(entry(page, "Issues"));
  await page.mouse.down();
  await expect(held(page)).toBeVisible();
  await page.mouse.up();
  await page.waitForTimeout(200);
  await expect(leaves).toHaveCount(0);
  await page.mouse.down();
  await expect(held(page)).toBeVisible();
  await over(held(page).getByRole("link", { name: "Labels" }));
  await expect(held(page).locator(".over")).toHaveText("Labels");
  await page.mouse.up();
  await expect(leaves).toBeVisible();
  await expect(held(page)).toHaveCount(0);
  await leaves.getByRole("button", { name: "Cancel" }).click();
  await at(page, `${P}/-/settings/general`);
  await expect(about).toHaveValue("not saved yet");
  await page.locator(".phone-back").click();
  await leaves.getByRole("button", { name: "Leave the page" }).click();
  await at(page, /\/-\/settings$/);
  await expect(page.locator(".menu-page")).toBeVisible();
});

test("the page on screen, chosen again: its top, More closed, nothing more to go back through", async ({ page }) => {
  await page.goto(`${P}/-/issues`);
  await expect(tabs(page).first()).toBeVisible();
  const steps = () => page.evaluate(() => window.history.length);
  const before = await steps();
  const sheet = page.getByRole("dialog", { name: "More in Shop" });
  await bar(page).getByRole("button", { name: /^More/ }).click();
  await expect(sheet.getByRole("link", { name: "Settings" })).toBeInViewport();
  await entry(page, "Issues").click();
  await expect(sheet.getByRole("link", { name: "Settings" })).not.toBeInViewport();
  await page.evaluate(() => (document.body.style.minHeight = "4000px"));
  await page.evaluate(() => window.scrollTo(0, 900));
  const finger = await Finger.of(page);
  await finger.down(entry(page, "Issues"));
  await finger.to(held(page).getByRole("link", { name: "Issues" }));
  await finger.up();
  await expect.poll(() => page.evaluate(() => window.scrollY)).toBe(0);
  await expect(held(page)).toHaveCount(0);
  await at(page, `${P}/-/issues`);
  expect(await steps()).toBe(before);
});

test("a list under its section's tabs: its states are chips, its main action ends the row of its filters", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "chips", { "README.md": "# Chips\n" });
  try {
    await api("post", `/projects/${project.id}/labels`, { name: "bug", color: "#d73a4a", description: "" });
    await page.goto(`${web}/-/issues`);
    const add = page.getByRole("link", { name: "New issue", exact: true });
    const search = page.getByRole("searchbox", { name: "Filter by title or #number" });
    const [a, s] = [(await add.boundingBox())!, (await search.boundingBox())!];
    expect(a.y).toBeCloseTo(s.y, 0);
    expect(a.x + a.width).toBeGreaterThan(s.x + s.width);
    expect(a.width).toBe(a.height);
    // nothing sticks out of the screen, in any of the pages
    for (const path of ["issues", "milestones", "labels", "merge_requests", "pipelines", "pipeline_schedules", "releases", "environments", "branches", "tags", "settings"]) {
      await page.goto(`${web}/-/${path}`);
      await expect(page.locator("main h1").first()).toBeAttached();
      expect.soft(await page.evaluate(() => document.documentElement.scrollWidth), path).toBe(390);
    }
  } finally {
    await remove();
  }
});
