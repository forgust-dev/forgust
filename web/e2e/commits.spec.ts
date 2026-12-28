import { test, expect, freshProject, isMobile } from "./fixtures";
import { E2E_URL, FakeForgustRunner } from "./forgust-runner";
import type { Page } from "@playwright/test";

// A branch's commits: List says where it stands, a row each merge request; Tree says the same, and
// draws what is coming into it. What the server answers of each (the ways to merge, a stack, conflicts)
// is in crates/forgust-server/tests/m3_merge_requests.rs; here, what the page makes of it.

type Fresh = Awaited<ReturnType<typeof freshProject>>;

const titles = (page: Page, rows: string) => page.locator(`${rows} .flow-name`);
/** The row, or the open one, that a title is on. */
const row = (page: Page, title: string, rows = ".flow-came") => page.locator(rows, { has: page.getByRole("link", { name: title, exact: true }) });
const says = (page: Page) => page.locator(".flow-now").getByRole("status");

/** A branch from `main` as it is now, with a commit for each of `files`, pushed. */
function branch({ git, commit }: Fresh, name: string, files: [message: string, file: string, content: string][], from = "origin/main") {
  git("fetch", "-q", "origin");
  git("checkout", "-q", "--no-track", "-b", name, from);
  for (const [message, file, content] of files) commit(message, { [file]: content });
  git("push", "-q", "origin", name);
}
/** What is pushed to `main` itself. */
function onMain({ git }: Fresh, make: () => void) {
  git("fetch", "-q", "origin");
  git("checkout", "-q", "-B", "main", "origin/main");
  make();
  git("push", "-q", "origin", "main");
}
async function open({ api, project }: Fresh, source_branch: string, title: string, more: { description?: string; stack_on_iid?: number } = {}): Promise<number> {
  const { iid } = await api("post", `/projects/${project.id}/merge_requests`, { source_branch, title, ...more });
  // a layer waits for the one it is on
  await expect.poll(async () => (await api("get", `/projects/${project.id}/merge_requests/${iid}/merge_status`)).can_merge).toBe(!more.stack_on_iid);
  return iid;
}
const merge = ({ api, project }: Fresh, iid: number, method: string) => api("post", `/projects/${project.id}/merge_requests/${iid}/merge`, { method });

test("each way into a branch has its row, which unfolds what it put there", async ({ page }) => {
  test.slow();
  const on = await freshProject(page, "ways", { "README.md": "# Ways\n" });
  const { web, git, commit, remove } = on;
  try {
    const came = async (name: string, method: string, its = ["one", "two"]) => {
      branch(on, name, its.map((n) => [`${name}: ${n}`, `${name}/${n}.txt`, n]));
      await merge(on, await open(on, name, `Came by ${name}`), method);
    };
    await came("merge", "merge");
    await came("squash", "squash", ["one", "two", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12"]);
    await came("rebase", "rebase");
    await came("itself", "merge", ["it"]);
    onMain(on, () => {
      commit("docs: a typo", { "README.md": "# Way\n" });
      git("checkout", "-q", "-b", "side");
      commit("on the side", { "side.txt": "1" });
      git("checkout", "-q", "main");
      git("merge", "-q", "--no-ff", "side", "-m", "Merge the side");
    });
    await came("fast", "fast_forward");

    await page.goto(`${web}/-/commits/main`);
    const all = ["Came by fast", "Merge the side", "docs: a typo", "Came by itself", "Came by rebase", "Came by squash", "Came by merge", "init"];
    await expect(titles(page, ".flow-came")).toHaveText(all);
    // one goes to its merge request, a commit without one to itself
    await expect(row(page, "Came by squash").getByRole("link", { name: "Came by squash" })).toHaveAttribute("href", `${web}/-/merge_requests/2`);
    await expect(row(page, "docs: a typo").getByRole("link", { name: "docs: a typo" })).toHaveAttribute("href", new RegExp(`${web}/-/commit/[0-9a-f]{40}$`));
    // a merge request of one commit says no more than its title
    await expect(row(page, "Came by itself").getByRole("button", { name: /commit|squash/ })).toHaveCount(0);
    // on the branch, or left by it and back, or only beside it
    const beside = page.locator(".flow-lines .twig[d^=M]");
    const unfolds = async (title: string, name: string, its: string[], drawn: string[] = []) => {
      const button = row(page, title).getByRole("button", { name });
      await button.click();
      await expect(button).toHaveAttribute("aria-expanded", "true");
      await expect(titles(page, ".flow-sub")).toHaveText(its);
      expect(await beside.evaluateAll((all) => all.map((path) => path.getAttribute("class")))).toEqual(drawn);
      await button.click();
      await expect(page.locator(".flow-sub")).toHaveCount(0);
    };
    await unfolds("Came by merge", "2 commits", ["merge: two", "merge: one"], ["twig"]);
    await unfolds("Came by rebase", "2 commits", ["rebase: two", "rebase: one"]);
    await unfolds("Came by fast", "2 commits", ["fast: two", "fast: one"]);
    await unfolds("Merge the side", "1 commit", ["on the side"], ["twig"]);
    // squashed, the branch does not have them: ten, and its page has the others
    const ten = ["12", "11", "10", "9", "8", "7", "6", "5", "4", "3"].map((n) => `squash: ${n}`);
    await unfolds("Came by squash", "12 squashed", ten, ["twig apart"]);
    await row(page, "Came by squash").getByRole("button", { name: "12 squashed" }).click();
    await expect(page.getByRole("link", { name: "and 2 more" })).toHaveAttribute("href", `${web}/-/merge_requests/2/commits`);

    // one commit found of those a rebase put there is not one squashed
    const filter = page.getByRole("searchbox", { name: "Filter commits" });
    await filter.fill("rebase: two");
    await expect(titles(page, ".flow-came")).toHaveText(["Came by rebase"]);
    await expect(page.locator(".flow-came").getByRole("button", { name: /commit|squash/ })).toHaveCount(0);
    await filter.fill("Came by squash");
    await expect(titles(page, ".flow-came")).toHaveText(["Came by squash"]);
    await expect(row(page, "Came by squash").getByRole("button", { name: "12 squashed" })).toBeVisible();
    await filter.fill("");
    await expect(titles(page, ".flow-came")).toHaveText(all);

    // its words have the preview of what it leads to, the rest of the row does not
    if (!isMobile(page)) {
      const preview = page.locator(".hover-card");
      const words = (title: string) => row(page, title).getByRole("link", { name: title }).locator("span");
      await words("Came by rebase").hover();
      await expect(preview).toContainText(/Merged.*!3.*Came by rebase.*2 files, \+2 −0/s);
      await words("docs: a typo").hover();
      await expect(preview).toContainText(/Commit.*docs: a typo.*1 file changed \+1 −1/s);
      await row(page, "docs: a typo").hover({ position: { x: 20, y: 20 } });
      await page.waitForTimeout(600);
      await expect(preview).toHaveCount(0);
    }

    // the tree says it the same, by the keyboard; the address says which one, and this browser keeps it
    await page.getByRole("radio", { name: "List" }).focus();
    await page.keyboard.press("ArrowRight");
    await expect(page).toHaveURL(/\?view=tree$/);
    await expect(page.getByText("Nothing is waiting. A new merge request shows here.")).toBeVisible();
    await expect(titles(page, ".flow-came")).toHaveText(all);
    await page.goto(`${web}/-/commits/main`);
    await expect(page.locator(".flow.tree")).toBeVisible();
    // a link says which one it shows, whatever is kept
    await page.goto(`${web}/-/commits/main?view=list`);
    await expect(page.locator(".flow.flat")).toBeVisible();
    // read days later, each has its row still, under its day, and what it holds unfolds from one place
    await page.clock.setFixedTime(Date.now() + 5 * 86_400_000);
    for (const view of ["list", "tree"]) {
      await page.goto(`${web}/-/commits/main?view=${view}`);
      await expect(titles(page, ".flow-came")).toHaveText(all);
      await expect(page.locator(".flow-day").first()).toBeVisible();
      const folds = page.locator(".flow-came").getByRole("button", { name: /commit|squash/ });
      await expect(folds).toHaveCount(5);
      expect(new Set(await folds.evaluateAll((all) => all.map((b) => Math.round(b.getBoundingClientRect().right)))).size).toBe(1);
    }
    await unfolds("Came by squash", "12 squashed", ten, ["twig apart"]);

    // a file's history is a commit a line
    await page.goto(`${web}/-/commits/main/README.md`);
    await expect(page.locator(".commit-row")).toHaveCount(2);
    // nothing comes into a commit: its list alone
    await page.goto(`${web}/-/commits/${git("rev-parse", "side")}`);
    await expect(titles(page, ".flow-came").first()).toHaveText("on the side");
    await expect(page.getByRole("radio", { name: "Tree" })).toHaveCount(0);
  } finally {
    await remove();
  }
});

test("the tree draws what is coming into a branch, reviews one in its place and lets it in", async ({ page, errors }) => {
  test.slow();
  const on = await freshProject(page, "coming", { "README.md": "# Coming\n", "words.txt": "hello\n" });
  const { web, git, remove } = on;
  try {
    branch(on, "cart", [["feat!: a cart", "src/cart.ts", "export const cart = [];\n"], ["test: the cart", "src/cart.test.ts", "cart;\n"]]);
    const cart = await open(on, "cart", "A cart", { description: "It holds what one **buys**.\n\nAnd more." });
    // on it, a layer; beside, two that change the same line, and a branch without a merge request
    branch(on, "pay", [["feat: pay", "src/pay.ts", "export const pay = 1;\n"]], "cart");
    const pay = await open(on, "pay", "Pay for it", { stack_on_iid: cart });
    branch(on, "bonjour", [["Say bonjour", "words.txt", "bonjour\n"]]);
    const bonjour = await open(on, "bonjour", "In French");
    branch(on, "hola", [["Say hola", "words.txt", "hola\n"]]);
    const hola = await open(on, "hola", "In Spanish");
    branch(on, "idea", [["An idea", "idea.txt", "?\n"]]);

    // opened on it, it comes whole: not as the list first, which what is coming would push down. Past a
    // second, the commits are there without it
    const coming = /\/graph\/open\?/;
    const shown: number[] = [];
    await page.route(coming, async (route) => {
      for (const wait of [500, 1_500]) {
        await page.waitForTimeout(wait);
        shown.push(await page.locator(".flow-came").count());
      }
      await route.continue();
    });
    await page.goto(`${web}/-/commits/main?view=tree`);
    // the next one to get in is the closest to now, a layer after what it is on
    const next = titles(page, ".flow-next");
    await expect(next).toHaveText(["Pay for it", "In Spanish", "In French", "A cart"]);
    expect(shown).toEqual([0, 1]);
    await page.unroute(coming);
    // refused, the commits are there too, and what is coming said to be missing
    await page.route(coming, (route) => route.fulfill({ status: 500, contentType: "application/json", body: '{"message":"no"}' }));
    await page.reload();
    await expect(titles(page, ".flow-came")).toHaveCount(1);
    await expect(next).toHaveCount(0);
    await expect(page.locator("main .alert.error")).toBeVisible({ timeout: 10_000 });
    await page.unroute(coming);
    errors.length = 0;
    await page.goto(`${web}/-/commits/main?view=tree`);
    await expect(next).toHaveCount(4);
    await expect(row(page, "Pay for it", ".flow-next")).toContainText("2/2");
    await expect(row(page, "A cart", ".flow-next")).toContainText("Breaking");
    await expect(row(page, "A cart", ".flow-next")).toContainText("Ready to merge");
    await expect(page.locator(".flow-clash")).toHaveText("Only one can land as it is: both change words.txt");
    // their own commits, each on its branch: one without a merge request too, its line from now
    const pushed = titles(page, ".flow-push");
    await expect(pushed).toHaveCount(5);
    expect((await pushed.allTextContents()).sort()).toEqual(["An idea", "Say bonjour", "Say hola", "feat: pay", "test: the cart"]);
    await expect(row(page, "An idea", ".flow-push").locator(".flow-branch")).toHaveText("idea");
    await expect(page.locator(".flow-lines .flow-lane .live[d^=M]")).toHaveCount(5);

    // one open in its place: its start, its files, where it stands; Esc closes it, the keys back on its button
    const review = page.getByRole("button", { name: `Review !${cart}` });
    await review.focus();
    await page.keyboard.press("Enter");
    const card = row(page, "A cart", ".flow-next");
    await expect(card.getByText("It holds what one buys.")).toBeVisible();
    await expect(card.locator(".flow-file")).toHaveCount(2);
    await expect(card.getByText("Up to date")).toBeVisible();
    await expect(card.getByRole("link", { name: "Open the changes" })).toHaveAttribute("href", `${web}/-/merge_requests/${cart}/diffs`);
    await expect(card.getByRole("button", { name: /Rebase|Reset|Cherry/ })).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect(card.getByText("It holds what one buys.")).toHaveCount(0);
    await expect(review).toBeFocused();

    // it gets in: under now, and what was on it is next; nobody had to reload
    await review.click();
    await card.getByRole("button", { name: "Merge", exact: true }).click();
    await expect(titles(page, ".flow-came").first()).toHaveText("A cart");
    await expect(next).toHaveCount(3);
    await expect(next).toHaveText(["In Spanish", "In French", "Pay for it"]);
    // by somebody else too, and the other one of the two is in conflict from then on
    await merge(on, bonjour, "squash");
    await expect(titles(page, ".flow-came").first()).toHaveText("In French");
    await expect(row(page, "In Spanish", ".flow-next")).toContainText("Conflicts with main");
    await expect(page.locator(".flow-clash")).toHaveCount(0);
    await page.getByRole("button", { name: `Review !${hola}` }).click();
    await expect(row(page, "In Spanish", ".flow-next").getByRole("button", { name: "Merge", exact: true })).toBeDisabled();
    await expect(row(page, "In Spanish", ".flow-next")).toContainText("Resolve its conflicts with main first");
    expect(pay).toBeGreaterThan(cart);
    // a push to one that is open shows by itself
    git("checkout", "-q", "idea");
    on.commit("A better idea", { "idea.txt": "!\n" });
    git("push", "-q", "origin", "idea");
    await expect(pushed.first()).toHaveText("A better idea");
  } finally {
    await remove();
  }
});

test("a branch broken then fixed, what production lacks, and what is new since the last visit", async ({ page }) => {
  test.slow();
  const ci = (jobs: string) => `on: push\ndefaults: { image: alpine, runs-on: [e2e-commits] }\njobs:\n  test: { steps: [{ run: make test }] }\n${jobs}`;
  const on = await freshProject(page, "stands", { ".forgust/workflows/ci.yml": ci("  deploy: { needs: [test], environment: production, steps: [{ run: make deploy }] }\n") });
  const { project, web, api, commit, remove } = on;
  const { token } = await api("post", `/projects/${project.id}/runners`, { description: "e2e commits", tags: ["e2e-commits"], run_untagged: false });
  const runner = await FakeForgustRunner.start(page.request, E2E_URL, token);
  const job = async (name: string, outcome: "success" | "failed") => {
    const given = await runner.next();
    expect(given.name).toBe(name);
    await runner.finish(given, outcome);
  };
  try {
    await job("test", "success");
    await page.goto(`${web}/-/commits/main`);
    await expect(says(page)).toBeVisible();
    await expect(says(page)).not.toContainText("production");
    // deployed while it is read
    await job("deploy", "success");
    await expect(says(page)).toContainText("Everything is in production since today");
    await expect(page.locator(".flow-mark")).toHaveCount(0);
    // that visit was hours ago: said from another page, this one keeps its own as it leaves
    await page.goto(web);
    await page.evaluate((key) => {
      const all = JSON.parse(localStorage.getItem(key)!);
      all.main.now.at -= 5 * 3_600_000;
      localStorage.setItem(key, JSON.stringify(all));
    }, `forgust.commits.seen.${project.id}`);
    await page.goto(`${web}/-/commits/main`);
    await expect(says(page)).toContainText("Everything is in production");

    onMain(on, () => commit("feat!: another way", { ".forgust/workflows/ci.yml": ci("") }));
    await job("test", "failed");
    await expect(says(page)).toContainText("1 commit not in production yet");
    await expect(says(page)).toContainText("1 breaking");
    await expect(row(page, "feat!: another way").getByRole("link", { name: "Broke main", exact: true })).toHaveAttribute("href", `${web}/-/pipelines/2`);
    onMain(on, () => commit("fix: that way", { "fix.txt": "1" }));
    const fixing = await runner.next();
    // it runs: its dot turns
    await expect(row(page, "fix: that way").locator(".st")).toBeVisible();
    await expect(page.locator(".flow-lines .turning")).toHaveCount(1);
    await runner.finish(fixing, "success");
    await expect(row(page, "feat!: another way")).toContainText(/Broke main for \d+s/);
    await expect(page.locator(".flow-lines .turning")).toHaveCount(0);

    // back today: the lines where this browser left it, and above what production has
    await page.reload();
    const rows = page.locator(".flow-rows > .flow-row");
    await expect(rows.filter({ hasText: /new in main since your last visit/ })).toHaveText(isMobile(page) ? /^2 new in main since your last visit$/ : /^2 new in main since your last visit, (today|yesterday) \d\d:\d\d$/);
    await expect(rows.filter({ hasText: /^In production since today/ })).toBeVisible();
    const order = async () => (await rows.allTextContents()).map((x) => /fix: that way|another way|since your last visit|In production|init/.exec(x)?.[0]).filter(Boolean);
    expect(await order()).toEqual(["fix: that way", "another way", "since your last visit", "In production", "init"]);
    // to open a commit and come back is the same visit
    await row(page, "fix: that way").getByRole("link", { name: "fix: that way" }).click();
    await expect(page.locator(".flow")).toHaveCount(0);
    await page.goBack();
    await expect(page.getByText("since your last visit")).toBeVisible();
    // the tree says the same
    await page.getByRole("radio", { name: "Tree" }).check({ force: true });
    await expect(page.locator(".flow.tree")).toBeVisible();
    expect(await order()).toEqual(["fix: that way", "another way", "since your last visit", "In production", "init"]);

    // a branch that starts there has the commit that failed, and was not broken by it
    onMain(on, () => on.git("push", "-q", "origin", "HEAD:refs/heads/later"));
    await page.goto(`${web}/-/commits/later?view=list`);
    const another = row(page, "feat!: another way");
    await expect(another.getByRole("link", { name: /failed/i })).toHaveAttribute("href", `${web}/-/pipelines/2`);
    await expect(another).not.toContainText("Broke");
    // what runs there says nothing of main, either
    await expect(row(page, "fix: that way").locator(".st")).toBeVisible();
    // the menu's Files follows the branch
    if (!isMobile(page)) await expect(page.locator("nav").getByRole("link", { name: "Files" })).toHaveAttribute("href", `${web}/-/tree/later`);
    await page.goto(`${web}/-/commits/main?view=list`);
    await expect(another).toContainText(/Broke main for \d+s/);
    await expect(row(page, "fix: that way").locator(".st")).toHaveCount(0);
  } finally {
    runner.close();
    await remove();
  }
});

test("without a production it counts from the last release; a filter and a block keep what they name", async ({ page }) => {
  test.slow();
  const crate = (name: string) => `[package]\nname = "${name}"\nversion = "0.1.0"\nedition = "2024"\n`;
  const on = await freshProject(page, "found", {
    "Cargo.toml": '[workspace]\nmembers = ["api", "store"]\n',
    "api/Cargo.toml": crate("api"),
    "api/src/main.rs": "fn main() {}\n",
    "store/Cargo.toml": crate("store"),
    "store/src/lib.rs": "pub fn get() {}\n",
  });
  const { project, web, api, commit, remove } = on;
  try {
    await page.goto(`${web}/-/commits/main`);
    await expect(says(page)).toContainText("Last commit just now");
    await api("post", `/projects/${project.id}/releases`, { tag_name: "v1.0.0", ref: "main", name: "First" });
    let [hooks, sha] = ["", ""];
    onMain(on, () => {
      hooks = commit("feat: webhooks", { "api/src/main.rs": "fn main() { store::get() }\n" });
      sha = commit("fix: read twice", { "store/src/lib.rs": "pub fn get() { get() }\n" });
      commit("fix: a webhook is sent once\n\nBREAKING CHANGE: retries are gone", { "api/src/main.rs": "fn main() {}\n", "README.md": "# Found\n" });
    });
    await page.goto(`${web}/-/commits/main`);
    await expect(says(page)).toContainText("3 commits since First");
    await expect(says(page).getByRole("link", { name: "First" })).toHaveAttribute("href", `${web}/-/releases/v1.0.0`);
    await expect(page.locator(".flow-mark")).toHaveCount(0);
    await expect(row(page, "init").getByRole("link", { name: "v1.0.0" })).toBeVisible();
    await expect(row(page, "fix: a webhook is sent once")).toContainText("Breaking");

    // words of a message, wherever they are; the address keeps them
    const filter = page.getByRole("searchbox", { name: "Filter commits" });
    await filter.fill("WEBHOOK");
    await expect(titles(page, ".flow-came")).toHaveText(["fix: a webhook is sent once", "feat: webhooks"]);
    await expect(says(page)).toHaveText("2 commits say “WEBHOOK”");
    await expect(page).toHaveURL(/\?search=WEBHOOK$/);
    // the start of a sha, and one that is not there
    await filter.fill(sha.slice(0, 8));
    await expect(titles(page, ".flow-came")).toHaveText(["fix: read twice"]);
    await expect(says(page)).toContainText(`${sha.slice(0, 8)} is in main`);
    await filter.fill("!99");
    await expect(says(page)).toContainText("!99 is not in main");
    await expect(page.locator(".flow-came")).toHaveCount(0);
    await filter.fill("");
    await expect(page.locator(".flow-came")).toHaveCount(4);

    // the Smart View's blocks: each row names its own, until one is chosen
    await api("put", `/projects/${project.id}/smart_view`, { enabled: true });
    await expect.poll(async () => (await api("get", `/projects/${project.id}/repository/map`)).map?.blocks.length, { timeout: 30_000 }).toBeGreaterThan(1);
    await page.goto(`${web}/-/commits/main`);
    const pick = page.getByRole("combobox", { name: "Block of the Smart View" });
    if (!isMobile(page)) await expect(row(page, "fix: read twice").getByRole("link", { name: "store" })).toBeVisible();
    await pick.click();
    await page.getByRole("option", { name: "store" }).click();
    await expect(page).toHaveURL(/\?block=store$/);
    await expect(titles(page, ".flow-came")).toHaveText(["fix: read twice", "init"]);
    await expect(says(page)).toContainText("1 of 3 commits since First changes store");
    await expect(row(page, "fix: read twice").getByRole("link", { name: "store" })).toHaveCount(0);
    // one that is there, and has nothing to do with it
    await filter.fill(hooks.slice(0, 8));
    await expect(says(page)).toHaveText(`${hooks.slice(0, 8)} is in main, but changes nothing in store`);
    await filter.fill("");
    await expect(page).toHaveURL(/\?block=store$/);
    await page.reload();
    await expect(titles(page, ".flow-came")).toHaveText(["fix: read twice", "init"]);

    // what changes the map itself says so once the map is made, and leads to it as it was then
    await page.goto(`${web}/-/commits/main`);
    let needs = "";
    onMain(on, () => {
      needs = commit("feat: the api reads the store", { "api/Cargo.toml": `${crate("api")}\n[dependencies]\nstore = { path = "../store" }\n` });
    });
    const onMap = row(page, "feat: the api reads the store").locator(".flow-map");
    await expect(onMap).toHaveAttribute("href", `${web}/-/smart_view?history=${needs}`, { timeout: 30_000 });
    const first = row(page, "init").locator(".flow-map");
    await expect(first).toBeVisible();
    await expect(page.locator(".flow-map")).toHaveCount(2);
    await expect(onMap).toHaveAccessibleName(isMobile(page) ? "Smart View" : /^Changes the Smart View's map\s+api now uses store$/);
    if (!isMobile(page)) {
      await onMap.hover();
      await expect(page.getByRole("tooltip")).toHaveText("Changes the Smart View's map\napi now uses store");
      await first.hover();
      await expect(page.getByRole("tooltip")).toHaveText("Changes the Smart View's map\nAdds 2 blocks: api and store");
    }
    await onMap.click();
    await expect(page.getByText("api now uses store")).toBeVisible();

    // forty at a time: what is older comes under them, which stay as they are
    onMain(on, () => {
      for (let i = 1; i <= 40; i++) commit(`chore: step ${i}`, { "api/steps.txt": `${i}` });
    });
    await page.goto(`${web}/-/commits/main`);
    await expect(titles(page, ".flow-came")).toHaveCount(40);
    const named = row(page, "chore: step 40").getByRole("link", { name: "api" });
    await expect(named).toHaveCount(isMobile(page) ? 0 : 1);
    if (!isMobile(page)) {
      // the room of these names is there before them: no title is cut as they come
      const room = () => row(page, "chore: step 40").locator(".flow-where").evaluate((e) => e.getBoundingClientRect().width);
      const its = await room();
      const blocks = /\/graph\/blocks\?commits=/;
      let early = 0;
      await page.route(blocks, async (route) => {
        await page.waitForTimeout(500);
        early = await room();
        await route.continue();
      });
      await page.reload();
      await expect(named).toHaveCount(1);
      expect(early).toBe(its);
      await page.unroute(blocks);
    }
    await page.getByRole("button", { name: "Older" }).click();
    await expect(titles(page, ".flow-came")).toHaveCount(45);
    await expect(titles(page, ".flow-came").last()).toHaveText("init");
    await expect(row(page, "fix: read twice").getByRole("link", { name: "store" })).toHaveCount(isMobile(page) ? 0 : 1);
    await expect(named).toHaveCount(isMobile(page) ? 0 : 1);
    await expect(page.getByRole("button", { name: "Older" })).toHaveCount(0);

    // made with several technologies, their logos say it at a glance, the blocks in their tip
    onMain(on, () => {
      commit("feat: the shop's page", { "shop/package.json": '{ "name": "shop" }\n', "shop/index.ts": "export {};\n", "store/src/lib.rs": "pub fn get() {}\n" });
    });
    const logos = row(page, "feat: the shop's page").locator(".flow-logos").getByRole("img");
    await expect(logos).toHaveCount(isMobile(page) ? 0 : 2, { timeout: 30_000 });
    await expect(named).toHaveCount(0);
    if (!isMobile(page)) {
      await expect(logos.nth(0)).toHaveAccessibleName("TypeScript: shop");
      await expect(logos.nth(1)).toHaveAccessibleName("Rust: store");
      // in view first: to scroll closes a tip
      await row(page, "feat: the shop's page").hover();
      await logos.nth(1).hover();
      await expect(page.getByRole("tooltip")).toHaveText("Rust: store");
    }
  } finally {
    await remove();
  }
});

test("on a phone a finger reaches each fact of a row, and the map's icon makes none taller", async ({ page }) => {
  test.skip(!isMobile(page), "what a finger takes");
  // the kit's: "3 commits" stands right under its pills
  await page.goto("/-/ui");
  const broke = page.locator(".flow").first().locator(".flow-came", { hasText: "refunds by the API" });
  const fold = broke.getByRole("button", { name: "3 commits" });
  const icon = broke.locator(".flow-spare");
  await expect(icon).toBeVisible();
  const height = () => broke.evaluate((e) => e.getBoundingClientRect().height);
  const had = await height();
  await icon.evaluate((e: HTMLElement) => e.style.setProperty("display", "none"));
  expect(await height()).toBe(had);
  await fold.click();
  await expect(fold).toHaveAttribute("aria-expanded", "true");
});
