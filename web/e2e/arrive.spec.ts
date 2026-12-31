import type { Page, Route } from "@playwright/test";
import { at, byMenu, expect, freshProject, isMobile, test } from "./fixtures";

// From a page to the next (shell/arrive.ts): the page left stays until the next one is whole, 0.4 s at most.

/** What the page's middle and the menu show at each frame from now on, each change once. */
async function watch(page: Page) {
  await page.evaluate(() => {
    const seen: string[] = [];
    Object.assign(window, { seen });
    const look = () => {
      const has = (selector: string) => !!document.querySelector(`main ${selector}`);
      const middle = [has(".issue-row") && "list", has(".mr-title") && !has(".job-pane") && "issue", has(".note") && "comments", has(".empty:not(:has(h2))") && "nothing there", has(".code-glance") && "overview", has(".code-layout") && "files", has(".ft-note") && "a folder's loader", has(".job-pane") && "job", has(".empty h2") && "not found"].filter(Boolean).join(" + ") || "nothing";
      const now = `${middle} (${document.querySelector(".sidebar .side-link.active .side-label")?.textContent ?? ""})`;
      if (seen.at(-1) !== now) seen.push(now);
      requestAnimationFrame(look);
    };
    look();
  });
  return () => page.evaluate(() => (window as unknown as { seen: string[] }).seen);
}

test("a page arrives whole, the one left on screen until then", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "arrive", { "README.md": "# Arrive\n" });
  try {
    const issue = await api("post", `/projects/${project.id}/issues`, { title: "The cart forgets", description: "It does." });
    await api("post", `/projects/${project.id}/issues/${issue.iid}/notes`, { body: "Seen here too" });
    // the server's answers that come last: a moment after the others, or once let through
    let late = () => new Promise<void>((ok) => setTimeout(ok, 100));
    const answers = async (route: Route) => {
      await late();
      await route.continue();
    };
    await page.route(/\/issues\/\d+\/notes/, answers);
    await page.route(/\/milestones\?/, answers);
    const link = page.locator(".issue-row").getByRole("link", { name: "The cart forgets" });
    const comment = page.getByText("Seen here too");

    // a machine too busy to answer in 0.4 s takes another try
    await expect(async () => {
      await page.goto(`${web}/-/issues`);
      await expect(link).toBeVisible();
      const seen = await watch(page);
      await link.click();
      await expect(comment).toBeVisible();
      expect((await seen()).map((s) => s.replace(/ \(.*/, ""))).toEqual(["list", "issue + comments"]);
    }).toPass();

    if (!isMobile(page)) {
      // the menu's entry answers to the click, before its page is there
      await expect(async () => {
        await page.goto(`${web}/-/issues`);
        await expect(link).toBeVisible();
        const seen = await watch(page);
        await page.locator(".sidebar").getByRole("link", { name: "Milestones" }).click();
        await at(page, `${web}/-/milestones`);
        await expect(link).toHaveCount(0);
        expect(await seen()).toEqual(["list (Issues)", "list (Milestones)", "nothing there (Milestones)"]);
      }).toPass();
      // a section's own menu comes with its page, not before it
      await page.route(/\/repository\/tree\?/, answers);
      await expect(async () => {
        await page.goto(web);
        await expect(page.locator("main .code-glance")).toBeVisible();
        const seen = await watch(page);
        await page.locator(".sidebar").getByRole("link", { name: "Code", exact: true }).click();
        await expect(page.locator("main .code-layout")).toBeVisible();
        expect(await seen()).toEqual(["overview (Overview)", "overview (Code)", "files (Files)"]);
      }).toPass();
    }

    // later than that, the page comes without it; what the issue leads to was asked for meanwhile,
    // the list still on screen, not once the slowest was here
    await expect(async () => {
      let letThrough = () => {};
      const held = new Promise<void>((ok) => (letThrough = ok));
      late = () => held;
      await page.goto(`${web}/-/issues`);
      await expect(link).toBeVisible();
      await page.evaluate(() => {
        const real = window.fetch;
        window.fetch = (what, how) => {
          if (String(what).includes("/milestones?state=active")) Object.assign(window, { meanwhile: !!document.querySelector("main .issue-row") });
          return real(what, how);
        };
      });
      await link.click();
      await expect(page.locator(".mr-title")).toHaveText("The cart forgets");
      await expect(comment).toHaveCount(0);
      expect(await page.evaluate(() => (window as unknown as { meanwhile?: boolean }).meanwhile)).toBe(true);
      letThrough();
      await expect(comment).toBeVisible();
    }).toPass();
  } finally {
    await remove();
  }
});

test("Back: a page in memory still is there at once, another arrives whole as from a link", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "back", { "README.md": "# Back\n" });
  try {
    await api("post", `/projects/${project.id}/issues`, { title: "The cart forgets" });
    const row = page.locator(".issue-row").getByRole("link", { name: "The cart forgets" });
    const title = page.locator(".mr-title");
    await page.goto(`${web}/-/issues`);
    await row.click();
    await expect(title).toHaveText("The cart forgets");
    // drawn before the browser shows a frame: a phone's swipe back does not end on the page left
    const back = () =>
      page.evaluate(
        () =>
          new Promise<boolean>((ok) => {
            window.addEventListener("popstate", () => requestAnimationFrame(() => ok(!!document.querySelector("main .issue-row"))), { once: true });
            history.back();
          }),
      );
    expect(await back()).toBe(true);
    await expect(title).toHaveCount(0);

    // a reload forgets it: the page left stays until the list is here
    await page.route(/\/issues_by_turn\?/, async (route) => {
      await new Promise((ok) => setTimeout(ok, 100));
      await route.continue();
    });
    await expect(async () => {
      await page.goto(`${web}/-/issues`);
      await row.click();
      await expect(title).toHaveText("The cart forgets");
      await page.reload();
      await expect(title).toHaveText("The cart forgets");
      const seen = await watch(page);
      expect(await back()).toBe(false);
      await expect(row).toBeVisible();
      expect((await seen()).map((s) => s.replace(/ \(.*/, "").replace(/ \+ comments/, "")).filter((s, i, all) => s !== all[i - 1])).toEqual(["issue", "list"]);
    }).toPass();
  } finally {
    await remove();
  }
});

test("a reload finds the place that was read, a page opened anew its top", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "reload", { "README.md": "# Reload\n" });
  try {
    const issue = await api("post", `/projects/${project.id}/issues`, { title: "A long one", description: "Some words.\n\n".repeat(120) });
    const y = () => page.evaluate(() => Math.round(window.scrollY));
    await page.goto(`${web}/-/issues/${issue.iid}`);
    await expect(page.locator(".mr-title")).toHaveText("A long one");
    await page.evaluate(() => window.scrollTo(0, 900));
    await expect.poll(y).toBe(900);
    await page.reload();
    await expect(page.locator(".mr-title")).toHaveText("A long one");
    // to a line or two: what comes above a moment later (a font) leaves the text where it is read
    await expect.poll(async () => Math.abs((await y()) - 900)).toBeLessThan(60);
    await page.goto(`${web}/-/issues`);
    await page.locator(".issue-row").getByRole("link", { name: "A long one" }).click();
    await expect(page.locator(".mr-title")).toHaveText("A long one");
    await expect.poll(y).toBe(0);
  } finally {
    await remove();
  }
});

test("code that cannot be loaded is said in the page's place; gone with an update of the server, the page is opened from it", async ({ page, errors }) => {
  const { project, web, api, remove } = await freshProject(page, "code", { "README.md": "# Code\n" });
  try {
    await api("post", `/projects/${project.id}/issues`, { title: "The cart forgets" });
    // a tab opened a minute ago
    await page.addInitScript(() => {
      const now = performance.now.bind(performance);
      performance.now = () => now() + 60_000;
    });
    let gone = true;
    let asked = 0;
    await page.route(/\/assets\/Issues-/, (route) => {
      if (!gone) return route.continue();
      asked++;
      return route.abort();
    });
    await page.goto(web);
    await byMenu(page, "Issues");
    await expect(page.getByRole("heading", { name: "This page could not be shown" })).toBeVisible();
    // it was asked for again and again, the page left still on screen
    await page.waitForTimeout(500);
    expect(asked).toBeLessThan(5);

    // the server's page names other files than this tab's: those are there
    await page.route(
      (url) => url.pathname === "/",
      (route) => {
        if (route.request().resourceType() !== "fetch") return route.continue();
        gone = false;
        return route.fulfill({ contentType: "text/html", body: '<script type="module" src="/assets/index-next.js"></script>' });
      },
    );
    await page.goto(web);
    await page.evaluate(() => Object.assign(window, { before: true }));
    await byMenu(page, "Issues");
    await expect(page.locator(".issue-row")).toHaveText(/The cart forgets/);
    await at(page, `${web}/-/issues`);
    expect(await page.evaluate(() => "before" in window)).toBe(false);
  } finally {
    // the browser's own words for each file refused
    errors.length = 0;
    await remove();
  }
});

/** Only the page's middle. */
const middles = (seen: string[]) => seen.map((s) => s.replace(/ \(.*/, "")).filter((s, i, all) => s !== all[i - 1]);

test("a page being read stays when it could not be read again; one that is not there is asked for once", async ({ page, errors }) => {
  test.skip(isMobile(page), "the sidebar's links");
  const { project, web, api, remove } = await freshProject(page, "stays", { "README.md": "# Stays\n" });
  try {
    const issue = await api("post", `/projects/${project.id}/issues`, { title: "The cart forgets" });
    await page.goto(`${web}/-/issues/${issue.iid}`);
    const comment = page.locator(".composer textarea");
    await comment.fill("Half a comment");
    // a while later the server restarts: an entry of the menu reads its page ahead, in vain
    await page.evaluate(() => {
      const now = Date.now.bind(Date);
      Date.now = () => now() + 60_000;
    });
    let asked = 0;
    const down = /\/api\/v1\/(resolve\?|projects\/\d+$)/;
    await page.route(down, (route) => {
      asked++;
      return route.abort();
    });
    await page.locator(".sidebar").getByRole("link", { name: "Milestones" }).focus();
    await expect.poll(() => asked).toBe(3);
    await page.waitForTimeout(200);
    await expect(comment).toHaveValue("Half a comment");
    await page.unroute(down);

    // its group is hidden from now on
    await page.route(/\/resolve\?path=[^%]+$/, (route) => {
      asked++;
      return route.fulfill({ status: 404, json: { code: "not_found", message: "not found" } });
    });
    await expect(async () => {
      await page.goto(web);
      await expect(page.locator("main .code-glance")).toBeVisible();
      const seen = await watch(page);
      asked = 0;
      await page.locator(".side-link.back").click();
      await expect(page.locator("main").getByRole("heading", { name: "Not found" })).toBeVisible();
      await page.waitForTimeout(200);
      expect(middles(await seen())).toEqual(["overview", "not found"]);
      expect(asked).toBe(1);
    }).toPass();
  } finally {
    // the browser's own words for each request that failed
    errors.length = 0;
    await remove();
  }
});

test("while a page is on its way: a double click goes there once, a search that settles does not come back, what stays is up to date", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "between", { "README.md": "# Between\n" });
  try {
    const name = `The cart ${project.id} forgets`;
    const issue = await api("post", `/projects/${project.id}/issues`, { title: name });
    const title = page.locator(".mr-title");
    // longer than a page is waited for
    const slow = (url: RegExp) =>
      page.route(url, async (route) => {
        await new Promise((ok) => setTimeout(ok, 600));
        await route.continue();
      });
    await slow(/\/issues\/\d+$/);
    await page.goto(`${web}/-/issues`);
    const kept = await page.evaluate(() => history.length);
    await page.locator(".issue-row").getByRole("link", { name }).dblclick();
    await expect(title).toHaveText(name);
    expect(await page.evaluate(() => history.length)).toBe(kept + 1);

    await page.goto(`/search?scope=issues&q=${project.id}`);
    const result = page.locator("main").getByRole("link", { name });
    await expect(result).toBeVisible();
    await page.locator("main").getByRole("searchbox").first().fill(`${project.id} forgets`);
    await result.click();
    await expect(title).toHaveText(name);
    await page.waitForTimeout(400);
    await at(page, `${web}/-/issues/${issue.iid}`);

    // Back before the result is there: the search stays, and what was typed in it is searched
    await page.goto(`/search?scope=issues&q=${project.id}`);
    await expect(result).toBeVisible();
    await page.route(/\/assets\/.*\.js$/, () => {});
    await page.locator("main").getByRole("searchbox").first().fill(`${project.id} remembers`);
    await result.click();
    await at(page, `${web}/-/issues/${issue.iid}`);
    await page.waitForTimeout(400);
    await page.goBack();
    await expect(page).toHaveURL(/remembers/);
    await expect(result).toHaveCount(0);
    await page.unroute(/\/assets\/.*\.js$/);

    if (!isMobile(page)) {
      // the next page's code takes its time: meanwhile this one's answer comes, and Ctrl+K searches
      let come = () => {};
      const answer = new Promise<void>((ok) => (come = ok));
      await page.route(/\/issues_by_turn\?/, async (route) => {
        await answer;
        await route.continue();
      });
      await page.goto(`${web}/-/issues`);
      await expect(page.locator(".sidebar .side-link.active")).toHaveText(/Issues/);
      await page.route(/\/assets\/.*\.js$/, () => {});
      await page.locator(".sidebar").getByRole("link", { name: "Analytics" }).click();
      await at(page, `${web}/-/analytics`);
      const came = page.waitForResponse(/\/issues_by_turn\?/);
      come();
      await came;
      await page.keyboard.press("Control+k");
      const search = page.getByRole("dialog", { name: "Search" });
      await search.locator("input").fill(name);
      await expect(search.getByRole("option").filter({ hasText: name })).toBeVisible();
      await page.keyboard.press("Escape");
      await page.goBack();
      await at(page, `${web}/-/issues`);
      await expect(page.locator(".issue-row").getByRole("link", { name })).toBeVisible();
      await page.unrouteAll({ behavior: "ignoreErrors" });
    }
  } finally {
    await remove();
  }
});

/** The server a little way off. */
const away = (page: Page) =>
  page.route(/\/api\/v1\//, async (route) => {
    await new Promise((ok) => setTimeout(ok, 40));
    await route.continue();
  });

test("a file arrives with the folders it is in", async ({ page }) => {
  test.skip(isMobile(page), "no tree beside a file on a phone");
  const { web, remove } = await freshProject(page, "folders", { "README.md": "# Folders\n", "src/cart/total.ts": "export const total = 1;\n" });
  try {
    await away(page);
    const tree = page.getByRole("tree");
    await expect(async () => {
      await page.goto(`${web}/-/tree/main`);
      await expect(tree.getByText("README.md")).toBeVisible();
      await page.keyboard.press("t");
      await page.keyboard.type("total");
      await expect(page.getByRole("option", { name: "total.ts" })).toBeVisible();
      const seen = await watch(page);
      await page.keyboard.press("Enter");
      await expect(tree.getByText("total.ts")).toBeVisible();
      expect(middles(await seen())).toEqual(["files"]);
    }).toPass();
  } finally {
    await remove();
  }
});

test("a folder opened in the page being left shows what it holds, not another's files", async ({ page }) => {
  test.skip(isMobile(page), "no tree beside a file on a phone");
  const { web, remove } = await freshProject(page, "left", { "README.md": "# Left\n", "one/first.ts": "1;\n", "two/second.ts": "2;\n" });
  try {
    const tree = page.getByRole("tree");
    const files = tree.getByText(/\.ts$/);
    const open = (name: string) => tree.getByRole("treeitem", { name }).locator(".ft-toggle").click();
    await page.goto(`${web}/-/tree/main`);
    await open("two");
    await expect(files).toHaveText(["second.ts"]);
    // the next page's code takes its time
    await page.route(/\/assets\/.*\.js$/, () => {});
    await page.locator(".sidebar").getByRole("link", { name: "Smart View" }).click();
    await at(page, `${web}/-/smart_view`);
    await open("one");
    await expect(files).toHaveText(["first.ts", "second.ts"]);
    await page.goBack();
    await at(page, `${web}/-/tree/main`);
    await expect(files).toHaveText(["first.ts", "second.ts"]);
    await page.unrouteAll({ behavior: "ignoreErrors" });
  } finally {
    await remove();
  }
});

test("a browser without the Navigation API: a page still arrives whole, and a search that settles does not come back", async ({ page }) => {
  await page.addInitScript(() => Object.defineProperty(window, "navigation", { value: undefined }));
  const { project, web, api, remove } = await freshProject(page, "older", { "README.md": "# Older\n" });
  try {
    const name = `The cart ${project.id} forgets`;
    const issue = await api("post", `/projects/${project.id}/issues`, { title: name });
    await api("post", `/projects/${project.id}/issues/${issue.iid}/notes`, { body: "Seen here too" });
    await away(page);
    const result = page.locator("main").getByRole("link", { name });
    const comment = page.getByText("Seen here too");
    await expect(async () => {
      await page.goto(`${web}/-/issues`);
      await expect(result).toBeVisible();
      const seen = await watch(page);
      await result.click();
      await expect(comment).toBeVisible();
      expect(middles(await seen())).toEqual(["list", "issue + comments"]);
    }).toPass();

    await page.goto(`/search?scope=issues&q=${project.id}`);
    await expect(result).toBeVisible();
    // its code comes once the typing has settled
    await page.route(/\/assets\/.*\.js$/, async (route) => {
      await new Promise((ok) => setTimeout(ok, 600));
      await route.continue();
    });
    await page.locator("main").getByRole("searchbox").first().fill(`${project.id} forgets`);
    await result.click();
    await expect(comment).toBeVisible();
    await page.waitForTimeout(400);
    await at(page, `${web}/-/issues/${issue.iid}`);
  } finally {
    await remove();
  }
});

test("what was sent and cannot be read again: a notice says so, until it is", async ({ page, errors }) => {
  const { project, web, api, remove } = await freshProject(page, "missed", { "README.md": "# Missed\n" });
  try {
    const issue = await api("post", `/projects/${project.id}/issues`, { title: "The cart forgets" });
    await page.goto(`${web}/-/issues/${issue.iid}`);
    // the comment goes through, then the server restarts
    let down = false;
    await page.route(/\/issues\/\d+\/notes/, (route) => {
      if (route.request().method() !== "POST") return down ? route.abort() : route.continue();
      down = true;
      return route.continue();
    });
    const box = page.locator(".composer textarea");
    const notice = page.locator(".toast").filter({ hasText: "This page could not be refreshed" });
    await box.fill("Seen here too");
    await page.getByRole("button", { name: "Comment", exact: true }).click();
    // once it was asked for again, twice
    await expect(notice).toBeVisible({ timeout: 10_000 });
    await expect(box).toHaveValue("");
    await expect(page.locator(".mr-title")).toHaveText("The cart forgets");
    await expect(page.locator(".note")).toHaveCount(0);
    down = false;
    await notice.getByRole("button", { name: "Try again" }).click();
    await expect(page.locator(".note")).toContainText("Seen here too");
    await expect(notice).toHaveCount(0);
  } finally {
    // the browser's own words for each request that failed
    errors.length = 0;
    await remove();
  }
});

test("without a network: a server on this very machine is still asked, one that does not answer is said in words", async ({ page, errors }) => {
  const { project, web, api, remove } = await freshProject(page, "offline", { "README.md": "# Offline\n" });
  try {
    await api("post", `/projects/${project.id}/issues`, { title: "The cart forgets" });
    await page.goto(web);
    await expect(page.locator("main .code-glance")).toBeVisible();
    await page.evaluate(() => window.dispatchEvent(new Event("offline")));
    await byMenu(page, "Issues");
    await expect(page.locator(".issue-row")).toHaveText(/The cart forgets/);
    await page.route(/\/issues_by_turn\?/, (route) => route.abort());
    await page.reload();
    await expect(page.locator("main .alert.error")).toHaveText("The server could not be reached. Check your connection.", { timeout: 10_000 });
  } finally {
    errors.length = 0;
    await remove();
  }
});

test("Back to a job: the page left stays until it is there, never an empty one", async ({ page, errors }) => {
  const ci = "on: push\njobs:\n  waits:\n    image: alpine\n    runs-on: [nobody-has-it]\n    steps:\n      - run: make\n";
  const { project, web, api, remove } = await freshProject(page, "job", { ".forgust/workflows/ci.yml": ci });
  try {
    await expect.poll(async () => (await api("get", `/projects/${project.id}/pipelines`)).length, { timeout: 20_000 }).toBe(1);
    const [{ iid }] = await api("get", `/projects/${project.id}/pipelines`);
    const { jobs } = await api("get", `/projects/${project.id}/pipelines/${iid}`);
    await away(page);
    const job = page.locator("main .job-pane");
    // the way out of a job: its section's menu starts with it; on a phone, another section
    const [out, left] = isMobile(page) ? [page.locator(".bottom-bar").getByRole("link", { name: "MR" }), "nothing there"] : [page.locator(".side-link.back"), "overview"];
    await expect(async () => {
      await page.goto(`${web}/-/jobs/${jobs[0].id}`);
      await expect(job).toBeVisible();
      await out.click();
      await expect(page.locator("main").locator(isMobile(page) ? ".empty" : ".code-glance")).toBeVisible();
      // some time later: what it waited for is not known any more
      await page.waitForTimeout(1200);
      const seen = await watch(page);
      await page.evaluate(() => history.back());
      await expect(job).toBeVisible();
      expect(middles(await seen())).toEqual([left, "job"]);
    }).toPass();

    // it ends without a log; a log that cannot be read is not said to be missing
    await api("post", `/projects/${project.id}/jobs/${jobs[0].id}/cancel`);
    await page.goto(`${web}/-/jobs/${jobs[0].id}`);
    await expect(job.locator(".log-body")).toHaveText("This job has no log.");
    await page.route(/\/trace\?/, (route) => route.abort());
    await page.reload();
    await expect(job.locator(".log-body")).toHaveText("The log could not be read to its end. Reload the page to try again.", { timeout: 10_000 });
  } finally {
    errors.length = 0;
    await remove();
  }
});

test("a file opened by its address: the project and its ref come with the address, not asked one after the other", async ({ page }) => {
  const { project, web, remove } = await freshProject(page, "direct", { "src/main.rs": "fn main() {}\n" });
  try {
    const asked: string[] = [];
    page.on("request", (r) => asked.push(decodeURIComponent(r.url())));
    await page.goto(`${web}/-/blob/main/src/main.rs`);
    await expect(page.locator("main")).toContainText("fn main()");
    // (the sidebar asks for its group's)
    expect(asked.filter((u) => u.includes(`/api/v1/resolve?path=${web.slice(1)}`))).toHaveLength(1);
    expect(asked.filter((u) => u.endsWith(`/projects/${project.id}`) || u.includes("/repository/resolve"))).toEqual([]);
  } finally {
    await remove();
  }
});
