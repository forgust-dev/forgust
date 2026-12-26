import { expect, freshProject, test } from "./fixtures";
import { publish } from "./wheel";

// A Python package published as uv and twine do shows by itself, with how to install it; a version is
// yanked with a reason and offered again, then deleted, all from its page.

test("a published Python package has its page, and its versions are yanked and deleted there", async ({ page, request }) => {
  const { project, web, remove } = await freshProject(page, "wheels", { "README.md": "# Wheels\n" });
  try {
    // while there is none, the page says how to publish one
    await page.goto(`${web}/-/python_packages`);
    await expect(page.getByRole("region", { name: "Publish a package" })).toContainText(`uv publish --publish-url`);
    await page.getByRole("radio", { name: "twine" }).click();
    await expect(page.getByText(/twine upload --repository-url \S+\/packages\/pypi dist/)).toBeVisible();

    // published while the page is open: it shows without a reload
    await publish(request, project.id, "1.0");
    const row = page.getByRole("region", { name: "Package Demo-Tool", exact: true });
    await expect(row).toContainText("Counts parcels");
    await publish(request, project.id, "1.1");
    await expect(row).toContainText("2 versions");

    // a server installs it with an access of its own: the commands sign in with it
    await page.getByRole("link", { name: "Install from a server" }).click();
    const form = page.getByRole("dialog");
    await form.getByLabel("Name").fill("prod");
    await form.getByRole("button", { name: "Give access" }).click();
    const command = await form.locator("pre", { hasText: "uv add" }).innerText();
    const [, user, password, index] = /_USERNAME='?(.+?)'? UV_INDEX_\w+_PASSWORD='?(.+?)'?\s+uv add --index [\w.-]+=(\S+) PACKAGE/.exec(command)!;
    const signedIn = { authorization: `Basic ${Buffer.from(`${user}:${password}`).toString("base64")}` };
    expect((await fetch(`${index}demo-tool/`, { headers: signedIn })).status).toBe(200);
    await form.getByRole("button", { name: "Done" }).click();
    await expect(page.locator("#machine-access .item", { hasText: "prod" })).toContainText("Installs packages");
    await page.goto(`${web}/-/python_packages`);

    await row.getByRole("link", { name: "Demo-Tool", exact: true }).click();
    await expect(page.locator("h1.mr-title")).toHaveText("Demo-Tool");
    await expect(page.locator(".mr-status")).toContainText("1.1");
    await expect(page.getByRole("heading", { name: "Demo tool" })).toBeVisible();
    await expect(page.getByRole("complementary", { name: "About" })).toContainText(">=3.10");
    await expect(page.getByRole("complementary", { name: "About" })).toContainText("httpx>=0.27");
    await expect(page.getByText(/uv add --index \S+\/simple\/ demo-tool$/)).toBeVisible();
    await page.getByRole("radio", { name: "pip" }).click();
    await expect(page.getByText(/pip install --index-url \S+\/simple\/ demo-tool$/)).toBeVisible();

    // one version: yanked with a reason, then offered again
    await page.getByRole("button", { name: /^Versions/ }).click();
    await page.getByRole("region", { name: "1.1", exact: true }).getByRole("link", { name: "1.1", exact: true }).click();
    await expect(page).toHaveURL(/python_packages\/\d+\/1\.1$/);
    await expect(page.getByText(/demo-tool==1\.1$/)).toBeVisible();
    await page.getByRole("button", { name: "Yank", exact: true }).click();
    const yank = page.getByRole("dialog", { name: "Yank Demo-Tool 1.1?" });
    await yank.getByLabel("Reason").fill("counts twice");
    await yank.getByRole("button", { name: "Yank", exact: true }).click();
    await expect(page.getByText("This version was yanked: counts twice.")).toBeVisible();
    await page.getByRole("button", { name: "Undo yank" }).click();
    await expect(page.getByText("This version was yanked")).toHaveCount(0);

    // deleted: back to the package, without it
    await page.getByRole("button", { name: "Delete Demo-Tool 1.1", exact: true }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete version", exact: true }).click();
    await expect(page).toHaveURL(/python_packages\/\d+$/);
    await expect(page.getByRole("button", { name: /^Versions/ })).toContainText("1");
    await page.getByRole("button", { name: "Delete Demo-Tool", exact: true }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete package", exact: true }).click();
    await expect(page).toHaveURL(/python_packages$/);
    await expect(page.getByText("No package yet.")).toBeVisible();
  } finally {
    await remove();
  }
});
