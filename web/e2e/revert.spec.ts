// Undoing a merged merge request, and taking a commit to another branch, without a clone: each asks for the
// branch and leads to the merge request it opened. How a change is undone, by each way it was merged, is in
// crates/forgust-server/tests/m32_revert.rs; here, what the pages make of it.
import { expect, freshProject, test } from "./fixtures";

test("a merged merge request is reverted from its page", async ({ page }) => {
  const { web, git, commit, project, api, remove } = await freshProject(page, "undo", { "README.md": "# Shop\n" });
  try {
    git("checkout", "-q", "-b", "till");
    commit("feat: a till", { "till.txt": "open\n" });
    git("push", "-q", "origin", "till");
    const mrs = `/projects/${project.id}/merge_requests`;
    const m = await api("post", mrs, { source_branch: "till", target_branch: "main", title: "feat: a till" });
    await page.goto(`${web}/-/merge_requests/${m.iid}`);
    await expect(page.getByRole("heading", { name: "feat: a till", level: 1 })).toBeVisible();
    // nothing to undo yet
    await expect(page.getByRole("button", { name: "Revert", exact: true })).toHaveCount(0);
    const { head_sha } = await api("get", `${mrs}/${m.iid}/merge_status`);
    await api("post", `${mrs}/${m.iid}/merge`, { method: "squash", sha: head_sha });

    await page.reload();
    await page.locator(".detail-actions").getByRole("button", { name: "Revert", exact: true }).click();
    const window = page.getByRole("dialog", { name: "Revert", exact: true });
    await expect(window.getByRole("combobox")).toHaveText("main");
    await window.getByRole("button", { name: "Revert", exact: true }).click();
    await expect(page).toHaveURL(new RegExp(`${web}/-/merge_requests/${m.iid + 1}$`));
    await expect(page.getByRole("heading", { name: 'Revert "feat: a till"', level: 1 })).toBeVisible();

    // what was undone says so; asked again, the window says why not
    await page.goto(`${web}/-/merge_requests/${m.iid}`);
    await expect(page.getByText(`opened !${m.iid + 1}, which reverts this`)).toBeVisible();
    await page.locator(".detail-actions").getByRole("button", { name: "Revert", exact: true }).click();
    await window.getByRole("button", { name: "Revert", exact: true }).click();
    await expect(window.getByText(`!${m.iid + 1} does it already`)).toBeVisible();
  } finally {
    await remove();
  }
});

test("a commit is cherry-picked to a branch chosen from the list", async ({ page }) => {
  const { web, git, commit, remove } = await freshProject(page, "pick", { "README.md": "# Shop\n" });
  try {
    const root = git("rev-parse", "HEAD");
    git("push", "-q", "origin", "main:release/1.2");
    const sha = commit("fix: the till", { "till.txt": "fixed\n" });
    git("push", "-q", "origin", "main");
    // the first commit has nothing before it
    await page.goto(`${web}/-/commit/${root}`);
    await expect(page.getByRole("link", { name: "Browse files" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Cherry-pick" })).toHaveCount(0);

    await page.goto(`${web}/-/commit/${sha}`);
    await page.getByRole("button", { name: "Cherry-pick" }).click();
    const window = page.getByRole("dialog", { name: "Cherry-pick" });
    await expect(window.getByRole("button", { name: "Cherry-pick" })).toBeDisabled();
    await window.getByRole("combobox").click();
    await page.getByRole("option", { name: "release/1.2" }).click();
    await window.getByRole("button", { name: "Cherry-pick" }).click();
    await expect(page.getByRole("heading", { name: "fix: the till", level: 1 })).toBeVisible();
    await expect(page.locator(".mr-route")).toContainText("release/1.2");
  } finally {
    await remove();
  }
});

test("a push rule that refuses the names Forgust gives leaves others to be written", async ({ page }) => {
  const { web, git, commit, project, api, remove } = await freshProject(page, "rules", { "README.md": "# Shop\n" });
  try {
    const sha = commit("fix: the till", { "till.txt": "fixed\n" });
    git("push", "-q", "origin", "main");
    await api("put", `/projects/${project.id}/push_rule`, { branch_name_regex: "^hotfix/" });
    await page.goto(`${web}/-/commit/${sha}`);
    await page.getByRole("button", { name: "Revert", exact: true }).click();
    const window = page.getByRole("dialog", { name: "Revert" });
    await expect(window.getByLabel("New branch")).toBeHidden();
    await window.getByRole("button", { name: "Revert", exact: true }).click();
    await expect(window.getByText("does not follow the pattern")).toBeVisible();
    await window.getByLabel("New branch").fill("hotfix/till");
    await window.getByRole("button", { name: "Revert", exact: true }).click();
    await expect(page.locator(".mr-route")).toContainText("hotfix/till");
  } finally {
    await remove();
  }
});
