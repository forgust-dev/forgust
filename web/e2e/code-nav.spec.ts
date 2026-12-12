import zlib from "node:zlib";
import { test, expect, at, freshProject, isMobile } from "./fixtures";
import type { Locator, Page } from "@playwright/test";

// Code navigation: a name in a file or a diff leads to where it is defined, search-based or exact
// (from a SCIP index a CI job uploaded).

/** Click the middle of `word`'s second character in a line of code. */
async function clickWord(page: Page, line: Locator, word: string, modifiers?: ("Control" | "Meta")[]) {
  const box = await line.evaluate((el, word) => {
    const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    for (let n = walk.nextNode(); n; n = walk.nextNode()) {
      const i = n.textContent!.indexOf(word);
      if (i < 0) continue;
      const r = document.createRange();
      r.setStart(n, i + 1);
      r.setEnd(n, i + 2);
      const b = r.getBoundingClientRect();
      return { x: b.x + b.width / 2, y: b.y + b.height / 2 };
    }
    return null;
  }, word);
  expect(box, `${word} in the line`).not.toBeNull();
  // the mouse has no modifiers of its own: the keyboard holds them
  for (const m of modifiers ?? []) await page.keyboard.down(m);
  await page.mouse.click(box!.x, box!.y);
  for (const m of modifiers ?? []) await page.keyboard.up(m);
}

test("a name leads to its definition, in a file and in a diff", async ({ page }) => {
  const name = `helper${Date.now() % 1_000_000}`;
  const { project, web, api, remove } = await freshProject(page, "nav", {
    "main.rs": `mod util;\n\nfn main() {\n    let n = util::${name}();\n    println!("{n}");\n}\n`,
    "util.rs": `/// Seven.\npub fn ${name}() -> u32 {\n    7\n}\n`,
  });
  try {
    // the push is indexed a moment later
    await expect
      .poll(async () => (await (await page.request.get(`/api/v1/search/code?q=${name}&project_id=${project.id}`)).json()).files.length, { timeout: 30_000 })
      .toBe(2);

    // a click on the name: where it is defined, said to be search-based
    await page.goto(`${web}/-/blob/main/main.rs`);
    await clickWord(page, page.locator("#L4 .hs-x"), name);
    const card = page.getByRole("dialog", { name: `Definitions of ${name}` });
    await expect(card.getByText("Search-based")).toBeVisible();
    const item = card.getByRole("link", { name: /util\.rs/ });
    await expect(item).toContainText(`pub fn ${name}() -> u32 {`);
    await expect(item).toContainText("function · line 2");
    // the keyboard: the first definition has the focus, Enter goes there, Back comes back
    await expect(item).toBeFocused();
    await page.keyboard.press("Enter");
    await at(page, `${web}/-/blob/main/util.rs#L2`);
    await expect(page.locator(".code-line.target")).toContainText(`pub fn ${name}`);
    await page.goBack();
    await at(page, `${web}/-/blob/main/main.rs`);

    // a keyword is not a name: nothing opens, not even for a moment; Esc closes the card
    await page.evaluate(() => {
      const w = window as Window & { cardSeen?: boolean };
      w.cardSeen = false;
      new MutationObserver(() => (w.cardSeen ||= !!document.querySelector(".code-nav"))).observe(document.body, { childList: true, subtree: true });
    });
    const answered = page.waitForResponse((r) => r.url().includes("/code_nav/definitions"));
    await clickWord(page, page.locator("#L4 .hs-x"), "let");
    await answered;
    await expect(card).toHaveCount(0);
    expect(await page.evaluate(() => (window as Window & { cardSeen?: boolean }).cardSeen)).toBe(false);
    await clickWord(page, page.locator("#L4 .hs-x"), name);
    await expect(card).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(card).toHaveCount(0);

    // references: code search for the name as a word, in this project
    await clickWord(page, page.locator("#L4 .hs-x"), name);
    await card.getByRole("link", { name: "Find references" }).click();
    await expect(page).toHaveURL(/scope=code/);
    await expect(page.getByRole("region", { name: /main\.rs/ })).toBeVisible();
    await expect(page.getByRole("region", { name: /util\.rs/ })).toBeVisible();

    // Ctrl-click: straight to the one definition
    if (!isMobile(page)) {
      await page.goto(`${web}/-/blob/main/main.rs`);
      await clickWord(page, page.locator("#L4 .hs-x"), name, ["Control"]);
      await at(page, `${web}/-/blob/main/util.rs#L2`);
    }

    // a diff: both sides, each at its own commit
    const c = await api("post", `/projects/${project.id}/repository/commits`, {
      branch: "main",
      commit_message: "Call it twice",
      actions: [{ action: "update", file_path: "main.rs", content: `mod util;\n\nfn main() {\n    let n = util::${name}() + util::${name}();\n    println!("{n}");\n}\n` }],
    });
    await page.goto(`${web}/-/commit/${c.id}`);
    const removed = page.locator(".diff-line.del .hs-x", { hasText: name }).first();
    const added = page.locator(".diff-line.add .hs-x", { hasText: name }).first();
    await clickWord(page, removed, name);
    // the removed line's name, at the parent commit
    await expect(card.getByRole("link", { name: /util\.rs/ })).toHaveAttribute("href", new RegExp(`/-/blob/(?!${c.id})[0-9a-f]{40,64}/util\\.rs#L2$`));
    await page.keyboard.press("Escape");
    await clickWord(page, added, name);
    await expect(card.getByRole("link", { name: /util\.rs/ })).toHaveAttribute("href", new RegExp(`/-/blob/${c.id}/util\\.rs#L2$`));
    await card.getByRole("link", { name: /util\.rs/ }).click();
    await at(page, `${web}/-/blob/${c.id}/util.rs#L2`);
  } finally {
    await remove();
  }
});

// ------------------------------------------------------------ a SCIP index, by hand

const varint = (n: number): number[] => {
  const out: number[] = [];
  while (n >= 0x80) {
    out.push((n & 0x7f) | 0x80);
    n = Math.floor(n / 128);
  }
  out.push(n);
  return out;
};
const bytes = (tag: number, b: Buffer | string) => {
  const data = typeof b === "string" ? Buffer.from(b) : b;
  return Buffer.concat([Buffer.from([...varint((tag << 3) | 2), ...varint(data.length)]), data]);
};
const int = (tag: number, n: number) => Buffer.from([...varint(tag << 3), ...varint(n)]);

type Occurrence = { symbol: string; range: [number, number, number]; definition?: boolean };
type Doc = { path: string; occurrences: Occurrence[]; symbols?: { symbol: string; doc: string; signature: string }[] };

/** A SCIP index (UTF-8 columns), as an indexer writes one. */
function scipIndex(docs: Doc[]): Buffer {
  const meta = bytes(1, Buffer.concat([bytes(2, Buffer.concat([bytes(1, "scip-e2e"), bytes(2, "1.0")])), bytes(3, "file:///builds/e2e")]));
  const documents = docs.map((d) =>
    bytes(
      2,
      Buffer.concat([
        bytes(1, d.path),
        ...d.occurrences.map((o) => bytes(2, Buffer.concat([bytes(1, Buffer.from(o.range.flatMap(varint))), bytes(2, o.symbol), ...(o.definition ? [int(3, 1)] : [])]))),
        ...(d.symbols ?? []).map((s) =>
          bytes(3, Buffer.concat([bytes(1, s.symbol), bytes(3, s.doc), int(5, 17), bytes(7, Buffer.concat([bytes(4, "rust"), bytes(5, s.signature)]))])),
        ),
        bytes(4, "rust"),
        int(6, 1),
      ]),
    ),
  );
  return Buffer.concat([meta, ...documents]);
}

test("exact from a SCIP index a CI job uploaded, with documentation and references", async ({ page }) => {
  const name = `helper${Date.now() % 1_000_000}`;
  const tag = `e2e-scip-${Date.now() % 1_000_000}`;
  const { project, web, api, remove } = await freshProject(page, "scip", {
    "main.rs": `mod util;\n\nfn main() {\n    let n = util::${name}();\n    println!("{n}");\n}\n`,
    "util.rs": `/// Seven.\npub fn ${name}() -> u32 {\n    7\n}\n`,
    "other.rs": `fn other() {}\n`,
    ".gitlab-ci.yml": `index:\n  tags: [${tag}]\n  script: [scip]\n  artifacts:\n    reports:\n      scip: index.scip\n`,
  });
  try {
    // the job, taken by a runner of its own, uploads the index
    const runner = await api("post", `/projects/${project.id}/runners`, { description: "e2e scip", tags: [tag], run_untagged: false });
    let job: any = null;
    for (let i = 0; i < 40 && !job; i++) {
      const r = await page.request.post("/api/v4/jobs/request", { data: { token: runner.token, system_id: tag, info: { version: "19.5.3", executor: "docker" } } });
      if (r.status() === 201) job = await r.json();
      else await page.waitForTimeout(250);
    }
    expect(job, "the runner got the job").toBeTruthy();
    const symbol = `rust-analyzer cargo e2e 0.1.0 util/${name}().`;
    const index = scipIndex([
      { path: "util.rs", occurrences: [{ symbol, range: [1, 7, 7 + name.length], definition: true }], symbols: [{ symbol, doc: "Gives **seven**.", signature: `pub fn ${name}() -> u32` }] },
      { path: "main.rs", occurrences: [{ symbol, range: [3, 18, 18 + name.length] }] },
    ]);
    const up = await page.request.post(`/api/v4/jobs/${job.id}/artifacts?artifact_type=scip&artifact_format=gzip`, {
      headers: { "JOB-TOKEN": job.token },
      multipart: { file: { name: "index.scip.gz", mimeType: "application/octet-stream", buffer: zlib.gzipSync(index) } },
    });
    expect(up.status(), await up.text()).toBe(201);
    const done = await page.request.put(`/api/v4/jobs/${job.id}`, { data: { token: job.token, state: "success", exit_code: 0, output: { bytesize: 0 } } });
    expect(done.status()).toBe(200);
    // read in the background
    const lookup = `/api/v1/projects/${project.id}/code_nav/definitions?ref=main&path=main.rs&line=4&column=20`;
    await expect.poll(async () => (await (await page.request.get(lookup)).json()).precision, { timeout: 20_000 }).toBe("exact");

    // the card says so, links its pipeline, and shows what the index says of the symbol
    await page.goto(`${web}/-/blob/main/main.rs`);
    await clickWord(page, page.locator("#L4 .hs-x"), name);
    const card = page.getByRole("dialog", { name: `Definitions of ${name}` });
    await expect(card.getByRole("link", { name: "Exact" })).toHaveAttribute("href", /\/-\/pipelines\/\d+$/);
    await expect(card.locator(".code-nav-signature")).toHaveText(`pub fn ${name}() -> u32`);
    await expect(card.locator(".code-nav-doc strong")).toHaveText("seven");
    await expect(card.getByRole("link", { name: /util\.rs/ })).toContainText("function · line 2");
    // its references, listed in the card
    await card.getByRole("button", { name: "Find references" }).click();
    await expect(card).toContainText("2 references");
    await expect(card.getByRole("link", { name: /Here/ })).toBeVisible();
    await card.getByRole("link", { name: /util\.rs/ }).click();
    await at(page, `${web}/-/blob/main/util.rs#L2`);

    // a file the index does not hold: search-based, and how to make it exact
    await page.goto(`${web}/-/blob/main/other.rs`);
    await clickWord(page, page.locator("#L1 .hs-x"), "other");
    const other = page.getByRole("dialog", { name: "Definitions of other" });
    await expect(other.getByText("Search-based")).toBeVisible();
    await other.getByRole("button", { name: "Make it exact" }).click();
    const setup = page.getByRole("dialog", { name: "Make code navigation exact" });
    await expect(setup.locator("pre")).toContainText("rust-analyzer scip .");
    await expect(setup.locator("pre")).toContainText("scip: index.scip");
    await setup.getByRole("button", { name: ".forgust/workflows/code-nav.yml" }).click();
    await expect(setup.locator("pre")).toContainText("- run: rust-analyzer scip .");
    await setup.getByRole("button", { name: "Done" }).click();
    await expect(setup).toHaveCount(0);
  } finally {
    await remove();
  }
});
