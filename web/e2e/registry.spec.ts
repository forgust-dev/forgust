import { ADMIN, test, expect, P, isMobile } from "./fixtures";
import { name, push, pushTo } from "./image";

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

test("a tag of several platforms says which one its page is about, and leads back to its image", async ({ page, request }) => {
  const tag = `multi-${Date.now() % 1_000_000}-${isMobile(page) ? "m" : "d"}`;
  const { digests } = await pushTo(request, name, [tag], ["amd64", "arm64"]);
  await page.goto(`${P}/-/container_registry`);
  await page.getByRole("region", { name: `Image ${name}`, exact: true }).getByRole("link", { name }).click();
  const row = page.getByRole("region", { name: `Tag ${tag}`, exact: true });
  await expect(row).toContainText(/\d [kKM]?B in all/);
  await row.getByRole("link", { name: tag, exact: true }).click();

  const about = page.getByRole("complementary", { name: "About" });
  await expect(about).toContainText(digests[0].slice(7, 19));
  const arm = page.getByRole("radio", { name: "linux/arm64" });
  // above both of what it changes, at every width
  const y = async (l: typeof arm) => (await l.boundingBox())!.y;
  expect(await y(arm)).toBeLessThan(await y(about));
  expect(await y(arm)).toBeLessThan(await y(page.getByRole("region", { name: "Layers" })));
  await arm.click();
  await expect(about).toContainText(digests[1].slice(7, 19));
  // the whole tag's, whichever platform shows
  await page.getByRole("radio", { name: "By digest" }).click();
  const command = page.getByText(/docker pull \S+@sha256:[0-9a-f]{64}$/);
  await expect(command).toBeVisible();
  for (const d of digests) await expect(command).not.toContainText(d);

  await page.getByRole("heading", { level: 1 }).getByRole("link").click();
  await expect(page).toHaveURL(/container_registry\/\d+$/);
});

test("Back finds a list on its page, with its search", async ({ page, request }) => {
  const id = `${Date.now() % 1_000_000}-${isMobile(page) ? "m" : "d"}`;
  const image = `${name}/pages-${id}`;
  await pushTo(request, image, Array.from({ length: 51 }, (_, i) => `t${i + 1}`));
  await page.goto(`${P}/-/container_registry`);
  await page.getByRole("region", { name: `Image ${image}`, exact: true }).getByRole("link", { name: image }).click();
  const back = async () => {
    await page.getByRole("region", { name: /^Tag / }).first().getByRole("link").first().click();
    await expect(page).toHaveURL(/container_registry\/\d+\/t\d+$/);
    await page.goBack();
  };
  await page.getByRole("button", { name: "Older" }).click();
  await expect(page).toHaveURL(/\?page=2$/);
  await expect(page.getByRole("region", { name: /^Tag / })).toHaveCount(1);
  await back();
  await expect(page.getByText("Page 2")).toBeVisible();
  // a search starts at the first page
  const field = page.getByRole("searchbox", { name: "Find a tag" });
  await field.fill("t4");
  await expect(page).toHaveURL(/\?search=t4$/);
  await expect(page.getByRole("region", { name: /^Tag / })).toHaveCount(11);
  await back();
  await expect(field).toHaveValue("t4");
  await expect(page.getByRole("region", { name: /^Tag / })).toHaveCount(11);

  // issues and commits keep theirs the same way
  // (a page that has nothing, or no longer, gives way to one that has)
  await page.goto(`${P}/-/issues?state=all&page=9`);
  await expect(page).toHaveURL(/\?state=all$/);
  await page.getByRole("searchbox").last().fill("nothing-has-this");
  await expect(page).toHaveURL(/\?state=all&search=nothing-has-this$/);
  await page.reload();
  await expect(page.getByRole("searchbox").last()).toHaveValue("nothing-has-this");
  await page.goto(`${P}/-/commits/main?page=99`);
  await expect(page).toHaveURL(/\/commits\/main$/);
});
