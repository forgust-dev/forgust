import { test, expect, freshProject } from "./fixtures";

// What the AI does is the server's tests' (m20_ai_review): no model answers here, so the pages are
// given what the API says of it.

test("ai review: what it does by itself is chosen in the project's settings", async ({ page }) => {
  const { web, remove } = await freshProject(page, "ai-auto", { "README.md": "# AI\n" });
  try {
    let settings = { available: true, enabled: false, auto_describe: "off", auto_labels: "off", auto_review: false, endpoint: "models.internal", model: "m" };
    await page.route(/\/api\/v1\/projects\/\d+\/ai_review$/, async (route) => {
      if (route.request().method() === "PUT") settings = { ...settings, ...route.request().postDataJSON() };
      await route.fulfill({ json: settings });
    });
    await page.goto(`${web}/-/settings/automation`);
    const section = page.locator("section.settings-section", { has: page.getByRole("heading", { name: "AI review" }) });
    const auto = section.getByRole("group", { name: "By itself, when a merge request is opened" });
    await expect(section.getByRole("switch", { name: "Offer AI review on merge requests" })).not.toBeChecked();
    await expect(auto).toHaveCount(0);
    await section.getByRole("switch", { name: "Offer AI review on merge requests" }).click();
    // nothing by itself until it is chosen
    await expect(auto.getByRole("switch")).toHaveCount(3);
    for (const s of await auto.getByRole("switch").all()) await expect(s).not.toBeChecked();
    await auto.getByRole("switch", { name: "Suggest labels" }).click();
    await expect.poll(() => settings.auto_labels).toBe("suggest");
    // what is suggested may be applied too
    await auto.getByRole("switch", { name: "Apply them without asking" }).click();
    await expect.poll(() => settings.auto_labels).toBe("apply");
    await auto.getByRole("switch", { name: "Review the changes" }).click();
    await expect.poll(() => settings.auto_review).toBe(true);
    await auto.getByRole("switch", { name: "Suggest labels" }).click();
    await expect.poll(() => settings.auto_labels).toBe("off");
    await expect(auto.getByRole("switch", { name: "Apply them without asking" })).toHaveCount(0);
    await page.reload();
    await expect(auto.getByRole("switch", { name: "Review the changes" })).toBeChecked();
    await expect(auto.getByRole("switch", { name: "Suggest labels" })).not.toBeChecked();
  } finally {
    await remove();
  }
});

test("ai review: suggested labels are applied from their comment", async ({ page }) => {
  const { web, api, project, remove } = await freshProject(page, "ai-labels", { "README.md": "# AI\n" });
  try {
    const actions = [{ action: "create", file_path: "total.txt", content: "x\n" }];
    await api("post", `/projects/${project.id}/repository/commits`, { branch: "topic", start_branch: "main", commit_message: "Add a total", actions });
    const mr = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "topic", title: "Add a total" });
    const p = `/projects/${project.id}/merge_requests/${mr.iid}`;
    await api("post", `/projects/${project.id}/labels`, { name: "bug" });
    const note = await api("post", `${p}/notes`, { body: "**AI labels** for the changes\n\n`bug`" });
    let applied = false;
    // the comment is a person's here: shown as the AI's
    await page.route(new RegExp(`/api/v1${p}/notes(\\?|$)`), async (route) => {
      const answer = await route.fetch();
      const notes = await answer.json();
      await route.fulfill({ response: answer, json: notes.map((n: { id: number }) => (n.id === note.id ? { ...n, author_bot: true } : n)) });
    });
    const status = () => ({
      available: true,
      can_request: true,
      endpoint: null,
      latest: null,
      describe: null,
      working_on: null,
      labels: { state: "posted", labels: ["bug"], applied, can_apply: !applied, note_id: note.id },
    });
    await page.route(new RegExp(`/api/v1${p}/ai_review$`), (route) => route.fulfill({ json: status() }));
    await page.route(new RegExp(`/api/v1${p}/ai_review/labels$`), (route) => {
      applied = true;
      return route.fulfill({ json: status() });
    });
    await page.goto(`${web}/-/merge_requests/${mr.iid}`);
    const comment = page.locator(`#note_${note.id}`);
    // a line that says which, the rest in its fold
    await expect(comment.getByText("Suggested labels: bug")).toBeVisible();
    await expect(comment.getByText("for the changes")).toBeHidden();
    await comment.getByRole("button", { name: "Apply labels" }).click();
    // on the merge request now: the comment folds, and still opens
    await expect(comment.getByText("Labels applied")).toBeVisible();
    await expect(comment.getByText("for the changes")).toBeHidden();
    await comment.getByText("Labels applied").click();
    await expect(comment.getByText("for the changes")).toBeVisible();
    await expect(comment.getByRole("button", { name: "Apply labels" })).toHaveCount(0);
  } finally {
    await remove();
  }
});
