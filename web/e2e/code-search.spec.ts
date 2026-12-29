import { test, expect, at, freshProject } from "./fixtures";

// Code search: text inside the files of a project's default branch, indexed in
// the background after a push.

test("code is found from the repository page, the search page and the palette", async ({ page }) => {
  const word = `needle${Date.now() % 1_000_000}`;
  const { web, remove } = await freshProject(page, "code", {
    "README.md": "# Code\n",
    "app.py": `def run():\n    return "${word}"\n`,
    "Notes.txt": `first line\n${word.toUpperCase()} in capitals\n`,
  });
  try {
    // the push is indexed a moment later
    await expect
      .poll(async () => (await (await page.request.get(`/api/v1/search/code?q=${word}`)).json()).files.length, { timeout: 30_000 })
      .toBe(2);

    // from the repository page: this project's one search, a file by its name or else its code
    await page.goto(`${web}/-/tree/main`);
    await page.getByRole("button", { name: /files and code$/ }).click();
    const finder = page.getByRole("dialog", { name: "Search" });
    await finder.locator("input").fill(word);
    await finder.getByRole("option", { name: new RegExp(`^Search .*'s code for “${word}”`) }).click();
    await expect(page).toHaveURL(/scope=code/);
    const python = page.getByRole("region", { name: /app\.py/ });
    const notes = page.getByRole("region", { name: /Notes\.txt/ });
    await expect(python.locator("mark")).toHaveText(word);
    await expect(python.getByText("Python")).toBeVisible();
    await expect(notes.locator("mark")).toHaveText(word.toUpperCase());
    const where = page.getByRole("navigation", { name: "Where" });
    await expect(where.getByRole("button", { name: /^In code \d/ })).toHaveAttribute("aria-pressed", "true");

    // exact case, then a regular expression, then a language
    await page.getByRole("button", { name: "Match case" }).click();
    await expect(notes).toHaveCount(0);
    await expect(python).toBeVisible();
    await page.getByRole("button", { name: "Match case" }).click();
    await expect(notes).toBeVisible();
    await page.getByRole("button", { name: "Regular expression" }).click();
    await page.getByRole("searchbox", { name: "Search…" }).fill(`return "${word}"$`);
    await expect(notes).toHaveCount(0);
    // a match that spans syntax colours is marked piece by piece
    await expect.poll(async () => (await python.locator("mark").allTextContents()).join("")).toBe(`return "${word}"`);
    // inside one project, a pattern with no plain text to look up still runs
    await page.getByRole("searchbox", { name: "Search…" }).fill("^# \\w+$");
    await expect.poll(async () => (await page.getByRole("region", { name: /README\.md/ }).locator("mark").allTextContents()).join("")).toBe("# Code");
    await expect(python).toHaveCount(0);
    await page.getByRole("button", { name: "Regular expression" }).click();
    await page.getByRole("searchbox", { name: "Search…" }).fill(word);
    // by file name
    await page.getByRole("searchbox", { name: "File name" }).fill("notes.txt");
    await expect(python).toHaveCount(0);
    await expect(notes).toBeVisible();
    await page.getByRole("searchbox", { name: "File name" }).fill("");
    await expect(python).toBeVisible();
    // the language list has a filter: typing narrows it, Enter takes the first
    await page.getByRole("combobox", { name: "Language", exact: true }).click();
    await page.getByRole("combobox", { name: "Filter: Language" }).fill("typ");
    await expect(page.getByRole("option")).toHaveText(["TypeScript"]);
    await page.getByRole("combobox", { name: "Filter: Language" }).fill("pyt");
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(/lang=python/);
    await expect(page.getByRole("combobox", { name: "Language", exact: true })).toHaveText("Python");
    await expect(notes).toHaveCount(0);
    await expect(python).toBeVisible();

    // a line number opens the file at that line
    await python.getByRole("link", { name: "2", exact: true }).click();
    await at(page, `${web}/-/blob/main/app.py#L2`);
    await expect(page.locator(".code-line.target")).toContainText(word);

    // from the palette: this project's code, then every project's
    await page.keyboard.press("Control+k");
    const dialog = page.getByRole("dialog", { name: "Search" });
    await dialog.locator("input").fill(word);
    await dialog.getByRole("option", { name: /^Code in code \d+/ }).click();
    await expect(page).toHaveURL(/scope=code/);
    await expect(notes).toBeVisible();
    await where.getByRole("button", { name: "Everywhere" }).click();
    await expect(page).toHaveURL(/scope=code&in=everywhere/);
    await expect(notes).toBeVisible();
    // the other tabs still search titles
    await page.getByRole("button", { name: /^Projects/ }).click();
    await expect(page.getByText(`Nothing has “${word}” in its title.`)).toBeVisible();
  } finally {
    await remove();
  }
});

test("more results that could not be had are said by their button, the others stay", async ({ page, errors }) => {
  const hit = { project_id: 1, project_path: "acme/shop", ref: "main", commit: "f".repeat(40), path: "src/cart.py", language: "Python", matches: 1, chunks: [{ start: 1, lines: ["<mark>needle</mark>"] }] };
  let more = false;
  await page.route(/\/search\/code\?/, (route) => {
    if (!route.request().url().includes("after=")) return route.fulfill({ json: { files: [hit], next: "x", partial: false, not_indexed: 0 } });
    return more ? route.fulfill({ json: { files: [{ ...hit, path: "src/more.py" }], next: null, partial: false, not_indexed: 0 } }) : route.abort();
  });
  await page.goto("/search?scope=code&q=needle");
  await page.getByRole("button", { name: "More results" }).click();
  await expect(page.locator("main .alert.error")).toHaveText("The server could not be reached. Check your connection.");
  await expect(page.getByRole("region")).toHaveCount(1);
  more = true;
  await page.getByRole("button", { name: "More results" }).click();
  await expect(page.getByRole("region")).toHaveCount(2);
  await expect(page.locator("main .alert.error")).toHaveCount(0);
  // the browser's own words for the request that failed
  errors.length = 0;
});
