import { test, expect, ADMIN, P, at, isMobile } from "./fixtures";

test("open an issue, label it, comment and close it", async ({ page }) => {
  const name = `bug-${Date.now() % 100000}`;
  // a label to pick
  await page.goto(`${P}/-/labels`);
  await page.getByRole("button", { name: "Add a label" }).click();
  const window = page.getByRole("dialog", { name: "Add a label" });
  await window.getByLabel("Name").fill(name);
  await window.getByRole("button", { name: "Add label" }).click();
  await expect(page.locator(".label-row", { hasText: name })).toBeVisible();

  // a new issue with that label
  await page.goto(`${P}/-/issues/new`);
  const title = `Crash ${Date.now()}`;
  await page.getByLabel("Title").fill(title);
  await page.getByRole("group", { name: "Labels" }).getByRole("button", { name: "Choose" }).click();
  await page.getByRole("option", { name }).click();
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Create issue" }).click();
  await at(page, new RegExp(`^${P}/-/issues/\\d+$`));
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
  await expect(page.getByRole("complementary", { name: "Issue details" }).locator(".label-chip", { hasText: name })).toBeVisible();

  // comment, then close with the composer's button
  await page.locator(".composer textarea").fill("Seen on **main** too");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await expect(page.locator(".tl-body strong", { hasText: "main" })).toBeVisible();
  await page.getByRole("button", { name: "Close issue" }).last().click();
  await expect(page.locator(".mr-state.closed")).toBeVisible();
  await expect(page.locator(".tl-body", { hasText: "closed" })).toBeVisible();

  // the list filters by label and shows it under Closed
  await page.goto(`${P}/-/issues?state=closed&label=${name}`);
  await expect(page.locator(".issue-row", { hasText: title })).toBeVisible();
});

test("milestones: create, plan an issue with a due date, follow progress, close", async ({ page }) => {
  const title = `M ${Date.now() % 100000}`;
  await page.goto(`${P}/-/milestones`);
  await page.getByRole("link", { name: "New milestone" }).click();
  await page.getByLabel("Title").fill(title);
  await page.getByRole("textbox", { name: "Due date" }).fill("2031-06-30");
  await page.getByRole("button", { name: "Create milestone" }).click();
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
  await expect(page.getByText("Due Jun 30, 2031")).toBeVisible();

  // an issue on it, with a due date
  await page.goto(`${P}/-/issues/new`);
  const issue = `Planned ${Date.now()}`;
  await page.getByLabel("Title").fill(issue);
  await page.getByRole("button", { name: "Create issue" }).click();
  await at(page, new RegExp(`^${P}/-/issues/\\d+$`));
  const aside = page.getByRole("complementary", { name: "Issue details" });
  await aside.getByRole("combobox", { name: "Milestone" }).click();
  await page.getByRole("option", { name: title }).click();
  await expect(page.locator(".tl-body", { hasText: "changed milestone" })).toBeVisible();
  // what it says is first, its details beside it, or on a phone right under it
  const says = (await page.getByRole("region", { name: "Description" }).boundingBox())!;
  const facts = (await aside.boundingBox())!;
  if (isMobile(page)) expect(facts.y).toBeGreaterThan(says.y + says.height);
  else expect(facts.x).toBeGreaterThan(says.x + says.width);
  await aside.getByLabel("Due date").fill("2031-06-01");
  await expect(page.locator(".tl-body", { hasText: "changed due date to June 1, 2031" })).toBeVisible();
  // it saves by itself: what is not a date gives way to the one it has
  await aside.getByLabel("Due date").fill("2031-6-2");
  await aside.getByLabel("Due date").blur();
  await expect(aside.getByLabel("Due date")).toHaveValue("2031-06-01");

  // the list filters by it and shows it
  await page.goto(`${P}/-/issues`);
  await page.getByRole("combobox", { name: "Milestone" }).click();
  await page.getByRole("option", { name: title }).click();
  await expect(page.locator(".issue-row")).toHaveCount(1);
  await expect(page.locator(".issue-row").first().locator(".milestone-chip")).toHaveText(title);

  // its page lists the issue; closing the issue completes it
  await page.locator(".issue-row").first().locator(".milestone-chip").click();
  await expect(page.getByRole("region", { name: "Issues" }).getByRole("link", { name: issue })).toBeVisible();
  await expect(page.getByText("0% complete")).toBeVisible();
  await page.getByRole("region", { name: "Issues" }).getByRole("link", { name: issue }).click();
  await page.getByRole("button", { name: "Close issue" }).last().click();
  await expect(page.locator(".mr-state.closed")).toBeVisible();
  await page.goBack();
  await page.reload();
  await expect(page.getByText("100% complete")).toBeVisible();
  await page.getByRole("button", { name: "Close milestone" }).click();
  await expect(page.getByRole("button", { name: "Reopen milestone" })).toBeVisible();
});

test("a milestone's page reads its description as Markdown", async ({ page }) => {
  await page.goto(`${P}/-/milestones/new`);
  await page.getByLabel("Title").fill(`D ${Date.now() % 100000}`);
  await page.getByRole("textbox", { name: "Description" }).fill("All in **one** go.");
  await page.getByRole("button", { name: "Create milestone" }).click();
  await expect(page.locator(".markdown strong", { hasText: "one" })).toBeVisible();
  // and still does once closed
  await page.getByRole("button", { name: "Close milestone" }).click();
  await expect(page.getByRole("button", { name: "Reopen milestone" })).toBeVisible();
  await expect(page.locator(".markdown strong", { hasText: "one" })).toBeVisible();
});

test("react to an issue and to a comment", async ({ page }) => {
  await page.goto(`${P}/-/issues/new`);
  await page.getByLabel("Title").fill(`React ${Date.now()}`);
  await page.getByRole("button", { name: "Create issue" }).click();
  await at(page, new RegExp(`^${P}/-/issues/\\d+$`));
  await page.locator(".composer textarea").fill("A comment");
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  await expect(page.locator(".thread.plain", { hasText: "A comment" })).toBeVisible();

  // on the issue
  const bars = page.getByRole("group", { name: "Reactions" });
  await bars.first().getByRole("button", { name: "Add a reaction" }).click();
  await page.getByRole("button", { name: "tada" }).click();
  const tada = bars.first().getByRole("button", { name: "tada: 1" });
  await expect(tada).toHaveAttribute("aria-pressed", "true");
  // on the comment
  const comment = page.locator(".thread.plain", { hasText: "A comment" });
  await comment.getByRole("button", { name: "Add a reaction" }).click();
  await page.getByRole("button", { name: "heart" }).click();
  await expect(comment.getByRole("button", { name: "heart: 1" })).toBeVisible();
  // taken back
  await tada.click();
  await expect(bars.first().getByRole("button", { name: /tada/ })).toHaveCount(0);
  await page.reload();
  await expect(comment.getByRole("button", { name: "heart: 1" })).toBeVisible();
});

test("a new issue is created with who does it, its milestone and its date; Cancel goes back where it was opened", async ({ page }) => {
  const title = `M${Date.now() % 100000}`;
  await page.goto(`${P}/-/milestones/new`);
  await page.getByLabel("Title").fill(title);
  await page.getByRole("button", { name: "Create milestone" }).click();
  await expect(page.getByRole("heading", { name: title })).toBeVisible();

  // opened from a filtered list, given up: the list is as it was
  await page.goto(`${P}/-/issues?state=closed`);
  await page.getByRole("link", { name: "New issue" }).first().click();
  await expect(page.getByRole("heading", { name: "New issue" })).toBeVisible();
  await page.getByRole("link", { name: "Cancel" }).click();
  await expect(page).toHaveURL(new RegExp(`${P}/-/issues\\?state=closed$`));
  // opened by its address, where there is nothing to go back to: the list
  const own = await page.context().newPage();
  await own.goto(`${P}/-/issues/new`);
  await own.getByRole("link", { name: "Cancel" }).click();
  await at(own, new RegExp(`^${P}/-/issues$`));
  await own.close();

  await page.goto(`${P}/-/issues/new`);
  const issue = `Complete ${Date.now()}`;
  // nothing to send without a title
  await expect(page.getByRole("button", { name: "Create issue" })).toBeDisabled();
  await page.getByLabel("Title").fill(issue);
  await page.getByRole("textbox", { name: "Description" }).fill("All in **one** go.");
  const side = page.getByRole("complementary", { name: "Details" });
  await side.getByRole("group", { name: "Assignees" }).getByRole("button", { name: "Choose" }).click();
  await page.getByRole("option", { name: new RegExp(ADMIN) }).first().click();
  await page.keyboard.press("Escape");
  await expect(side.getByRole("group", { name: "Assignees" }).getByRole("button", { name: "Edit" })).toBeVisible();
  await side.getByRole("combobox", { name: "Milestone" }).click();
  await page.getByRole("option", { name: title }).click();
  await side.getByRole("textbox", { name: "Due date" }).fill("2031-06-01");
  await page.getByRole("button", { name: "Create issue" }).click();
  await at(page, new RegExp(`^${P}/-/issues/\\d+$`));
  const facts = page.getByRole("complementary", { name: "Issue details" });
  await expect(facts.getByRole("link", { name: new RegExp(ADMIN) }).first()).toBeVisible();
  await expect(facts.getByRole("combobox", { name: "Milestone" })).toContainText(title);
  await expect(facts.getByLabel("Due date")).toHaveValue("2031-06-01");
  await expect(page.locator(".markdown strong", { hasText: "one" })).toBeVisible();
});
