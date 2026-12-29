import type { Page } from "@playwright/test";
import { ADMIN, test, expect, P, apiCall, freshProject, isMobile } from "./fixtures";
import { E2E_URL, FakeForgustRunner } from "./forgust-runner";
import { name, push, pushTo, signIn } from "./image";

// What is pushed over /v2/ (as docker and helm do) shows by itself: on its registry's page, an image to a
// row with all its tags, its commit's sha in a list apart, each its own page where it is deleted; in the
// project's menu, on its Overview and on the job that pushed it.

const unique = (page: Page) => `${Date.now() % 1_000_000}-${isMobile(page) ? "m" : "d"}`;
/** The image of the shared project itself, as the pages call it. */
const SHOP = name.split("/").at(-1)!;
const rows = (page: Page) => page.locator("main .list.rows > .item");
/** The image, or the chart, a page is about: from its row in the list. */
const open = (page: Page, image: string) => page.getByRole("region", { name: `Image ${image}`, exact: true }).getByRole("link", { name: image, exact: true }).click();

test("an image pushed over the registry API has its page, its tag's, and can be deleted there", async ({ page, request }) => {
  const tag = `e2e-${unique(page)}`;
  const bearer = await push(request, tag);

  await page.goto(`${P}/-/container_registry`);
  await expect(page.getByRole("link", { name: "Push an image" })).toBeVisible();
  await open(page, SHOP);
  await expect(page).toHaveURL(/container_registry\/\d+$/);

  // one tag among them, then what is in it
  await page.getByRole("searchbox", { name: "Find a tag" }).fill(tag);
  const row = page.getByRole("region", { name: tag, exact: true });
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
  await expect(page.getByRole("region", { name: tag, exact: true })).toHaveCount(0);
  const gone = await request.get(`/v2/${name}/manifests/${tag}`, { headers: bearer });
  expect(gone.status()).toBe(404);
});

test("an image is one row with all its tags: five, the others in place, and any of them finds it", async ({ page, request }) => {
  const image = `tags-${unique(page)}`;
  const { bearer } = await pushTo(request, `${name}/${image}`, ["latest", "1", "1.4", "1.4.2", "stable", "main", "nightly"]);
  await pushTo(request, `${name}/${image}`, ["1.4.3"], { bearer });
  await page.goto(`${P}/-/container_registry`);
  await expect(page.getByRole("region", { name: `Image ${image}`, exact: true })).toContainText("8 tags");
  await open(page, image);

  // the last pushed first; `latest`, pushed long before the others, is still one of the five
  await expect(rows(page)).toHaveCount(2);
  await expect(rows(page).first().locator(".registry-tag")).toHaveText(["1.4.3"]);
  const row = rows(page).nth(1);
  const tags = row.locator(".registry-tag");
  await expect(tags).toHaveCount(5);
  await expect(tags.last()).toHaveText("latest");
  await row.getByRole("button", { name: "Show 2 more tags" }).click();
  await expect(tags).toHaveCount(7);
  // the button is gone: the keyboard is on the first tag it brought
  await expect(tags.nth(5)).toBeFocused();

  // found by any of them, it keeps the others: those that match first
  await page.getByRole("searchbox", { name: "Find a tag" }).fill("stab");
  await expect(rows(page)).toHaveCount(1);
  await expect(tags.or(rows(page).first().locator(".registry-tag")).first()).toHaveText("stable");
  await page.getByRole("searchbox", { name: "Find a tag" }).fill("nothing-has-this");
  await expect(page.getByText("No tag matches “nothing-has-this”.")).toBeVisible();
});

test("an image pushed at each commit has two lists: its tags, and its SHAs, each with its commit", async ({ page, request }) => {
  const image = `apart-${unique(page)}`;
  const api = await apiCall(page);
  const project = await api("get", `/resolve?path=${name}`);
  const [commit] = await api("get", `/projects/${project.id}/repository/commits?ref=main&per_page=1`);
  // whole: digits alone, as a short one may be, are a name where no job says otherwise
  const { bearer } = await pushTo(request, `${name}/${image}`, [commit.id, "1.3.0", "1.3", "latest"]);
  for (const sha of ["main-4f90b33d", "sha-0123abc"]) await pushTo(request, `${name}/${image}`, [sha], { bearer });

  // its name stands for it, whatever was pushed since
  await page.goto(`${P}/-/container_registry`);
  const inList = page.getByRole("region", { name: `Image ${image}`, exact: true });
  await expect(inList.locator(".registry-tag")).toHaveText(["1.3.0"]);
  await expect(inList).toContainText("3 tags");
  await expect(inList).toContainText("3 SHAs");
  await open(page, image);

  const by = page.getByRole("navigation", { name: "Listed by" }).getByRole("button");
  const chips = rows(page).locator(".registry-tag");
  await expect(by).toHaveText([/^Tags\s*3$/, /^SHA\s*3$/]);
  await expect(by.first()).toHaveAttribute("aria-pressed", "true");
  await expect(chips).toHaveText(["1.3.0", "1.3", "latest"]);
  await expect(page.getByText(new RegExp(`docker pull \\S+/${name}/${image}:1\\.3\\.0$`))).toBeVisible();

  await by.nth(1).click();
  await expect(page).toHaveURL(/\?by=sha$/);
  await expect(rows(page)).toHaveCount(3);
  // the last pushed first; the commit in words, and the name the image has too
  const row = rows(page).nth(2);
  await expect(chips).toHaveText(["sha-0123abc", "main-4f90b33d", commit.id, "1.3.0"]);
  await expect(row.getByRole("link", { name: commit.subject, exact: true })).toHaveAttribute("href", `${P}/-/commit/${commit.id}`);
  await expect(row).toContainText("+2");
  // a sha that is none of the project's commits leads to none
  await expect(rows(page).first().locator("a[href*='/-/commit/']")).toHaveCount(0);

  // each list is searched for its own, and both are counted
  await page.getByRole("searchbox", { name: "Find a SHA" }).fill("main-");
  await expect(chips).toHaveText(["main-4f90b33d"]);
  await expect(by).toHaveText([/^Tags\s*0$/, /^SHA\s*1$/]);
  await page.getByRole("searchbox", { name: "Find a SHA" }).fill("1.3");
  await expect(page.getByText("No SHA matches “1.3”.")).toBeVisible();
  await page.getByRole("searchbox", { name: "Find a SHA" }).fill("");
  await expect(rows(page)).toHaveCount(3);

  // its page says the commit, and the names apart; Back finds the SHAs
  await row.getByRole("link", { name: commit.id, exact: true }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(new RegExp(`:${commit.id}$`));
  await expect(page.getByRole("link", { name: commit.subject, exact: true })).toBeVisible();
  await expect(page.locator(".registry-same .registry-tag")).toHaveText(["1.3.0", "1.3", "latest"]);
  await page.goBack();
  await expect(page).toHaveURL(/\?by=sha$/);
  await expect(by.nth(1)).toHaveAttribute("aria-pressed", "true");
  await expect(rows(page)).toHaveCount(3);

  // one deleted leads back to the others; with the last, to the tags, which are all there is: an address
  // that asks for the SHAs still shows them
  for (const [sha, left] of [["sha-0123abc", 2], ["main-4f90b33d", 1], [commit.id, 0]] as const) {
    await chips.getByText(sha, { exact: true }).click();
    await page.getByRole("button", { name: `Delete tag ${sha}`, exact: true }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete tag", exact: true }).click();
    await expect(page).toHaveURL(left ? /\?by=sha$/ : /\/container_registry\/\d+$/);
    if (left) await expect(rows(page)).toHaveCount(left);
  }
  for (const address of [page.url(), `${page.url()}?by=sha`]) {
    await page.goto(address);
    await expect(chips).toHaveText(["1.3.0", "1.3", "latest"]);
    await expect(page.getByRole("searchbox", { name: "Find a tag" })).toBeVisible();
    await expect(by).toHaveCount(0);
  }
});

test("an image with SHAs alone lists them at once", async ({ page, request }) => {
  const image = `shas-${unique(page)}`;
  await pushTo(request, `${name}/${image}`, ["sha-0123abc"]);
  await page.goto(`${P}/-/container_registry`);
  const inList = page.getByRole("region", { name: `Image ${image}`, exact: true });
  await expect(inList).toContainText("1 SHA");
  await expect(inList).not.toContainText("tag");
  await open(page, image);
  await expect(rows(page).locator(".registry-tag")).toHaveText(["sha-0123abc"]);
  await expect(page.getByText(/docker pull \S+:sha-0123abc$/)).toBeVisible();
  await expect(page.getByRole("searchbox", { name: "Find a SHA" })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Listed by" })).toHaveCount(0);
});

test("a tag pushed while the page is open comes in by itself", async ({ page, request }) => {
  const id = unique(page);
  await push(request, `live-a-${id}`);
  await page.goto(`${P}/-/container_registry`);
  await open(page, SHOP);
  await expect(page.getByRole("region", { name: `live-a-${id}` })).toBeVisible();
  await push(request, `live-b-${id}`);
  await expect(page.getByRole("region", { name: `live-b-${id}` })).toBeVisible();
});

test("a tag of several platforms says which one its page is about, and leads back to its image", async ({ page, request }) => {
  const tag = `multi-${unique(page)}`;
  const { digests } = await pushTo(request, name, [tag], { archs: ["amd64", "arm64"] });
  await page.goto(`${P}/-/container_registry`);
  await open(page, SHOP);
  const row = page.getByRole("region", { name: tag, exact: true });
  await expect(row).toContainText("amd64, arm64");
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
  const image = `pages-${unique(page)}`;
  // a page holds fifty images, whatever their tags
  const bearer = await signIn(request, `${name}/${image}`);
  for (let i = 1; i <= 51; i++) await pushTo(request, `${name}/${image}`, [`t${i}`], { bearer });
  await page.goto(`${P}/-/container_registry`);
  await open(page, image);
  const back = async () => {
    await rows(page).first().getByRole("link").first().click();
    await expect(page).toHaveURL(/container_registry\/\d+\/t\d+$/);
    await page.goBack();
  };
  await page.getByRole("button", { name: "Older" }).click();
  await expect(page).toHaveURL(/\?page=2$/);
  await expect(rows(page)).toHaveCount(1);
  await back();
  await expect(page.getByText("Page 2")).toBeVisible();
  // a search starts at the first page
  const field = page.getByRole("searchbox", { name: "Find a tag" });
  await field.fill("t4");
  await expect(page).toHaveURL(/\?search=t4$/);
  await expect(rows(page)).toHaveCount(11);
  await back();
  await expect(field).toHaveValue("t4");
  await expect(rows(page)).toHaveCount(11);

  // issues and commits keep theirs the same way
  // (a page that has nothing, or no longer, gives way to one that has)
  await page.goto(`${P}/-/issues?state=all&page=9`);
  await expect(page).toHaveURL(/\?state=all$/);
  await page.getByRole("searchbox").last().fill("nothing-has-this");
  await expect(page).toHaveURL(/\?state=all&search=nothing-has-this$/);
  await page.reload();
  await expect(page.getByRole("searchbox").last()).toHaveValue("nothing-has-this");
  await page.goto(`${P}/-/commits/main/docs?page=99`);
  await expect(page).toHaveURL(/\/commits\/main\/docs$/);
});

test("a registry comes in the menu, and its image on the Overview, with its first push", async ({ page, request, context }) => {
  const { project, web, remove } = await freshProject(page, "pushes", { "README.md": "# Pushes\n" });
  const own = project.path;
  // on a phone they are among the tabs of Deploy's pages: read on one of those
  const beside = isMobile(page) ? await context.newPage() : page;
  const inMenu = (names: string[]) =>
    isMobile(page)
      ? expect(beside.locator(".page-tabs a")).toHaveText(["Releases", "Environments", ...names])
      : expect(page.locator(".sidebar").getByRole("group", { name: "Registries" }).getByRole("link")).toHaveText(names);
  const overview = await context.newPage();
  try {
    if (isMobile(page)) await beside.goto(`${web}/-/releases`);
    await overview.goto(web);
    await expect(overview.getByRole("heading", { level: 1 }).first()).toBeVisible();
    // nothing yet: the page itself says how to push one, no window over it
    await page.goto(`${web}/-/container_registry/new`);
    await expect(page).toHaveURL(new RegExp(`${web}/-/container_registry$`));
    await expect(page.getByRole("region", { name: "Push an image" })).toContainText(`docker push`);
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(page.getByRole("link", { name: "Push an image" })).toHaveCount(0);
    await inMenu([]);

    await pushTo(request, project.full_path, ["latest", "1.0.0"]);
    await expect(page.getByRole("region", { name: `Image ${own}`, exact: true })).toContainText("2 tags");
    await expect(page.getByRole("region", { name: "Push an image" })).toHaveCount(0);
    await inMenu(["Containers"]);
    const where = overview.getByRole("region", { name: "Status", exact: true });
    await expect(where).toContainText(`${own}:1.0.0`);
    await expect(where.getByRole("button", { name: `Copy the command for ${own}:1.0.0` })).toHaveAttribute("title", new RegExp(`^docker pull \\S+/${project.full_path}:1\\.0\\.0$`));

    // a chart is another registry's: its own entry, its own page
    await pushTo(request, `${project.full_path}/charts/web`, ["0.1.0"], { chart: true });
    await inMenu(["Containers", "Helm"]);
    await expect(rows(page)).toHaveCount(1);
    await expect(where).toContainText(`${own}:1.0.0`);
    await page.goto(`${web}/-/helm_charts`);
    await rows(page).getByRole("link", { name: "charts/web" }).click();
    await page.getByRole("link", { name: "0.1.0", exact: true }).click();
    await expect(page.getByRole("region", { name: "Install it" })).toContainText(`helm install web oci://`);

    // its last version deleted, it is still there to push to again; deleted itself, Helm goes
    const asked = page.getByRole("alertdialog");
    await page.getByRole("button", { name: "Delete version 0.1.0", exact: true }).click();
    await asked.getByRole("button", { name: "Delete version", exact: true }).click();
    await expect(page.getByText("No versions: nothing to install.")).toBeVisible();
    await page.getByRole("button", { name: /^Delete chart / }).click();
    await asked.getByRole("button", { name: "Delete chart", exact: true }).click();
    await expect(page).toHaveURL(new RegExp(`${web}/-/helm_charts$`));
    await expect(page.getByRole("region", { name: "Push a chart" })).toContainText("helm push");
    await inMenu(["Containers"]);

    // the image too: the Overview has nothing to say of it any more
    await page.goto(`${web}/-/container_registry`);
    await open(page, own);
    await page.getByRole("button", { name: /^Delete image / }).click();
    await expect(asked).toContainText("Its 2 tags go with it");
    await asked.getByRole("button", { name: "Delete image", exact: true }).click();
    await inMenu([]);
    await expect(overview.getByText(`${own}:1.0.0`)).toHaveCount(0);
  } finally {
    await overview.close();
    await remove();
  }
});

test("how to push is a window over the list, at its own address, from the menu's “+” too", async ({ page, request }) => {
  await push(request, `window-${unique(page)}`);
  const list = `${P}/-/container_registry`;
  const here = (path: string) => expect(page).toHaveURL(new RegExp(`${path}$`));
  const push_ = page.getByRole("link", { name: "Push an image" });
  const window_ = page.getByRole("dialog", { name: "Push an image" });
  await page.goto(`${P}/-/releases`);
  await page.goto(list);
  await push_.click();
  await expect(window_).toContainText(`docker push`);
  await here(`${list}/new`);
  // closed, the list's address again and the keyboard back where it was; not once more in the history
  await page.keyboard.press("Escape");
  await expect(window_).toHaveCount(0);
  await here(list);
  await expect(push_).toBeFocused();
  await page.goBack();
  await here(`${P}/-/releases`);
  // its address opens it, and Done leads to the list
  await page.goto(`${list}/new`);
  await window_.getByRole("button", { name: "Done" }).click();
  await expect(window_).toHaveCount(0);
  await here(list);

  await page.locator(isMobile(page) ? ".page-tabs" : ".sidebar").getByRole("button", { name: "Push to a registry" }).click();
  const menu = page.getByRole("menu", { name: "Push to a registry" }).or(page.getByRole("menu")).first();
  await expect(menu).toContainText("Push to a registry");
  // those to come are said unavailable
  await expect(menu.getByRole("menuitem", { name: /^Cargo/ })).toHaveAttribute("aria-disabled", "true");
  await menu.getByRole("menuitem", { name: "Helm" }).click();
  // over the charts, or in their page while there is none
  await expect(page).toHaveURL(new RegExp(`${P}/-/helm_charts(/new)?$`));
  await expect(page.getByText(/helm push/)).toBeVisible();
});

test("a job says which image it pushed, until its tags are gone", async ({ page, request }) => {
  const ci = "on: push\njobs:\n  release:\n    image: docker:29\n    runs-on: [e2e-images]\n    steps:\n      - run: docker push\n";
  const { project, web, api, remove } = await freshProject(page, "shipped", { ".forgust/workflows/ci.yml": ci, "README.md": "# Shipped\n" });
  let fake: FakeForgustRunner | null = null;
  try {
    const runner = await api("post", `/projects/${project.id}/runners`, { description: "e2e images", tags: ["e2e-images"], run_untagged: false });
    fake = await FakeForgustRunner.start(page.request, E2E_URL, runner.token);
    const job = await fake.next();
    await page.goto(`${web}/-/jobs/${job.id}`);
    await expect(page.locator(".job-pane-head")).toContainText("release");
    const says = page.getByRole("button", { name: /^1 image/ });
    await expect(says).toHaveCount(0);

    // signed in as the job is, by its own token
    const bearer = await signIn(request, project.full_path, "gitlab-ci-token", job.token);
    await pushTo(request, project.full_path, ["main-e37a083f", "2.0.0", "latest"], { bearer });
    await says.click();
    const pushed = page.locator(".pushed-images");
    await expect(pushed).toContainText("linux/amd64");
    // its most precise name first, which its command says, and its commit's sha after the names
    await expect(pushed.locator(".registry-tag")).toHaveText(["2.0.0", "latest", "main-e37a083f"]);
    await expect(pushed.getByRole("button", { name: /^Copy the command for \S+:2\.0\.0$/ })).toBeVisible();
    await fake.finish(job, "success");

    // the tag's page says the job, and leads back to it
    await pushed.getByRole("link", { name: "2.0.0", exact: true }).click();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(new RegExp(":2\\.0\\.0$"));
    await page.getByRole("link", { name: "release", exact: true }).first().click();
    await expect(page).toHaveURL(new RegExp(`${web}/-/jobs/${job.id}`));
    const { repositories } = await api("get", `/projects/${project.id}/registry`);
    for (const tag of ["2.0.0", "latest", "main-e37a083f"]) await api("delete", `/projects/${project.id}/registry/repositories/${repositories[0].id}/tags/${tag}`);
    await expect(says).toHaveCount(0);
  } finally {
    fake?.close();
    await remove();
  }
});
