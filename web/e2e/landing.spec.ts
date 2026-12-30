import { type Page } from "@playwright/test";
import { expect, freshProject, test } from "./fixtures";
import { E2E_URL, FakeForgustRunner } from "./forgust-runner";

// What a merge request says of where it goes: open, the others its merge would put in conflict; merged,
// how far it got. What the server compares is in crates/forgust-server/tests/m3_merge_requests.rs;
// here, what the pages make of it.

type Fresh = Awaited<ReturnType<typeof freshProject>>;

/** A branch from `main`, one commit that writes `files`, and its merge request. */
async function opened({ git, commit, api, project }: Fresh, name: string, files: Record<string, string>): Promise<number> {
  git("checkout", "-q", "-b", name, "main");
  commit(`Say ${name}`, files);
  git("push", "-q", "origin", name);
  const { iid } = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: name, title: `In ${name}` });
  await expect.poll(async () => (await api("get", `/projects/${project.id}/merge_requests/${iid}/merge_status`)).can_merge).toBe(true);
  return iid;
}

const box = (page: Page) => page.locator(".ready-card");
const clash = (page: Page) => box(page).locator(".path-notes li");

test("a merge request says which others its merge puts in conflict, to whoever can merge it", async ({ page, browser }) => {
  test.slow();
  const on = await freshProject(page, "clash", { "README.md": "# Clash\n", "words.txt": "hello\n", "en/words.txt": "bye\n" }, { visibility: "public" });
  const { web, git, commit, api, project, remove } = on;
  try {
    const french = await opened(on, "bonjour", { "words.txt": "bonjour\n" });
    const spanish = await opened(on, "hola", { "words.txt": "hola\n", "en/words.txt": "adios\n" });

    await page.goto(`${web}/-/merge_requests/${french}`);
    await expect(clash(page)).toHaveText(`Merging it puts !${spanish} in conflict: both change words.txt`);
    // nothing is wrong with this one
    await expect(box(page)).toContainText("Ready to merge");
    await expect(box(page)).toContainText("2/2");
    await expect(box(page).locator(".mr-card-title.care")).toHaveCount(0);
    // the other one says the same
    await clash(page).getByRole("link", { name: `!${spanish}` }).click();
    await expect(page.locator(".mr-title")).toHaveText("In hola");
    await expect(clash(page)).toHaveText(`Merging it puts !${french} in conflict: both change words.txt`);

    // a third one, and the page says so by itself
    const german = await opened(on, "guten-tag", { "words.txt": "guten Tag\n", "en/words.txt": "auf Wiedersehen\n" });
    await expect(clash(page)).toHaveText(`Merging it puts !${german} and !${french} in conflict: they change en/words.txt and words.txt too`);
    // gone from one with its last conflict: the third is closed, the first says something else
    await api("post", `/projects/${project.id}/merge_requests/${german}/close`);
    git("checkout", "-q", "bonjour");
    commit("Say it elsewhere", { "words.txt": "hello\n", "fr.txt": "bonjour\n" });
    git("push", "-q", "origin", "bonjour");
    await expect(clash(page)).toHaveCount(0);
    await expect(box(page)).toContainText("Ready to merge");

    // who can't merge it has nothing to decide
    git("checkout", "-q", "-B", "bonjour", "HEAD~1");
    git("push", "-q", "-f", "origin", "bonjour");
    await expect(clash(page)).toHaveCount(1);
    const guest = await (await browser.newContext({ storageState: { cookies: [], origins: [] } })).newPage();
    await guest.goto(`${web}/-/merge_requests/${spanish}`);
    await expect(box(guest)).toContainText("No conflicts with main");
    await expect(clash(guest)).toHaveCount(0);
    await guest.context().close();
  } finally {
    await remove();
  }
});

test("a merged one says how far it got, and so do its commit and the issue it closed", async ({ page }) => {
  test.slow();
  const deploy = (to: string) => `  ${to}: { when: manual, environment: ${to}, steps: [{ run: make deploy }] }\n`;
  const ci = `on: { push: { branches: [main] } }\ndefaults: { image: alpine, runs-on: [e2e-reach] }\njobs:\n${deploy("staging")}${deploy("production")}`;
  const on = await freshProject(page, "reach", { ".forgust/workflows/ci.yml": ci });
  const { web, api, project, remove } = on;
  const { token } = await api("post", `/projects/${project.id}/runners`, { description: "e2e reach", tags: ["e2e-reach"], run_untagged: false });
  const runner = await FakeForgustRunner.start(page.request, E2E_URL, token);
  /** Starts by hand the job that deploys `sha` there, and sees it through. */
  const deployed = async (sha: string, to: string) => {
    const jobs = async () => {
      const [pipeline] = await api("get", `/projects/${project.id}/pipelines?sha=${sha}`);
      return pipeline ? (await api("get", `/projects/${project.id}/pipelines/${pipeline.iid}`)).jobs : [];
    };
    await expect.poll(async () => (await jobs()).length).toBe(2);
    const { id } = (await jobs()).find((j: { name: string }) => j.name === to);
    await api("post", `/projects/${project.id}/jobs/${id}/play`);
    await runner.finish(await runner.next(), "success");
    return id;
  };
  // a step for each place, how it stands said before its name
  const line = page.locator(".mr-card .path-line");
  const now = /today \d\d:\d\d$/;
  try {
    // what runs before it
    const before = on.git("rev-parse", "HEAD");
    await deployed(before, "staging");
    const first = await deployed(before, "production");

    const { iid: issue } = await api("post", `/projects/${project.id}/issues`, { title: "Nobody says hello" });
    const iid = await opened(on, "hello", { "words.txt": "hello\n" });
    await api("put", `/projects/${project.id}/merge_requests/${iid}`, { description: `Closes #${issue}` });
    const { merge_commit_sha: sha } = await api("post", `/projects/${project.id}/merge_requests/${iid}/merge`, { method: "merge" });

    // the branch took it: the rest is to come, and comes by itself
    await page.goto(`${web}/-/merge_requests/${iid}`);
    const awaited = (place: string) => `Waited for: ${place}waits to be deployed`;
    await expect(line).toHaveText([new RegExp(`^Done: main${sha.slice(0, 8)}${now.source}`), awaited("staging"), awaited("production")]);
    await deployed(sha, "staging");
    await expect(line).toHaveText([/^Done: main/, new RegExp(`^Done: staging${now.source}`), awaited("production")]);
    await expect(line.last().getByRole("link", { name: "waits to be deployed" })).toHaveClass(/tone-warn/);

    // whoever waits for it reads as much on the issue: where it is, then its stops after who had it
    await page.goto(`${web}/-/issues/${issue}`);
    const card = page.getByRole("region", { name: "How far it got" });
    const stops = card.locator(".path-step .path-line");
    await expect(card.getByRole("heading")).toHaveText("In staging");
    await expect(card).toContainText("Not in production yet");
    await expect(stops).toHaveText([/You were on it/, new RegExp(`In hello!${iid}$`), /^Done: main/, new RegExp(`^Done: staging${now.source}`), awaited("production")]);
    await deployed(sha, "production");
    // and on the commit, in a sentence
    await page.goto(`${web}/-/commit/${sha}`);
    const says = page.locator(".reach-says");
    await expect(says).toHaveText(/^In production since today \d\d:\d\d$/);

    // production goes back to what ran before it; the release has it all the same
    await api("post", `/projects/${project.id}/jobs/${first}/retry`);
    await runner.finish(await runner.next(), "success");
    await api("post", `/projects/${project.id}/releases`, { tag_name: "v1", ref: "main", name: "One" });
    await page.goto(`${web}/-/merge_requests/${iid}`);
    await expect(line).toHaveText([/^Done: main/, /^Done: staging/, /^Done: v1today/, /^Not done yet: productionrolled back today \d\d:\d\d$/]);
    await line.last().getByRole("link", { name: "rolled back" }).click();
    await expect(page).toHaveURL(/\/-\/environments\/\d+$/);
    await page.goto(`${web}/-/issues/${issue}`);
    await expect(card.getByRole("heading")).toHaveText("In staging");
    await expect(card).toContainText(/No longer in production since today \d\d:\d\d/);
    await page.goto(`${web}/-/commit/${sha}`);
    await expect(says).toHaveText(/^In staging, no longer in production since today \d\d:\d\d$/);
  } finally {
    runner.close();
    await remove();
  }
});
