// Immutable releases: turned on in Settings, a new one keeps its files and its tag, while its words
// still change; the ones made before stay as they were.
import { test, expect, freshProject } from "./fixtures";

test("a release made while the setting is on keeps its files and its tag", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "immutable", { "README.md": "# Kept\n" });
  try {
    await api("post", `/projects/${project.id}/releases`, { tag_name: "v0", ref: "main" });
    await page.goto(`${web}/-/settings/repository#immutable-releases`);
    const box = page.getByRole("switch", { name: "Make new releases immutable" });
    await expect(box).not.toBeChecked();
    await box.click();
    await expect.poll(async () => (await api("get", `/projects/${project.id}/immutable_releases`)).enabled).toBe(true);

    // the form says so before it is too late
    await page.goto(`${web}/-/releases/new?tag=v1`);
    await expect(page.getByText("add every file now")).toBeVisible();
    await page.getByRole("button", { name: "Add a link" }).click();
    await page.getByLabel("Link name").fill("handbook");
    await page.getByLabel("URL").fill("https://example.com/handbook");
    await page.getByLabel("URL").press("Enter");
    await page.getByRole("button", { name: "Create release" }).click();
    await expect(page.getByRole("heading", { name: "v1", exact: true })).toBeVisible();
    await expect(page.getByText("Immutable", { exact: true })).toBeVisible();

    // edited: its words alone
    await page.getByRole("link", { name: "Edit release v1" }).click();
    await expect(page.getByText("its files and links can't change")).toBeVisible();
    await expect(page.getByRole("button", { name: "Add a link" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Remove handbook" })).toHaveCount(0);
    await page.getByLabel(/^Title/).fill("First");
    await page.getByRole("button", { name: "Save changes" }).click();
    await expect(page.getByRole("heading", { name: "First", exact: true })).toBeVisible();
    await expect(page.getByRole("link", { name: "handbook" })).toBeVisible();

    // its tag has no Delete, the other's has
    const actions = async (tag: string) => {
      await page.goto(`${web}/-/tags`);
      await page.getByRole("button", { name: `Actions for ${tag}`, exact: true }).click();
      await expect(page.getByRole("menuitem", { name: "See its commit" })).toBeVisible();
    };
    const del = page.getByRole("menuitem", { name: "Delete tag" });
    await actions("v0");
    await expect(del).toBeVisible();
    await actions("v1");
    await expect(del).toHaveCount(0);

    // deleted, its tag's name is not used again, which is said first
    await page.goto(`${web}/-/releases/v1`);
    await page.getByRole("button", { name: "Delete release First" }).click();
    const asked = page.getByRole("alertdialog");
    await expect(asked).toContainText("can't be used again");
    await asked.getByRole("button", { name: "Delete release" }).click();
    await expect(page).toHaveURL(new RegExp(`${web}/-/releases$`));
    await actions("v1");
    await expect(del).toBeVisible();
    await expect(page.getByRole("menuitem", { name: "Create release" })).toHaveCount(0);
    await expect(page.getByRole("link", { name: "Create release" })).toHaveCount(0);
  } finally {
    await remove();
  }
});
