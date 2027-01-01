import type { Page } from "@playwright/test";
import { at, expect, freshProject, isMobile, test } from "./fixtures";

/** The day so many days from now, by the browser's clock: `YYYY-MM-DD`. */
const day = (page: Page, days: number) =>
  page.evaluate((n) => {
    const d = new Date();
    d.setDate(d.getDate() + n);
    return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  }, days);

/** Nothing on the page is wider than its window. */
const fits = (page: Page) => expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);

test("milestones, as a path then as a calendar: what is closed, late, to come, and what is left in each", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "path", { "README.md": "# Path\n" });
  try {
    const p = `/projects/${project.id}`;
    const made = async (title: string, start: number | null, due: number | null, description = "") =>
      (await api("post", `${p}/milestones`, { title, description, start_date: start === null ? null : await day(page, start), due_date: due === null ? null : await day(page, due) })) as { id: number };
    const v1 = await made("v1.0", -90, -60);
    const v2 = await made("v1.1", -60, -12, "## Goal\n\nDiscounts and **search**, at [last](https://example.com)\n\nThen the rest.");
    const v3 = await made("v1.2", -2, 30);
    await made("v2.0", null, 45);
    const done = await made("Docs", null, 5);
    await made("Someday", null, null);
    await api("put", `${p}/milestones/${v1.id}`, { state: "closed" });
    const issue = async (title: string, milestone_id: number, closed = false) => {
      const i = await api("post", `${p}/issues`, { title, milestone_id });
      if (closed) await api("put", `${p}/issues/${i.iid}`, { state_event: "close" });
    };
    await issue("Search the catalog", v2.id, true);
    await issue("Total is off by one cent", v2.id);
    await issue("Write the guide", done.id, true);
    for (let n = 1; n <= 8; n++) await issue(`Checkout ${n}`, v3.id);
    await api("post", `${p}/repository/commits`, { branch: "vat", start_branch: "main", commit_message: "Round it", actions: [{ action: "create", file_path: "vat.md", content: "x\n" }] });
    const mr = await api("post", `${p}/merge_requests`, { source_branch: "vat", title: "Fix VAT rounding" });
    await api("put", `${p}/merge_requests/${mr.iid}`, { milestone_id: v2.id });

    // the path: the last closed one, what is late, today, what comes by its date, what has none
    await page.goto(`${web}/-/milestones`);
    const stops = page.locator(".road > li");
    await expect(stops).toHaveText([/^v1\.0Closed/, /^v1\.112 days late/, /^Today/, /^DocsEverything is done/, /^v1\.2Due in 30 days/, /^v2\.0Due in 45 days/, /^SomedayNo due date/]);
    const late = stops.filter({ hasText: "v1.1" });
    await expect(late.locator(".stop-says")).toHaveText("Discounts and search, at last");
    await expect(late.locator(".ms-parts-key li")).toHaveText(["1 done", "1 in progress", "1 to do"]);
    // the one due first shows what is left in it: its merge request, the closest to done, then its issue
    await expect(late.locator(".ms-items .item")).toHaveText([/Fix VAT rounding.*!1$/, /Total is off by one cent.*#2$/]);
    // the others at a click, a few rows and the way to them all
    const next = stops.filter({ hasText: "v1.2" });
    await expect(next.locator(".ms-items")).toHaveCount(0);
    await next.getByRole("button", { name: "8 left in v1.2" }).click();
    await expect(next.locator(".ms-items .item")).toHaveCount(7);
    await expect(next.getByRole("link", { name: "And 2 more" })).toHaveAttribute("href", `${web}/-/milestones/${v3.id}`);
    await fits(page);
    // one with everything done closes from there, and is then where the path comes from
    await page.getByRole("button", { name: "Close Docs" }).click();
    await expect(stops).toHaveText([/^DocsClosed.*See all 2 closed milestones$/, /^v1\.1/, /^Today/, /^v1\.2/, /^v2\.0/, /^Someday/]);
    await page.getByRole("link", { name: "See all 2 closed milestones" }).click();
    await expect(stops).toHaveText([/^DocsClosed/, /^v1\.0Closed/]);

    // the same on a calendar, chosen once: each from the day it starts to the day it is due, by that day
    await page.getByRole("radio", { name: "Calendar" }).click();
    await expect(page).toHaveURL(/state=closed&view=calendar$/);
    await page.goto(`${web}/-/milestones`);
    const calendar = page.locator(".ms-cal");
    await expect(calendar.locator(".ms-cal-box li")).toHaveText([/^v1\.1\s*12 days late.*1 of 3 done$/s, /^Docs\s*Closed\s*Due /, /^v1\.2\s*Due in 30 days.*0 of 8 done$/s, /^v2\.0/], { useInnerText: true });
    await expect(calendar.locator(".ms-cal-rest li")).toHaveText([/^SomedayNo due date/]);
    const now = (await calendar.locator(".now").first().boundingBox())!.x;
    const bar = async (title: string) => (await calendar.locator("li", { hasText: title }).locator(".ms-cal-bar").boundingBox())!;
    const [v11, v12, v20] = [await bar("v1.1"), await bar("v1.2"), await bar("v2.0")];
    expect(v11.x + v11.width).toBeLessThan(now);
    expect(v12.x).toBeLessThan(now);
    expect(v12.x + v12.width).toBeGreaterThan(now);
    expect(v20.x + v20.width).toBeGreaterThan(v12.x + v12.width);
    await expect(calendar.locator("li", { hasText: "v1.1" }).locator(".ms-cal-bar")).toHaveClass(/late/);
    // neither today's line nor the end of its bar ever crosses the words: they are in the bar, or beside it
    const wordsStand = async () => {
      const today = (await calendar.locator(".now").first().boundingBox())!.x;
      for (const words of await calendar.locator(".ms-cal-says").all()) {
        const says = await words.textContent().then(String);
        const box = (await words.boundingBox())!;
        const drawn = (await words.locator("xpath=preceding-sibling::a[contains(@class, 'ms-cal-bar')]").boundingBox())!;
        const [from, to] = [box.x, box.x + box.width];
        expect(from > today || to < today, says).toBe(true);
        expect((from >= drawn.x && to <= drawn.x + drawn.width) || from >= drawn.x + drawn.width || to <= drawn.x, says).toBe(true);
      }
    };
    await wordsStand();
    // one due on the last day of a month, its bar too short for them: on a phone they have no room after it, and stand before it
    const end = await page.evaluate(() => {
      const d = new Date();
      return Math.round((Date.UTC(d.getFullYear(), d.getMonth() + 3, 0) - Date.UTC(d.getFullYear(), d.getMonth(), d.getDate())) / 864e5);
    });
    const last = await made("Month end", end - 20, end);
    await issue("At the very end", last.id);
    await page.reload();
    await expect(calendar.locator("li", { hasText: "Month end" })).toContainText("0 of 1 done");
    await wordsStand();
    await fits(page);
    await api("delete", `${p}/milestones/${last.id}`);

    // one closed with work left is drawn as it was left, and one of a single day is that day
    await api("put", `${p}/milestones/${v2.id}`, { state: "closed" });
    const release = await made("Release day", 20, 20);
    await page.reload();
    const drawn = (title: string) => calendar.locator("li", { hasText: title }).locator(".ms-cal-bar");
    await expect(drawn("Release day")).not.toHaveClass(/nostart/);
    await expect(drawn("v1.1").locator("i")).toHaveAttribute("style", /width: 33\.3/);
    await expect(calendar.locator("li", { hasText: "v1.1" })).toContainText("1 of 3 done");
    await expect(drawn("v1.1")).not.toHaveClass(/late/);
    // it comes before the open ones as the last one that was closed, not as the last that was due
    await expect(calendar.locator("li.past")).toHaveCount(1);
    await api("put", `${p}/milestones/${v2.id}`, { state: "active" });
    await api("delete", `${p}/milestones/${release.id}`);

    // one whose bar is out of the box says when it is, on the side it is on, and leads to it
    await made("v3.0", 650, 720);
    await page.reload();
    const far = calendar.locator("li", { hasText: "v3.0" });
    await expect(far).toHaveAttribute("data-away", "after");
    await far.getByRole("button").click();
    await expect(far).toHaveAttribute("data-away", "");
    await expect(far.getByRole("button")).toBeHidden();
    await expect(calendar.locator("li", { hasText: "v1.1" })).toHaveAttribute("data-away", "before");
    await fits(page);
    await calendar.getByRole("link", { name: "v1.2" }).click();
    await at(page, `${web}/-/milestones/${v3.id}`);
  } finally {
    await remove();
  }
});

test("a milestone's page: what is left, what is done, and who has what is left", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "one", { "README.md": "# One\n" });
  try {
    const p = `/projects/${project.id}`;
    const me = await api("get", "/user");
    const m = await api("post", `${p}/milestones`, { title: "v1.1", due_date: await day(page, 3) });
    await page.goto(`${web}/-/milestones/${m.id}`);
    await expect(page.getByText("Nothing in it yet. Choose this milestone on the page of an issue or a merge request, and it shows here.")).toBeVisible();

    for (const [title, assignee_ids] of [
      ["Search the catalog", [me.id]],
      ["Total is off by one cent", [me.id]],
      ["Gift cards", []],
    ] as const)
      await api("post", `${p}/issues`, { title, milestone_id: m.id, assignee_ids });
    await api("post", `${p}/repository/commits`, { branch: "vat", start_branch: "main", commit_message: "Round it", actions: [{ action: "create", file_path: "vat.md", content: "x\n" }] });
    const mr = await api("post", `${p}/merge_requests`, { source_branch: "vat", title: "Fix VAT rounding" });
    await api("put", `${p}/merge_requests/${mr.iid}`, { milestone_id: m.id });
    await page.reload();
    const left = page.getByRole("region", { name: "Still open" });
    const stands = page.getByRole("complementary", { name: "Where it stands" });
    await expect(left.locator(".item")).toHaveCount(4);
    await expect(left.locator(".item").first()).toHaveText(/Fix VAT rounding.*!1$/);
    await expect(stands).toContainText("Due in 3 days");
    await expect(stands).toContainText("0 of 4 done");
    // a merge request counts for whoever opened it, when nobody is assigned to it
    await expect(stands.locator(".ms-who li")).toHaveText([new RegExp(`${me.name}3$`), /Nobody yet\s*1$/]);
    // one column on a phone, how it stands before what it holds
    const [card, list] = [(await stands.boundingBox())!, (await left.boundingBox())!];
    if (isMobile(page)) expect(card.y + card.height).toBeLessThan(list.y);
    else expect(card.x).toBeGreaterThan(list.x + list.width);
    await fits(page);

    // one closed from its own page is counted here as one comes back
    await left.getByRole("link", { name: "Gift cards" }).click();
    await page.getByRole("button", { name: "Close issue" }).first().click();
    await expect(page.locator(".mr-state")).toHaveText("Closed");
    await page.goBack();
    await expect(left.locator(".item")).toHaveCount(3);
    await expect(stands).toContainText("1 of 4 done");
    await api("put", `${p}/issues/3`, { state_event: "reopen" });

    // someone whose role does not show the code reads how many merge requests there are, no more
    const noCode = /\/api\/v1\/(resolve\?|projects\/\d+$)/;
    await page.route(noCode, async (route) => {
      const answer = await route.fetch();
      const body = await answer.json();
      // the project by itself, and as it comes with its address
      const json = "kind" in body ? { ...body, project: body.project && { ...body.project, can_read_code: false } } : { ...body, can_read_code: false };
      await route.fulfill({ response: answer, json });
    });
    await page.reload();
    await expect(left.locator(".item")).toHaveText([/Total|Search|Gift/, /Total|Search|Gift/, /Total|Search|Gift/, "1 merge request, which your role does not show"]);
    await page.unroute(noCode);

    // everything done, closing it is what the page asks for
    for (const iid of [1, 2, 3]) await api("put", `${p}/issues/${iid}`, { state_event: "close" });
    await api("post", `${p}/merge_requests/${mr.iid}/close`);
    await page.reload();
    await expect(page.getByRole("region", { name: "Done", exact: true }).locator(".item")).toHaveCount(3);
    await expect(left).toHaveCount(0);
    await expect(stands).toContainText("Everything is done");
    await expect(stands.getByText("What is left, by person")).toHaveCount(0);
    await page.locator(".btn.primary", { hasText: "Close milestone" }).click();
    await expect(page.locator(".mr-state.closed")).toHaveText("Closed");
  } finally {
    await remove();
  }
});
