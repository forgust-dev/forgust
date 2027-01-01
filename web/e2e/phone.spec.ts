import { readdirSync } from "node:fs";
import type { CDPSession, Locator, Page } from "@playwright/test";
import { test, expect, P, at, freshProject, isMobile } from "./fixtures";

// The menu of a phone (shell/Phone.tsx): a bar at the bottom, whose entries of several pages show them over it
// as they are touched, for the finger to tap one or to slide to it; the settings' are a list, at an address.

test.beforeEach(({ page }) => test.skip(!isMobile(page), "a phone's menu"));

const bar = (page: Page) => page.locator(".bottom-bar");
const labels = (page: Page) => page.locator(".bottom-bar > .bottom-bar-item .bottom-bar-label");
// an entry's name goes on with what it has to say, if anything ("Issues: v1.1 is late"): one that leads to its page is
// a link, one that holds several a button
const entry = (page: Page, name: string) => page.locator(".bottom-bar > .bottom-bar-item").filter({ hasText: new RegExp(`^${name}(:|$)`) });
const shown = (page: Page) => page.locator(".bar-pages.open");
const pages = (page: Page) => shown(page).locator(".bottom-bar-label");
const LANGUAGES = readdirSync(new URL("../src/locales/", import.meta.url));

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

test("the bar has a project's sections: one of several pages shows them as it is touched", async ({ page }) => {
  await page.goto("/dashboard/projects");
  // outside a project, the main ones, and no other menu
  await expect(bar(page).getByRole("link")).toHaveText(["Home", "Projects", "Organizations", "Explore", "Admin"]);
  await expect(entry(page, "Projects")).toHaveAttribute("aria-current", "page");
  await expect(page.locator(".sidebar, .dash-tabs")).toHaveCount(0);
  await page.locator(".page").getByRole("link", { name: P.slice(1) }).click();
  await at(page, P);

  await expect(labels(page)).toHaveText(["Code", "Issues", "MR", "Pipelines", "More"]);
  await entry(page, "Code").tap();
  await expect(pages(page)).toHaveText(["Files", "Smart View", "Commits", "Branches", "Tags"]);
  await at(page, new RegExp(`^${P}$`));
  // another one's take their place; touched again, they go
  await entry(page, "Issues").tap();
  await expect(pages(page)).toHaveText(["Issues", "Milestones", "Labels"]);
  await entry(page, "Issues").tap();
  await expect(shown(page)).toHaveCount(0);
  await entry(page, "Code").tap();
  await shown(page).getByRole("link", { name: "Branches" }).tap();
  await at(page, `${P}/-/branches`);
  await expect(shown(page)).toHaveCount(0);
  await expect(entry(page, "Code")).toHaveClass(/active/);
  await expect(page.getByRole("heading", { level: 1, name: "Branches" })).toBeVisible();
  // one page alone: its entry leads there
  await entry(page, "MR").tap();
  await at(page, `${P}/-/merge_requests`);
  await expect(entry(page, "MR")).toHaveAttribute("aria-current", "page");

  // More: the others' pages, under their names, all at once
  await entry(page, "More").tap();
  await expect(shown(page).locator(".bar-run").first().locator(".bottom-bar-label")).toHaveText(["Overview", "Analytics", "Members", "Settings"]);
  await expect(shown(page).getByRole("group", { name: "Deploy" }).getByRole("link")).toHaveText([/^Releases/, /^Environments/]);
  await expect(shown(page).getByRole("group", { name: "Security" }).getByRole("link")).toHaveText([/^Findings/, /^Audit log/]);
  await shown(page).getByRole("link", { name: "Overview" }).tap();
  await at(page, new RegExp(`^${P}$`));
  await expect(entry(page, "More")).toHaveClass(/active/);

  // the same with a keyboard
  await entry(page, "Issues").focus();
  await page.keyboard.press("Enter");
  await expect(entry(page, "Issues")).toHaveAttribute("aria-expanded", "true");
  await page.keyboard.press("Tab");
  await page.keyboard.press("Tab");
  await expect(shown(page).getByRole("link", { name: "Milestones" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(shown(page)).toHaveCount(0);
  await expect(entry(page, "Issues")).toBeFocused();
});

test("a finger slides from an entry to one of its pages, and lifts there", async ({ page }) => {
  await page.goto(P);
  await expect(page.locator(".page-head h1")).toBeVisible();
  const finger = await Finger.of(page);

  await finger.down(entry(page, "Issues"));
  await expect(shown(page)).toHaveCSS("opacity", "1");
  await finger.to(shown(page).getByRole("link", { name: "Labels" }));
  await expect(shown(page).locator(".over")).toHaveText("Labels");
  await finger.to(shown(page).getByRole("link", { name: "Milestones" }));
  await expect(shown(page).locator(".over")).toHaveText(/^Milestones/);
  await finger.up();
  await at(page, `${P}/-/milestones`);
  await expect(shown(page)).toHaveCount(0);

  // lifted elsewhere: nothing is opened
  await finger.down(entry(page, "Issues"));
  await expect(shown(page)).toBeVisible();
  await finger.to({ x: 200, y: 300 });
  await expect(page.locator(".over")).toHaveCount(0);
  await finger.up();
  await expect(shown(page)).toHaveCount(0);
  await at(page, `${P}/-/milestones`);

  // lifted where it was, they stay: a tap beside them closes them, and only that
  await finger.down(entry(page, "Code"));
  await page.waitForTimeout(500);
  await finger.up();
  await expect(shown(page)).toBeVisible();
  const create = page.getByRole("link", { name: "New milestone" });
  await create.tap();
  await expect(shown(page)).toHaveCount(0);
  await page.waitForTimeout(300);
  await at(page, new RegExp(`^${P}/-/milestones$`));
  await create.tap();
  await at(page, `${P}/-/milestones/new`);

  // More's, wherever they are
  await finger.down(entry(page, "More"));
  await expect(shown(page)).toHaveCSS("opacity", "1");
  await finger.to(shown(page).getByRole("link", { name: "Environments" }));
  await finger.up();
  await at(page, `${P}/-/environments`);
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

test("what is typed in the settings is not lost: sliding to a page asks, opening its menu does not, a narrower window keeps it", async ({ page }) => {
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
  await entry(page, "Issues").click();
  await expect(shown(page)).toBeVisible();
  await page.waitForTimeout(200);
  await expect(leaves).toHaveCount(0);
  await entry(page, "Issues").click();
  await expect(shown(page)).toHaveCount(0);
  await over(entry(page, "Issues"));
  await page.mouse.down();
  await expect(shown(page)).toHaveCSS("opacity", "1");
  await over(shown(page).getByRole("link", { name: "Labels" }));
  await expect(shown(page).locator(".over")).toHaveText("Labels");
  await page.mouse.up();
  await expect(leaves).toBeVisible();
  await expect(shown(page)).toHaveCount(0);
  await leaves.getByRole("button", { name: "Cancel" }).click();
  await at(page, `${P}/-/settings/general`);
  await expect(about).toHaveValue("not saved yet");
  await page.locator(".phone-back").click();
  await leaves.getByRole("button", { name: "Leave the page" }).click();
  await at(page, /\/-\/settings$/);
  await expect(page.locator(".menu-page")).toBeVisible();
});

test("the page on screen, chosen again: its top, nothing more to go back through", async ({ page }) => {
  await page.goto(`${P}/-/issues`);
  await expect(page.getByRole("heading", { level: 1, name: "Issues" })).toBeVisible();
  const steps = () => page.evaluate(() => window.history.length);
  const before = await steps();
  await page.evaluate(() => (document.body.style.minHeight = "4000px"));
  await page.evaluate(() => window.scrollTo(0, 900));
  await entry(page, "Issues").tap();
  await shown(page).getByRole("link", { name: "Issues" }).tap();
  await expect.poll(() => page.evaluate(() => window.scrollY)).toBe(0);
  await expect(shown(page)).toHaveCount(0);
  await at(page, `${P}/-/issues`);
  expect(await steps()).toBe(before);
});

test("nothing sticks out of a phone's screen, in any of a project's pages", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "narrow", { "README.md": "# Narrow\n" });
  try {
    await api("post", `/projects/${project.id}/labels`, { name: "bug", color: "#d73a4a", description: "" });
    for (const path of ["issues", "milestones", "labels", "merge_requests", "pipelines", "pipeline_schedules", "releases", "environments", "branches", "tags", "settings"]) {
      await page.goto(`${web}/-/${path}`);
      await expect(page.locator("main h1").first()).toBeVisible();
      expect.soft(await page.evaluate(() => document.documentElement.scrollWidth), path).toBe(390);
    }
    // all that More holds in reach on the smallest one, on its side and on half a screen, in each language's words
    const more = page.locator("[data-menu=more]");
    for (const language of LANGUAGES) {
      await page.evaluate((l) => localStorage.setItem("forgust.language", JSON.stringify(l)), language);
      await page.reload();
      for (const [width, height] of [[320, 568], [844, 390], [360, 420]]) {
        await page.setViewportSize({ width, height });
        await more.tap();
        await expect(shown(page)).toHaveCSS("opacity", "1");
        for (const it of await shown(page).getByRole("link").all()) await expect(it).toBeInViewport({ ratio: 1 });
        expect.soft(await shown(page).evaluate((e) => e.scrollWidth - e.clientWidth), `${language}, ${width} px`).toBe(0);
        await more.tap();
      }
    }
  } finally {
    await remove();
  }
});
