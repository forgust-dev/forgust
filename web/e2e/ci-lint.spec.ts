import { test, expect, P, apiCall } from "./fixtures";

const CI = "name: CI\non: push\njobs:\n  test:\n    image: alpine\n    steps:\n      - run: make test\n";

test("the workflows of a branch are checked, and a change as it is typed", async ({ page }) => {
  const call = await apiCall(page);
  const project = await call("get", `/resolve?path=${P.slice(1)}`);
  const branch = `e2e-lint-${Date.now() % 100000}`;
  const deploy = "name: Deploy\non:\n  workflow: { workflows: [Tests] }\njobs:\n  go:\n    image: alpine\n    steps:\n      - run: make deploy\n";
  await call("post", `/projects/${project.id}/repository/commits`, {
    branch,
    start_branch: "main",
    commit_message: "Add workflows [skip ci]",
    actions: [
      { action: "create", file_path: ".forgust/workflows/lint-ci.yml", content: CI },
      { action: "create", file_path: ".forgust/workflows/lint-deploy.yml", content: deploy },
    ],
  });
  try {
    await page.goto(`${P}/-/pipelines`);
    await page.getByRole("link", { name: "Check workflows" }).click();
    await expect(page).toHaveURL(/\/-\/pipelines\/lint$/);

    const result = page.getByRole("region", { name: "What the check found" });
    await page.goto(`${P}/-/pipelines/lint?ref=${branch}&file=.forgust/workflows/lint-deploy.yml`);
    await expect(result.getByText("Valid", { exact: true })).toBeVisible();
    await expect(result.getByText("no workflow is named `Tests` here")).toBeVisible();

    await page.clock.install();
    await page.goto(`${P}/-/pipelines/lint?ref=${branch}&file=.forgust/workflows/lint-ci.yml`);
    await expect(result.getByText("Valid", { exact: true })).toBeVisible();
    const text = page.getByRole("textbox", { name: "The workflow's text" });
    await expect(text).toContainText("make test");
    await text.fill(CI.replace("steps:", "stepz:"));
    await expect(result.getByText("1 error").or(result.getByText("2 errors"))).toBeVisible();
    await expect(result.getByText("did you mean `steps`?")).toBeVisible();
    // the place leads there
    await result.getByRole("button", { name: "6:5" }).click();
    await expect(page.locator(".cm-activeLine")).toContainText("stepz");
    // someone pushes meanwhile, and the page asks again (the network is back): what is typed stays
    await call("post", `/projects/${project.id}/repository/commits`, {
      branch,
      commit_message: "Something else [skip ci]",
      actions: [{ action: "create", file_path: "lint-other.txt", content: "x" }],
    });
    const again = page.waitForResponse((r) => r.url().endsWith("/workflow_lint") && !r.request().postDataJSON().content);
    await page.clock.fastForward(31_000); // an answer is asked for again after 30 s
    await page.context().setOffline(true);
    await page.context().setOffline(false);
    await again;
    await expect(text).toContainText("stepz");
    await expect(page.getByText(`$schema=${new URL(page.url()).origin}/-/schemas/workflow.json`)).toBeVisible();
  } finally {
    await call("delete", `/projects/${project.id}/repository/branches/${encodeURIComponent(branch)}`);
  }
});
