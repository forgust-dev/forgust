import { test, expect, freshProject } from "./fixtures";

// A Maintainer turns dependency updates on; Forgust adds its Renovate
// bot to the project and runs Renovate as a pipeline of its own.

test("dependency updates: turn on, run now, turn off", async ({ page }) => {
  const { project, web, remove } = await freshProject(page, "deps", { "package.json": '{ "dependencies": { "left-pad": "1.0.0" } }\n' });
  try {
    await page.goto(`${web}/-/settings/automation`);
    const section = page.locator("section.settings-section", { has: page.getByRole("heading", { name: "Dependency updates" }) });
    // a switch, saved as it flips: its options show once it is on, with a Save of their own
    // grey until one changes
    const toggle = section.locator(".switch-row", { hasText: "update dependencies" }).getByRole("switch");
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-checked", "true");
    await expect(section.getByText("the first run starts within a minute")).toBeVisible();
    await expect(section.getByRole("combobox", { name: "Runs" })).toBeVisible();
    await expect(section.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
    await expect(section.getByText(`@renovate-bot-${project.id}`)).toBeVisible();
    await section.getByRole("button", { name: "Run now" }).click();
    // the first run is due at once: the scheduler, every minute, may have started it just before
    await expect(section.getByText(/Started pipeline #\d+|a run is already going/)).toBeVisible();
    await page.reload();
    // no runner here: the run waits; its pipeline is linked
    await expect(section.locator("a.status-badge")).toBeVisible();
    await page.goto(`${web}/-/members`);
    await expect(page.getByText(`renovate-bot-${project.id}`)).toBeVisible();

    // a private registry: the password is never shown again
    await page.goto(`${web}/-/settings/automation`);
    await section.getByRole("button", { name: "Add a registry" }).click();
    const registry = page.getByRole("dialog", { name: "Add a registry" });
    await registry.getByLabel("Host").fill("npm.example.com");
    await registry.getByLabel("Type").fill("npm");
    await registry.getByLabel("Password or token").fill("e2e-npm-token");
    await registry.getByRole("button", { name: "Add registry" }).click();
    await expect(section.locator(".item", { hasText: "npm.example.com" })).toBeVisible();
    await expect(page.getByText("e2e-npm-token")).toHaveCount(0);
    await section.getByRole("button", { name: "Delete npm.example.com" }).click();
    // asked first, saying what goes
    await expect(page.getByRole("alertdialog")).toContainText("Delete the registry npm.example.com?");
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete registry", exact: true }).click();
    await expect(section.locator(".item", { hasText: "npm.example.com" })).toHaveCount(0);

    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-checked", "false");
    await expect(section.getByText("Dependency updates are off.")).toBeVisible();
    await expect(section.getByRole("combobox", { name: "Runs" })).toHaveCount(0);
  } finally {
    await remove();
  }
});

test("dependency updates: the administrator's settings", async ({ page }) => {
  await page.goto("/admin/dependency-updates");
  const runs = page.locator("#runs");
  await expect(runs.getByLabel("Renovate image")).toHaveValue(/renovate\/renovate:/);
  await runs.getByLabel("Runs at once").fill("3");
  await runs.getByRole("button", { name: "Save", exact: true }).click();
  await expect(runs.getByRole("status")).toHaveText("Saved");
  // another section's change, not saved, stays as it is and is not sent
  await page.locator("#configuration").getByLabel("More variables").fill("E2E_NOT_SAVED=1");
  await runs.getByLabel("Runs at once").fill("2");
  await runs.getByRole("button", { name: "Save", exact: true }).click();
  await expect(runs.getByRole("status")).toHaveText("Saved");
  // the page asks before it is left with a change not saved: leave
  page.once("dialog", (d) => d.accept());
  await page.reload();
  await expect(page.locator("#runs").getByLabel("Runs at once")).toBeVisible();
  await expect(page.locator("#configuration").getByLabel("More variables")).not.toHaveValue(/E2E_NOT_SAVED/);
});

test("dependency updates: the administrator is told when no github.com token is set", async ({ page }) => {
  // answered here: the instance's settings are shared with the other tests
  let set = false;
  await page.route("**/api/v1/admin/renovate", async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...(await response.json()), enabled: true, github_com_token_set: set } });
  });
  await page.goto("/admin/dependency-updates");
  const warning = page.locator("#projects").getByText("No github.com token is set");
  await expect(warning).toBeVisible();
  set = true;
  await page.reload();
  await expect(page.locator("#runs").getByLabel("Renovate image")).toBeVisible();
  await expect(warning).toHaveCount(0);
});

test("dependency updates: the administrator chooses a version, or types it", async ({ page }) => {
  // the registry's answers: none here (the first), as in an air-gapped install, then its versions
  let asked = 0;
  let answers = false;
  let sent = "registry.example.com:5000/renovate:44.1.0";
  await page.route("**/api/v1/admin/image_versions", (route) => {
    asked++;
    expect(route.request().postDataJSON()).toEqual({ image: sent, renovate: true });
    return route.fulfill(answers ? { json: { versions: ["45.0.0", "44.1.0"], more: true } } : { status: 200, json: { versions: [], more: false } });
  });
  await page.goto("/admin/dependency-updates");
  const runs = page.locator("#runs");
  const image = runs.getByLabel("Renovate image");
  await image.fill("registry.example.com:5000/renovate:44.1.0");
  expect(asked, "nothing is asked before the button").toBe(0);
  await runs.getByRole("button", { name: "Choose a version" }).click();
  await expect(runs.getByText("The registry has no version of this image.")).toBeVisible();
  await expect(image).toHaveValue("registry.example.com:5000/renovate:44.1.0");

  answers = true;
  await runs.getByRole("button", { name: "Choose a version" }).click();
  await runs.getByRole("combobox", { name: "Version", exact: true }).click();
  await page.getByRole("option", { name: "45.0.0" }).click();
  await expect(image).toHaveValue("registry.example.com:5000/renovate:45.0.0");
  await expect(runs.getByText("Only the newest versions are listed")).toBeVisible();
  // a pinned one: its digest was the other version's, and the page says it goes
  const pinned = `registry.example.com:5000/renovate:44.1.0@sha256:${"a".repeat(64)}`;
  sent = pinned;
  await image.fill(pinned);
  await runs.getByRole("button", { name: "Choose a version" }).click();
  await runs.getByRole("combobox", { name: "Version", exact: true }).click();
  await page.getByRole("option", { name: "45.0.0" }).click();
  await expect(image).toHaveValue("registry.example.com:5000/renovate:45.0.0");
  await expect(runs.getByText("was removed: add this version's")).toBeVisible();
  // another image typed: its versions are not these
  await image.fill("registry.example.com:5000/other:1");
  await expect(runs.getByRole("button", { name: "Choose a version" })).toBeVisible();
  // left without saving
  page.once("dialog", (d) => d.accept());
  await page.reload();
});
