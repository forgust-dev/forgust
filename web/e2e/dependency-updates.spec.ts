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
