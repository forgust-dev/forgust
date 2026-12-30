import type { Locator, Page } from "@playwright/test";
import { test, expect, freshProject, isMobile } from "./fixtures";

// Alerts, math and Mermaid diagrams in Markdown (here a README).

const README = `# Docs

> [!WARNING]
> Mind the gap.

Euler: $e^{i\\pi} + 1 = 0$

\`\`\`math
\\sum_{k=1}^{n} k = \\frac{n(n+1)}{2}
\`\`\`

\`\`\`mermaid
graph LR
  push --> pipeline --> deploy
  click deploy href "https://docs.example.test/deploy"
\`\`\`

\`\`\`mermaid
sequenceDiagram
  Browser->>API: POST /merge_requests/12/merge
  API->>Database: lock the merge request
  API->>Worker: enqueue the merge
  Worker-->>Browser: event: merged
\`\`\`

\`\`\`mermaid
this is not a diagram
\`\`\`
`;

/** Where a pointer hovers: the controls over a diagram, the arrow keys, a drag. */
async function byPointer(page: Page, diagram: Locator) {
  const svg = diagram.locator(".mermaid-view > svg");
  await diagram.hover();
  await diagram.getByRole("button", { name: "Zoom in" }).click();
  await expect(svg).toHaveAttribute("style", /scale\(1\.25\)/);
  await diagram.getByRole("button", { name: "Reset the view" }).click();
  await expect(svg).not.toHaveAttribute("style", /scale/);
  await diagram.locator(".mermaid-view").focus();
  await page.keyboard.press("ArrowRight");
  await expect(svg).toHaveAttribute("style", /translate\(-40px, 0px\)/);
  await diagram.getByRole("button", { name: "Move left" }).click();
  await expect(svg).not.toHaveAttribute("style", /translate/);
  await diagram.getByRole("button", { name: "Move down" }).click();
  await expect(svg).toHaveAttribute("style", /translate\(0px, -40px\)/);
  await expect(diagram.getByRole("button", { name: "Copy the code" })).toBeVisible();
  await diagram.getByRole("button", { name: "Reset the view" }).click();
  const box = (await diagram.locator(".mermaid-view").boundingBox())!;
  await page.mouse.move(box.x + 4, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + 34, box.y + box.height / 2, { steps: 5 });
  await page.mouse.up();
  await expect(svg).toHaveAttribute("style", /translate\(30px, 0px\)/);
  await diagram.getByRole("button", { name: "Reset the view" }).click();
}

/** On a touch screen: laid out for the column, scrolled sideways where it could not be read there, and open over
 *  the whole page, moved and made larger by the fingers. */
async function byTouch(page: Page, diagram: Locator, wide: Locator) {
  await expect(diagram.getByRole("button")).toHaveText(["Full screen"]);
  // how large its words are, and what waits at its side
  const read = (d: Locator) =>
    d.locator(".mermaid-view").evaluate((view) => {
      const svg = view.querySelector("svg")!;
      const scale = svg.getBoundingClientRect().width / svg.viewBox.baseVal.width;
      return { px: parseFloat(getComputedStyle(svg.querySelector("text")!).fontSize) * scale, more: view.scrollWidth - view.clientWidth };
    });
  const fits = await read(diagram);
  expect(fits.px).toBeCloseTo(14, 1);
  expect(fits.more).toBe(0);
  const scrolls = await read(wide);
  expect(scrolls.px).toBeGreaterThan(10);
  expect(scrolls.more).toBeGreaterThan(50);

  await diagram.getByRole("button", { name: "Full screen" }).tap();
  const full = page.getByRole("dialog", { name: "Diagram" });
  const svg = full.locator(".diagram-stage > svg");
  const across = async () => Number((await svg.getAttribute("viewBox"))!.split(" ")[2]);
  const whole = await across();
  const cdp = await page.context().newCDPSession(page);
  const fingers = (type: "touchStart" | "touchMove" | "touchEnd", ...at: [number, number][]) =>
    cdp.send("Input.dispatchTouchEvent", { type, touchPoints: at.map(([x, y], id) => ({ x, y, id })) });
  await fingers("touchStart", [170, 420], [220, 420]);
  await fingers("touchMove", [145, 420], [245, 420]);
  await fingers("touchEnd");
  await expect.poll(across).toBeCloseTo(whole / 2, 0);
  const before = await svg.getAttribute("viewBox");
  await fingers("touchStart", [200, 420]);
  for (const by of [20, 40]) await fingers("touchMove", [200 - by, 420 - by]);
  await fingers("touchEnd");
  await expect(svg).not.toHaveAttribute("viewBox", before!);
  expect(await across()).toBeCloseTo(whole / 2, 0);
  // whole again by a double tap
  await expect(async () => {
    await page.touchscreen.tap(200, 420);
    await page.touchscreen.tap(200, 420);
    expect(await across()).toBeCloseTo(whole, 0);
  }).toPass();
  await expect(full.getByRole("button", { name: "Copy the code" })).toBeVisible();
  await full.getByRole("button", { name: "Close the diagram" }).tap();
  await expect(full).toBeHidden();
  // a tap on the drawing opens it too
  await wide.locator(".mermaid-view").tap();
  await expect(svg).toContainText("Worker");
  await page.keyboard.press("Escape");
  await expect(full).toBeHidden();
}

test("alerts, math and diagrams in Markdown", async ({ page }) => {
  const { web, remove } = await freshProject(page, "md", { "README.md": README });
  try {
    await page.goto(web);
    const md = page.locator(".markdown").first();
    await expect(md.locator(".markdown-alert-warning")).toContainText("Mind the gap.");
    await expect(md.locator(".markdown-alert-title")).toHaveText("Warning");
    // typeset by KaTeX, inline and as a block
    await expect(md.locator(".math-inline .katex")).toBeVisible();
    await expect(md.locator(".math-display .katex-display")).toBeVisible();
    // drawn by Mermaid; a broken one stays as code, marked
    const [diagram, wide] = [md.locator(".mermaid-diagram").first(), md.locator(".mermaid-diagram").nth(1)];
    await expect(diagram.locator(".mermaid-view > svg")).toBeVisible();
    await expect(diagram).toContainText("pipeline");
    await expect(md.locator("pre.mermaid-error")).toContainText("this is not a diagram");
    await (isMobile(page) ? byTouch(page, diagram, wide) : byPointer(page, diagram));
    // its link is followed
    await page.route("https://docs.example.test/**", (route) => route.fulfill({ body: "docs" }));
    const link = page.waitForRequest("https://docs.example.test/deploy");
    const deploy = diagram.locator(".mermaid-view a");
    await (isMobile(page) ? deploy.tap() : deploy.click());
    await link;
  } finally {
    await remove();
  }
});

// A README written for GitHub: its HTML (a centred logo, a picture for each theme, a fold, keys),
// links to its sections, code coloured with a button to copy it, its outline, a wide table.
const filler = "A line to scroll past.\n\n".repeat(30);
const GITHUB = `<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="logo-dark.png" />
    <img src="logo-light.png" alt="Shop logo" width="120" />
  </picture>
</p>

<img src="dark.png#gh-dark-mode-only" alt="For dark"><img src="light.png#gh-light-mode-only" alt="For light">

Jump to [the options](#options).

<details><summary>Why another shop?</summary>

Because **ours** is faster.

</details>

Press <kbd>Ctrl</kbd>+<kbd>C</kbd>. H<sub>2</sub>O.

${filler}
## Install

\`\`\`sh
pip install shop
\`\`\`

${filler}
## Use it

\`\`\`python
def total(cents: int) -> int:
    return cents * 2
\`\`\`

${filler}
## Options

| Option | Default |
| --- | --- |
| \`--${"averyveryverylongoptionname".repeat(8)}\` | none |
`;

test("a README written for GitHub", async ({ page }) => {
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  const { web, remove } = await freshProject(page, "gh", { "README.md": GITHUB });
  try {
    await page.goto(web);
    const md = page.locator(".readme .markdown");
    // its HTML, as GitHub keeps it
    await expect(md.locator('p[align="center"] picture img')).toHaveAttribute("src", `${web}/-/raw/main/logo-light.png`);
    await expect(md.locator("picture source")).toHaveAttribute("srcset", `${web}/-/raw/main/logo-dark.png`);
    await expect(md.locator("kbd")).toHaveText(["Ctrl", "C"]);
    await expect(md.getByText("Because ours is faster.")).toBeHidden();
    await md.locator("summary").click();
    await expect(md.getByText("Because ours is faster.")).toBeVisible();
    // an image for each theme: the system's (light here), then the one picked here
    await expect(md.getByAltText("For light")).toBeVisible();
    await expect(md.getByAltText("For dark")).toBeHidden();
    await page.evaluate(() => (document.documentElement.dataset.theme = "dark"));
    await expect(md.getByAltText("For dark")).toBeVisible();
    await expect(md.getByAltText("For light")).toBeHidden();
    await expect(md.locator("picture source")).toHaveAttribute("media", "all");
    await page.evaluate(() => delete document.documentElement.dataset.theme);
    await expect(md.locator("picture source")).toHaveAttribute("media", "(prefers-color-scheme: dark)");
    // code coloured as files are, with a button to copy it
    // (the innermost span of the word has its color)
    const def = md.locator("code.language-python span", { hasText: /^def$/ }).last();
    const [word, text] = await def.evaluate((s) => [getComputedStyle(s).color, getComputedStyle(s.closest("pre")!).color]);
    expect(word).not.toBe(text);
    const block = md.locator(".code-block", { hasText: "pip install shop" });
    await block.hover();
    await block.getByRole("button", { name: "Copy the code" }).click();
    await expect(block.getByRole("button", { name: "Copied" })).toBeVisible();
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("pip install shop");
    // a link to a section finds it
    await md.getByRole("link", { name: "the options" }).click();
    await expect(page).toHaveURL(/#options$/);
    await expect(md.locator("#user-content-options")).toBeInViewport();
    // a wide table scrolls on its own, the page does not
    expect(await md.locator("table").evaluate((t) => t.scrollWidth > t.clientWidth)).toBe(true);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
    if (!isMobile(page)) {
      // a heading's own link, shown on hover: its address, copied
      const install = md.locator("#user-content-install");
      await install.hover();
      await install.getByRole("link", { name: "Link to heading 'Install'" }).click();
      await expect(page.getByText("Link to “Install” copied")).toBeVisible();
      expect(await page.evaluate(() => navigator.clipboard.readText())).toMatch(/#install$/);
    }
    // the outline goes to a section
    await page.getByRole("button", { name: "Outline" }).click();
    await page.getByRole("menuitem", { name: "Use it" }).click();
    await expect(page).toHaveURL(/#use-it$/);
    await expect(md.locator("#user-content-use-it")).toBeInViewport();
    // the README opens in the web IDE
    await expect(page.getByRole("link", { name: "Edit in the web IDE" })).toHaveAttribute("href", new RegExp(`^${web}/-/ide/main/README\\.md$`));
    // a page opened at a section shows it
    await page.goto("about:blank");
    await page.goto(`${web}#options`);
    await expect(md.locator("#user-content-options")).toBeInViewport();
  } finally {
    await remove();
  }
});

test("a link to lines at a commit, copied from the file, shows them in a comment", async ({ page }) => {
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  const code = Array.from({ length: 40 }, (_, i) => `const line${i + 1} = ${i + 1};`).join("\n");
  const { api, git, project, web, remove } = await freshProject(page, "snippets", { "src/shop.ts": `${code}\n` });
  try {
    const sha = git("rev-parse", "HEAD");
    // from the branch's page, the link is to the commit
    await page.goto(`${web}/-/blob/main/src/shop.ts#L3-5`);
    const copy = page.getByRole("button", { name: "Copy a permanent link" });
    const more = page.getByRole("button", { name: "More on this file" });
    await expect(copy.or(more).first()).toBeVisible();
    if (await more.isVisible()) {
      await more.click();
      await page.getByRole("menuitem", { name: "Copy a permanent link" }).click();
    } else await copy.click();
    const at = `${web}/-/blob/${sha}/src/shop.ts`;
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toMatch(new RegExp(`${at}#L3-5$`));
    const link = await page.evaluate(() => navigator.clipboard.readText());

    const all = link.replace("#L3-5", "#L1-40");
    const branch = link.replace(sha, "main");
    const { iid } = await api("post", `/projects/${project.id}/issues`, { title: "Look", description: `Here:\n${link}\n\n${all}\n\n${branch}` });
    await page.goto(`${web}/-/issues/${iid}`);
    const snippets = page.locator(".markdown .snippet");
    await expect(snippets).toHaveCount(2);
    const first = snippets.first();
    await expect(first.locator(".snippet-line")).toHaveText(["const line3 = 3;", "const line4 = 4;", "const line5 = 5;"]);
    await expect(first.locator(".hl-numeric").first()).toBeVisible();
    await expect(first.getByRole("link", { name: sha.slice(0, 8) })).toHaveAttribute("href", `${web}/-/commit/${sha}`);
    await expect(first.locator(".snippet-more")).toHaveCount(0);
    await expect(snippets.last().locator(".snippet-line")).toHaveCount(30);
    await expect(snippets.last().getByRole("link", { name: "See all 40 lines" })).toHaveAttribute("href", `${at}#L1-40`);
    await expect(page.getByRole("link", { name: branch })).toBeVisible();
    // no wider than the page
    expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0);
    if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/snippet-${isMobile(page) ? "phone" : "desktop"}.png` });
    await first.getByRole("link", { name: "src/shop.ts:3-5" }).click();
    await expect(page.locator(".code-line.target")).toHaveCount(3);
  } finally {
    await remove();
  }
});
