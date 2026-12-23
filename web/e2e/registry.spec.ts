import { ADMIN, test, expect, P, isMobile } from "./fixtures";
import { name, push } from "./image";

// An image pushed over /v2/ (as docker does) shows on the project's Container registry page, with
// a page of its own, one per tag, and where its tag is deleted.

test("an image pushed over the registry API has its page, its tag's, and can be deleted there", async ({ page, request }) => {
  const tag = `e2e-${Date.now() % 1_000_000}-${isMobile(page) ? "m" : "d"}`;
  const bearer = await push(request, tag);

  await page.goto(`${P}/-/container_registry`);
  await expect(page.getByText("Push an image")).toBeVisible();
  await page.getByRole("region", { name: `Image ${name}`, exact: true }).getByRole("link", { name }).click();
  await expect(page).toHaveURL(/container_registry\/\d+$/);

  // one tag among them, then what is in it
  await page.getByRole("searchbox", { name: "Find a tag" }).fill(tag);
  const row = page.getByRole("region", { name: `Tag ${tag}`, exact: true });
  await expect(row).toContainText("linux/amd64");
  await expect(row).toContainText(`by ${ADMIN}`);
  await row.getByRole("link", { name: tag, exact: true }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(new RegExp(`:${tag}$`));
  await expect(page.getByText(new RegExp(`docker pull \\S+/${name}:${tag}$`))).toBeVisible();
  await page.getByRole("radio", { name: "By digest" }).click();
  await expect(page.getByText(/docker pull \S+@sha256:[0-9a-f]{64}$/)).toBeVisible();
  await expect(page.getByRole("region", { name: "Layers" })).toContainText("RUN make shop");
  await expect(page.getByRole("complementary", { name: "About" })).toContainText("/app");

  await page.getByRole("button", { name: `Delete tag ${tag}`, exact: true }).click();
  // whatever leaves a list asks first, saying what goes
  await expect(page.getByRole("alertdialog")).toContainText(`Delete the tag ${tag}?`);
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete tag", exact: true }).click();
  await expect(page).toHaveURL(/container_registry\/\d+$/);
  await expect(page.getByRole("region", { name: `Tag ${tag}`, exact: true })).toHaveCount(0);
  const gone = await request.get(`/v2/${name}/manifests/${tag}`, { headers: bearer });
  expect(gone.status()).toBe(404);
});

test("a tag pushed while the page is open comes in by itself", async ({ page, request }) => {
  const id = `${Date.now() % 1_000_000}-${isMobile(page) ? "m" : "d"}`;
  await push(request, `live-a-${id}`);
  await page.goto(`${P}/-/container_registry`);
  await page.getByRole("region", { name: `Image ${name}`, exact: true }).getByRole("link", { name }).click();
  await expect(page.getByRole("region", { name: `Tag live-a-${id}` })).toBeVisible();
  await push(request, `live-b-${id}`);
  await expect(page.getByRole("region", { name: `Tag live-b-${id}` })).toBeVisible();
});
