// Giving a machine access: each box of the window says what the access it gives opens, nothing in it moves
// as they are ticked, nor from a token to an SSH key, what it hands over works as pasted, and says once it
// was used; a secret is rotated without a cut.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import type { Locator } from "@playwright/test";
import { NONE, boxesOf, pick, readsSettings, shown, turn, type Line, type Rights } from "../src/components/machineRights";
import { ADMIN, test, expect, freshProject, apiCall, isMobile, sshKey, granted } from "./fixtures";

/** Runs the `git clone …` a window shows, as pasted. */
function pasted(command: string): string {
  const [git, ...args] = command.trim().split(" ");
  expect([git, args[0]]).toEqual(["git", "clone"]);
  const dir = mkdtempSync(join(tmpdir(), "e2e-clone-"));
  try {
    execFileSync("git", [...args, dir], { stdio: "pipe", env: { ...process.env, GIT_TERMINAL_PROMPT: "0" } });
    return execFileSync("git", ["-C", dir, "log", "-1", "--format=%H"]).toString().trim();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** A box of the window: of the line `line`, by its name. */
const box = (form: Locator, line: string, name: string) => form.getByRole("group", { name: new RegExp(`^${line}`) }).getByRole("checkbox", { name: new RegExp(`^${name}`) });

/** What the boxes show, line by line: ticked (x), ticked in grey with another (o), or not (-). */
const ticks = (form: Locator) =>
  form.getByRole("group").evaluateAll((lines) => lines.map((l) => [...l.querySelectorAll("input")].map((b) => (b.checked ? (b.disabled ? "o" : "x") : "-")).join("")).join(" "));

/** Where each thing in the window is, and how tall it all is. */
const places = (form: Locator) =>
  form.evaluate((w) => {
    w.scrollTop = 0;
    const at = (e: Element) => {
      const r = e.getBoundingClientRect();
      return [r.x, r.y, r.width, r.height].map(Math.round).join(" ");
    };
    return [`${w.scrollHeight}`, ...[w, ...w.querySelectorAll("legend, label, input, textarea, button, pre, strong, .hint")].map(at)];
  });

/** The window, open and still: its fade is over (what follows a scroll is no movement of its own). */
const still = (form: Locator) => expect.poll(() => form.evaluate((w) => w.getAnimations({ subtree: true }).filter((a) => a.timeline === document.timeline).length)).toBe(0);

test("what the boxes show is what the access opens, no more and no less", async ({ page }) => {
  test.skip(isMobile(page), "a machine's rights are the same from a phone");
  test.slow();
  const { project, api, remove } = await freshProject(page, "machine-rights", { "README.md": "# Rights\n" });
  const origin = new URL(project.http_url).origin;
  const dir = mkdtempSync(join(tmpdir(), "e2e-rights-"));
  const git = (...args: string[]) => execFileSync("git", args, { cwd: dir, stdio: "pipe", env: { ...process.env, GIT_TERMINAL_PROMPT: "0" } });

  /** How far an access goes on each line, by what the server answers it, and whether it reads the settings. */
  const opened = async ({ username, token }: { username: string; token: string }): Promise<Rights & { settings: boolean }> => {
    const basic = { authorization: `Basic ${Buffer.from(`${username}:${token}`).toString("base64")}` };
    const ok = async (url: string, init: RequestInit = {}) => (await fetch(new URL(url, origin), init)).ok;
    const call = (method: string, path: string, body?: object) => ok(`/api/v1/projects/${project.id}${path}`, { method, headers: { "private-token": token, "content-type": "application/json" }, body: body && JSON.stringify(body) });
    /** main takes the pushes of Maintainers alone, by its rule */
    const pushes = () => {
      const url = new URL(project.http_url);
      Object.assign(url, { username, password: token });
      git("-c", "user.name=E2E", "-c", "user.email=e2e@example.com", "commit", "-q", "--allow-empty", "-m", username);
      try {
        git("push", "-q", url.toString(), "HEAD:main");
        return true;
      } catch {
        return false;
      }
    };
    /** Each of a line's boxes takes those before it. */
    const far = (...boxes: boolean[]) => {
      const n = boxes.indexOf(false);
      expect.soft(boxes.slice(n < 0 ? boxes.length : n), "none after the first refused").not.toContain(true);
      return n < 0 ? boxes.length : n;
    };
    const python = `${origin}/api/v4/projects/${project.id}/packages/pypi`;
    const [pulls, sends, images, installs, publishes, reads, changes, sets, settings] = await Promise.all([
      ok(`${project.http_url}/info/refs?service=git-upload-pack`, { headers: basic }),
      ok(`${project.http_url}/info/refs?service=git-receive-pack`, { headers: basic }),
      granted(origin, project.full_path, username, token),
      ok(`${python}/simple/`, { headers: basic }),
      // an empty form: refused for what it lacks, once they may publish
      fetch(python, { method: "POST", headers: basic, body: new FormData() }).then((r) => ![401, 403, 404].includes(r.status)),
      call("GET", "/issues"),
      call("POST", "/repository/branches", { branch: `b-${username.replaceAll("+", "-")}`, ref: "main" }),
      call("POST", "/protected_branches", { name: `rule-${username}`, push_access_level: "maintainer", merge_access_level: "maintainer" }),
      call("GET", "/variables"),
    ]);
    return { code: far(pulls, sends, sends && pushes()), images: far(images.includes("pull"), images.includes("push") && images.includes("delete")), packages: far(installs, publishes), project: far(reads, changes, sets), settings };
  };

  // every way the boxes can be left, by ticking and unticking them one after the other
  const BOXES: [Line, number][] = [["code", 1], ["code", 2], ["code", 3], ["images", 1], ["images", 2], ["packages", 1], ["packages", 2], ["project", 1], ["project", 2], ["project", 3]];
  const ways = new Map([[JSON.stringify(NONE), NONE]]);
  for (const r of ways.values()) {
    for (const [line, n] of BOXES) {
      const next = turn(r, line, n <= shown(r)[line] ? n - 1 : n);
      ways.set(JSON.stringify(next), next);
    }
  }
  try {
    git("clone", "-q", Object.assign(new URL(project.http_url), { username: ADMIN, password: (await api("post", "/user/tokens", { name: "e2e-rights", scopes: ["read_repository"] })).token }).toString(), ".");
    const seen = new Set<string>();
    for (const r of ways.values()) {
      const access = pick(r);
      if (!access) {
        expect(shown(r)).toEqual(NONE);
        continue;
      }
      const as = `${access.role ?? access.kind} ${access.scopes}`;
      expect.soft(shown(boxesOf(access)), `${as}: the list says as much`).toEqual(shown(r));
      if (seen.has(as)) continue;
      seen.add(as);
      const made = await api("post", `/projects/${project.id}/${access.kind}s`, { name: `e2e-${seen.size}`, scopes: access.scopes, access_level: access.role, expires_at: null });
      // it reads the settings when it changes them, or when Read says so
      expect.soft(await opened(made), as).toEqual({ ...shown(r), settings: shown(r).project === 3 || readsSettings(access) });
    }
    expect(seen.size).toBeGreaterThan(15);
  } finally {
    rmSync(dir, { recursive: true, force: true });
    await remove();
  }
});

test("ticking a box moves nothing; what comes with it is ticked for all to see", async ({ page }) => {
  const { web, remove } = await freshProject(page, "machine-boxes", { "README.md": "# Boxes\n" });
  try {
    await page.goto(`${web}/-/settings/machine_access`);
    await page.getByRole("button", { name: "Give access" }).click();
    const form = page.getByRole("dialog");
    await still(form);
    const before = await places(form);
    expect(await ticks(form)).toBe("--- -- -- ---");
    await expect(form.getByRole("button", { name: "Give access" })).toBeDisabled();
    for (const [line, name, then] of [
      // to push takes to pull
      ["Repository", "Push", "xx- -- -- ---"],
      ["Repository", "Protected branches", "xxx -- -- ---"],
      // the whole project holds the three above it: in grey, nothing to tick again
      ["Whole project", "Read", "oxx o- o- x--"],
      // one role pushes to protected branches and changes the settings: the two go together, both ways
      ["Whole project", "Make changes", "oox oo oo xxx"],
      ["Whole project", "Change settings", "oo- oo oo xx-"],
      ["Repository", "Protected branches", "oox oo oo xxx"],
      // without it, what was ticked before is there again
      ["Whole project", "Read", "xxx -- -- ---"],
      ["Repository", "Clone and pull", "--- -- -- ---"],
      ["Registries", "Push and delete", "--- xx -- ---"],
      ["Registries", "Pull", "--- -- -- ---"],
      ["Packages", "Publish", "--- -- xx ---"],
      ["Packages", "Install", "--- -- -- ---"],
      ["Whole project", "Change settings", "oox oo oo xxx"],
    ]) {
      await box(form, line, name).click();
      expect(await ticks(form), `${line}: ${name}`).toBe(then);
      // to push to protected branches takes a Maintainer's role, which reads the settings too: said where one reads
      await expect(box(form, "Whole project", "Read"), `${line}: ${name}`).toHaveAccessibleName(then === "oxx o- o- x--" ? "Read Settings included" : "Read An AI assistant");
      expect(await places(form), `${line}: ${name}`).toEqual(before);
    }
    // each says what it came with: its tip, or its line on a phone
    await expect(box(form, "Repository", "Push")).toHaveAccessibleName(/With Whole project$/);
    await expect(box(form, "Repository", "Protected branches")).toHaveAccessibleName(/With Change settings$/);
    await expect(box(form, "Whole project", "Change settings")).toHaveAccessibleName(/With Protected branches$/);
    await expect(form.getByText("With Change settings")).toHaveCSS("visibility", "visible");
    if (isMobile(page)) await expect(form.getByText("A release bot")).toBeHidden();
    else await expect(form.getByText("A release bot")).toBeVisible();

    // until when: for how long and its last day, each filling the other, both always there
    const expires = form.getByRole("combobox", { name: "Expires" });
    const last = form.getByLabel("Last day");
    const choose = async (name: string) => {
      await expires.click();
      await page.getByRole("option", { name }).click();
      await expect(expires).toContainText(name);
      await expect(page.getByRole("option")).toHaveCount(0);
    };
    const day = (n: number) => page.evaluate((n) => { const d = new Date(); d.setDate(d.getDate() + n); return d.toLocaleDateString("sv"); }, n);
    await expect(expires).toContainText("In 90 days");
    await expect(last).toHaveValue(await day(90));
    await choose("In 30 days");
    await expect(last).toHaveValue(await day(30));
    await choose("Never");
    await expect(last).toHaveValue("");
    await expect(last).toBeDisabled();
    expect(await places(form)).toEqual(before);
    await choose("On a date");
    await last.fill(await day(10));
    // what is no last day (badly written, or gone by) is never changed for another behind one's back: the
    // access waits for it, and the field says why
    await form.getByLabel("Name").fill("until");
    for (const [typed, why] of [
      ["2031-6-1", "A date that exists, written YYYY-MM-DD"],
      [await day(-1), / at the earliest$/],
      ["", /./],
    ] as const) {
      await last.fill(typed);
      await form.getByRole("button", { name: "Give access", exact: true }).click();
      await expect(last).toBeFocused();
      await expect(last).toHaveValue(typed);
      expect(await last.evaluate((i: HTMLInputElement) => i.validationMessage)).toMatch(why);
      expect(await places(form)).toEqual(before);
    }
    // the day it had is still the calendar's: picked again, it comes back
    await form.getByRole("button", { name: "Calendar", exact: true }).click();
    await page.locator(".calendar-day.on").click();
    await expect(last).toHaveValue(await day(10));
    await choose("In 30 days");
    // so does the length of time it has, chosen again
    await last.fill("2031-6-1");
    await choose("In 30 days");
    await expect(last).toHaveValue(await day(30));
    await last.fill(await day(10));
    await expect(expires).toContainText("On a date");
    expect(await places(form)).toEqual(before);
    // nor in its calendar: today is the first day it takes
    await last.fill(await day(0));
    await form.getByRole("button", { name: "Calendar", exact: true }).click();
    const days = page.locator(".calendar-day");
    await expect(days.and(page.locator("[aria-current=date]"))).not.toHaveAttribute("aria-disabled");
    const gone = days.and(page.locator("[aria-disabled]"));
    if (await gone.count()) await gone.last().click({ force: true });
    await expect(last).toHaveValue(await day(0));
  } finally {
    await remove();
  }
});

test("a server pulls code: from the Clone menu to a clone, then a new secret", async ({ page }) => {
  // whether it was used is asked every two seconds, and waited for five times here
  test.slow();
  const { web, remove } = await freshProject(page, "machine", { "README.md": "# Machine\n" });
  try {
    await page.goto(web);
    // the page's own: a phone's bar has a Code too
    await page.locator("main").getByRole("button", { name: /^(Clone|Code)$/ }).first().click();
    await page.getByRole("link", { name: "Give access" }).click();
    const form = page.getByRole("dialog");
    // its box is ticked, and the window starts there
    await expect(box(form, "Repository", "Clone and pull")).toBeFocused();
    expect(await ticks(form)).toBe("x-- -- -- ---");
    await form.getByLabel("Name").fill("prod-1");
    // Enter sends, as in any form
    await page.keyboard.press("Enter");
    const command = form.locator("pre", { hasText: "git clone" });
    await expect(command).toBeVisible();
    const first = (await command.innerText()).trim();
    // whether the machine has come is said by itself beside Done: nothing moves, the keyboard stays where it is
    const said = form.getByRole("status");
    await expect(said).toHaveText("Not used yet");
    const copy = form.getByRole("button", { name: /^Copy/ }).last();
    await copy.focus();
    await still(form);
    const before = await places(form);
    expect(pasted(first)).toMatch(/^[0-9a-f]{40}/);
    await expect(said).toHaveText("Used just now");
    expect(await places(form)).toEqual(before);
    await expect(copy).toBeFocused();
    await form.getByRole("button", { name: "Done" }).click();
    await expect(form).toHaveCount(0);
    // the address does not open the form again
    expect(page.url()).not.toContain("give=");

    const row = page.locator("#machine-access .item", { hasText: "prod-1" });
    await expect(row).toHaveClass(/just-added/);
    await expect(row).toContainText("Pulls code");
    await expect(row).toContainText("Deploy token");
    await expect(row).toContainText("expires in 3 months");
    await expect(row).toContainText("used just now");

    // a new secret; the old one works meanwhile
    await row.getByRole("button", { name: "Rotate prod-1" }).click();
    await expect(form.getByLabel("Last day")).toBeVisible();
    await form.getByRole("button", { name: "Create the new secret" }).click();
    await expect(form).toContainText("The old secret works for 24 more hours");
    const second = (await command.innerText()).trim();
    expect(second).not.toEqual(first);
    // a machine that still has the old one says nothing of the new one
    await expect(said).toHaveText("New secret not used yet");
    pasted(first);
    for (let i = 0; i < 2; i++) await page.waitForResponse((r) => r.url().endsWith("/deploy_tokens"));
    await expect(said).toHaveText("New secret not used yet");
    pasted(second);
    await expect(said).toHaveText("New secret used just now");
    pasted(first);
    await form.getByRole("button", { name: "Done" }).click();
    await expect(row).toContainText("old secret stops");

    // again, the old ones stopped at once; a choice cancelled is not kept for the next time
    await row.getByRole("button", { name: "Rotate prod-1" }).click();
    await expect(form).toContainText("A machine may still use the secret before this one");
    await form.getByRole("combobox", { name: "The old secret" }).click();
    await page.getByRole("option", { name: "Stops now" }).click();
    await form.getByRole("button", { name: "Cancel" }).click();
    await row.getByRole("button", { name: "Rotate prod-1" }).click();
    await expect(form.getByRole("combobox", { name: "The old secret" })).toContainText("24 more hours");
    await form.getByRole("combobox", { name: "The old secret" }).click();
    await page.getByRole("option", { name: "Stops now" }).click();
    await form.getByRole("button", { name: "Create the new secret" }).click();
    await expect(form).toContainText("The old secret no longer works.");
    pasted((await command.innerText()).trim());
    expect(() => pasted(second)).toThrow();
  } finally {
    await remove();
  }
});

test("what is handed over works as pasted: the images, the API, an assistant", async ({ page }) => {
  const { web, project, remove } = await freshProject(page, "machine-paste", { "README.md": "# Paste\n" });
  const origin = new URL(project.http_url).origin;
  try {
    // from the registry: its box is ticked, and the window starts there
    await page.goto(`${web}/-/settings/machine_access?give=pull_images`);
    const form = page.getByRole("dialog");
    const command = form.locator(".recipes > :not([inert]) pre");
    const tabs = form.getByRole("radiogroup", { name: "On the machine" }).getByRole("radio").locator("span:not([aria-hidden])");
    const tab = async (name: string) => {
      const before = await places(form);
      await form.getByRole("radio", { name, exact: true }).click();
      await still(form);
      expect(await places(form), `${name}: nothing moves`).toEqual(before);
      return (await command.innerText()).trim();
    };
    await expect(box(form, "Registries", "Pull")).toBeFocused();
    expect(await ticks(form)).toBe("--- x- -- ---");
    await form.getByLabel("Name").fill("Cluster 1");
    await form.getByRole("button", { name: "Give access" }).click();
    await expect(tabs).toHaveText(["Docker", "Helm", "Kubernetes"]);
    const [, password, host, user, image] = /^echo '(.+)' \| docker login (\S+) -u '(.+)' --password-stdin\s+docker pull (\S+):latest$/.exec((await command.innerText()).trim())!;
    expect(`${host}/${project.full_path}`).toBe(image);
    expect(await granted(origin, project.full_path, user, password)).toEqual(["pull"]);
    expect(await tab("Helm")).toContain(`helm pull oci://${image}/CHART`);
    expect(await tab("Kubernetes")).toMatch(new RegExp(`^kubectl create secret docker-registry cluster-1 .*--docker-server=${host} .*--docker-password='${password}'$`, "s"));
    await form.getByRole("button", { name: "Done" }).click();

    // an assistant that reads the project: by the API, or by MCP
    await page.getByRole("button", { name: "Give access" }).click();
    await box(form, "Whole project", "Read").click();
    await form.getByLabel("Name").fill("helper");
    await form.getByRole("combobox", { name: "Expires" }).click();
    await page.getByRole("option", { name: "Never" }).click();
    await form.getByRole("button", { name: "Give access" }).click();
    await expect(tabs).toHaveText(["API", "Assistant"]);
    const [, token, url] = /PRIVATE-TOKEN: (\S+)' (\S+)/.exec(await command.innerText())!;
    await expect(form.getByRole("status")).toHaveText("Not used yet");
    expect((await fetch(url, { headers: { "private-token": token } })).status).toBe(200);
    await expect(form.getByRole("status")).toHaveText("Used just now");
    const [, mcp, bearer] = /^claude mcp add --transport http forgust (\S+) \\\s+--header "Authorization: (.+)"$/.exec(await tab("Assistant"))!;
    const said = await fetch(mcp, { method: "POST", headers: { authorization: bearer, "content-type": "application/json", accept: "application/json, text/event-stream" }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "get_mcp_server_version", arguments: {} } }) });
    expect(said.status).toBe(200);
    expect(await said.text()).toContain('"result"');
    // nothing wider than the screen
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
    await form.getByRole("button", { name: "Done" }).click();
    const row = page.locator("#machine-access .item", { hasText: "helper" });
    await expect(row).toContainText("Reads the whole project");
    await expect(row).toContainText("never expires");
  } finally {
    await remove();
  }
});

test("the list says what each access does, with the window's icons, older ones too", async ({ page }) => {
  const { web, project, api, remove } = await freshProject(page, "machine-list", { "README.md": "# List\n" });
  const icon = (at: Locator) => at.locator("svg").getAttribute("class");
  const at = `/projects/${project.id}`;
  try {
    await api("post", `${at}/deploy_tokens`, { name: "build-farm", scopes: ["read_repository", "write_registry"], expires_at: null });
    await api("post", `${at}/access_tokens`, { name: "release-bot", access_level: "maintainer", scopes: ["write_repository"] });
    await api("post", `${at}/access_tokens`, { name: "terraform", access_level: "maintainer", scopes: ["api"] });
    await api("post", `${at}/access_tokens`, { name: "changelog", access_level: "maintainer", scopes: ["read_api", "write_repository"] });
    // no box says these: they were made elsewhere
    await api("post", `${at}/access_tokens`, { name: "triage", access_level: "reporter", scopes: ["api"] });
    await api("post", `${at}/access_tokens`, { name: "chat", access_level: "reporter", scopes: ["mcp"] });
    await page.goto(`${web}/-/settings/machine_access`);
    const row = (name: string) => page.locator("#machine-access .item", { has: page.getByText(name, { exact: true }) });
    const does = (name: string) => row(name).locator(".access-does");
    await expect(does("build-farm")).toHaveText(["Pulls code", "Pulls, pushes and deletes images and charts"]);
    await expect(does("release-bot")).toHaveText(["Pulls and pushes code, protected branches too"]);
    await expect(does("terraform")).toHaveText(["Changes the whole project and its settings"]);
    await expect(does("changelog")).toHaveText(["Pulls and pushes code, protected branches too", "Reads the whole project and its settings"]);
    await expect(does("triage")).toHaveText(["Reads the whole project", "Reads and changes through the API"]);
    await expect(does("chat")).toHaveText(["Pulls code", "Pulls images and charts", "Installs packages", "Reads over MCP"]);
    const listed = [await icon(does("build-farm").first()), await icon(does("build-farm").last()), await icon(does("terraform"))];
    if (isMobile(page)) {
      // what it does has the whole row, its buttons under it
      const facts = (await row("build-farm").locator(".row-meta").boundingBox())!;
      expect((await row("build-farm").getByRole("button", { name: /^Rotate/ }).boundingBox())!.y).toBeGreaterThanOrEqual(facts.y + facts.height);
    }
    await page.getByRole("button", { name: "Give access" }).click();
    const lines = page.getByRole("dialog").getByRole("group");
    await expect(lines).toHaveCount(4);
    expect([await icon(lines.nth(0)), await icon(lines.nth(1)), await icon(lines.nth(3))]).toEqual(listed);
    expect(new Set(listed).size).toBe(3);
  } finally {
    await remove();
  }
});

/** The fingerprint of an OpenSSH private key, by the public half its file holds. */
function fingerprint(file: string): string {
  const raw = Buffer.from(file.replace(/-----.*-----/g, ""), "base64");
  let at = "openssh-key-v1\0".length;
  const next = () => raw.subarray(at + 4, (at += 4 + raw.readUInt32BE(at)));
  for (let i = 0; i < 3; i++) next(); // how it is encrypted
  at += 4; // one key
  return `SHA256:${createHash("sha256").update(next()).digest("base64").replace(/=+$/, "")}`;
}

test("a key opens the repository alone: chosen in the same window, made here or pasted; old links lead here", async ({ page }) => {
  const { web, project, api, remove } = await freshProject(page, "machine-ssh", { "README.md": "# SSH\n" });
  const home = mkdtempSync(join(tmpdir(), "e2e-home-"));
  try {
    for (const old of ["repository#deploy-keys", "repository#deploy-tokens", "integrations#access-tokens"]) {
      await page.goto(`${web}/-/settings/${old}`);
      await expect(page).toHaveURL(new RegExp(`${web}/-/settings/machine_access$`));
      await expect(page.locator("#machine-access")).toBeVisible();
    }
    await page.getByRole("button", { name: "Give access" }).click();
    const form = page.getByRole("dialog");
    const ways = form.getByRole("radiogroup", { name: /^Connects with/ });
    const way = (name: string) => ways.getByRole("radio", { name: new RegExp(`^${name}`) });
    const publicKey = form.getByRole("textbox", { name: /^Public key/ });
    const give = form.getByRole("button", { name: "Give access" });
    const shut = () => form.getByRole("checkbox").evaluateAll((boxes) => boxes.map((b) => ((b as HTMLInputElement).disabled ? "-" : "+")).join(""));
    await still(form);
    const before = await places(form);
    await expect(way("Token")).toBeChecked();
    await expect(publicKey).toBeDisabled();
    // what a key does not open is grey, and says why, all of it where it was; a token opens it all again
    await way("New SSH key").click();
    expect(await shut()).toBe("++--------");
    await expect(box(form, "Repository", "Protected branches")).toHaveAccessibleName(/Depends on their rule$/);
    await expect(form.getByRole("group", { name: "Registries not with an SSH key" })).toBeVisible();
    await expect(form.getByRole("group", { name: "Whole project not with an SSH key" })).toBeVisible();
    await expect(publicKey).toBeDisabled();
    expect(await places(form)).toEqual(before);
    await way("Existing SSH key").click();
    expect(await shut()).toBe("++--------");
    await expect(publicKey).toBeEnabled();
    expect(await places(form)).toEqual(before);
    await way("Token").click();
    expect(await shut()).toBe("++++++++++");
    await expect(form.getByRole("group", { name: "Registries container images, Helm charts" })).toBeVisible();
    // and the other way round
    for (const [line, name] of [["Registries", "Pull"], ["Whole project", "Read"], ["Repository", "Protected branches"]]) {
      await box(form, line, name).click();
      await expect(way("New SSH key"), `${line}: ${name}`).toBeDisabled();
      await expect(way("Existing SSH key"), `${line}: ${name}`).toBeDisabled();
      expect(await places(form), `${line}: ${name}`).toEqual(before);
      await box(form, line, line === "Repository" ? "Clone and pull" : name).click();
      await expect(way("New SSH key"), `${line}: ${name}`).toBeEnabled();
    }

    // one made here: it is shown once, and what to paste puts it in its place on the machine
    await box(form, "Repository", "Push").click();
    await way("New SSH key").click();
    await form.getByLabel("Name").fill("id_ed25519");
    // once asked for, it is made: the window waits for the answer, which is shown once
    let answer = () => {};
    const answered = new Promise<void>((go) => (answer = go));
    await page.route(/\/deploy_keys\/generate$/, async (route) => (await answered, await route.continue()));
    await give.click();
    await expect(form.getByRole("button", { name: "Cancel" })).toBeDisabled();
    await page.keyboard.press("Escape");
    await page.mouse.click(5, 5);
    answer();
    await expect(form).toContainText("Copy this private key now. It will not be shown again.");
    await expect(form.getByRole("status")).toHaveText("Key not used yet");
    const key = await form.getByLabel("Copy value").inputValue();
    expect(key).toMatch(/^-----BEGIN OPENSSH PRIVATE KEY-----\n[^]+\n-----END OPENSSH PRIVATE KEY-----\n$/);
    const [, save, clone] = /^([^]+\nKEY\nchmod .+)\n(git clone .+)$/.exec((await form.locator("pre").innerText()).trim())!;
    // by the access's name in the project's own folder, not beside a key of the machine's that has it too; one
    // that was there, open to all, is replaced
    const at = `.ssh/forgust/${project.full_path}/id-ed25519`;
    const file = join(home, at);
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, "the one before", { mode: 0o644 });
    execFileSync("sh", ["-euc", save], { stdio: "pipe", env: { ...process.env, HOME: home } });
    expect(readFileSync(file, "utf8")).toBe(key);
    expect((statSync(file).mode & 0o777).toString(8)).toBe("600");
    expect(clone).toMatch(new RegExp(`^git clone -c core\\.sshCommand='ssh -i ~/${at} -o IdentitiesOnly=yes' (ssh://)?git@\\S+${project.full_path}\\.git$`));
    const [made] = await api("get", `/projects/${project.id}/deploy_keys`);
    expect(made).toMatchObject({ title: "id_ed25519", fingerprint: fingerprint(key), can_push: true });
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
    await form.getByRole("button", { name: "Done" }).click();
    const row = (name: string) => page.locator("#machine-access .item", { hasText: name });
    await expect(row("id_ed25519")).toHaveClass(/just-added/);
    await expect(row("id_ed25519")).toContainText("Deploy key");
    await expect(row("id_ed25519")).toContainText("Pulls and pushes code");
    await expect(row("id_ed25519")).toContainText("expires in 3 months");
    // nothing to rotate: another is given, under the same name
    await expect(row("id_ed25519").getByRole("button", { name: /^Rotate/ })).toHaveCount(0);

    // one the machine has: no secret to copy; several lines are several keys, refused as such
    await page.getByRole("button", { name: "Give access" }).click();
    await box(form, "Repository", "Clone and pull").click();
    await way("Existing SSH key").click();
    await form.getByLabel("Name").fill("backup-host");
    await expect(give).toBeDisabled();
    await publicKey.fill(`${sshKey()}\n${sshKey()}`);
    await give.click();
    await expect(form.locator(".alert.error")).toContainText("one public key, on a single line");
    const mine = sshKey();
    await publicKey.fill(mine);
    // Enter sends, from there too
    await publicKey.press("Enter");
    await expect(form).toContainText("The key can be used now.");
    await expect(form.locator("pre")).toHaveText(new RegExp(`^git clone (ssh://)?git@\\S+${project.full_path}\\.git$`));
    await expect(form.getByRole("status")).toHaveText("Key not used yet");
    await form.getByRole("button", { name: "Done" }).click();
    await expect(row("backup-host")).toContainText("Pulls code");

    // given again, it is the one it was, whatever the name typed: its last use before, or another key's, says
    // nothing of the machine
    await api("post", `/projects/${project.id}/deploy_keys`, { title: "ci", key: sshKey() });
    let used = new Date(Date.now() - 3 * 86_400_000).toISOString();
    await page.route(/\/deploy_keys$/, async (route) => {
      const response = await route.fetch();
      const dated = (k: { title: string }) => ({ ...k, last_used_at: k.title === "ci" ? new Date().toISOString() : used });
      const json = await response.json();
      await route.fulfill({ response, json: Array.isArray(json) ? json.map(dated) : dated(json) });
    });
    await page.getByRole("button", { name: "Give access" }).click();
    await box(form, "Repository", "Push").click();
    await way("Existing SSH key").click();
    await form.getByLabel("Name").fill("backup-server");
    await publicKey.fill(mine);
    await give.click();
    await expect(form).toContainText("The key can be used now.");
    await page.waitForResponse((r) => r.url().endsWith("/deploy_keys") && r.request().method() === "GET");
    await expect(form.getByRole("status")).toHaveText("Key not used yet");
    used = new Date().toISOString();
    await expect(form.getByRole("status")).toHaveText("Key used just now");
    await form.getByRole("button", { name: "Done" }).click();
    await expect(row("backup-host")).toHaveClass(/just-added/);
    await expect(row("backup-host")).toContainText("Pulls and pushes code");
    await expect(row("backup-server")).toHaveCount(0);
  } finally {
    rmSync(home, { recursive: true, force: true });
    await remove();
  }
});

test("a group gives access to all its projects; a person's own space has no bots; old links lead here", async ({ page }) => {
  const api = await apiCall(page);
  const k = `${Date.now() % 1_000_000}${Math.random().toString(36).slice(2, 5)}`;
  const group = await api("post", "/groups", { name: `Machines ${k}`, path: `machines-${k}` });
  try {
    for (const old of ["integrations#deploy-tokens", "integrations#access-tokens"]) {
      await page.goto(`/machines-${k}/-/settings/${old}`);
      await expect(page).toHaveURL(new RegExp(`/machines-${k}/-/settings/machine_access$`));
    }
    await page.getByRole("button", { name: "Give access" }).click();
    const form = page.getByRole("dialog");
    // a deploy key is a project's: a group gives tokens alone, and says nothing of keys
    await expect(form.getByRole("radio")).toHaveCount(0);
    await expect(form).not.toContainText(/SSH|key/);
    await box(form, "Repositories", "Clone and pull").click();
    await box(form, "Whole projects", "Make changes").click();
    expect(await ticks(form)).toBe("oo- oo oo xx-");
    await form.getByLabel("Name").fill("backup");
    await form.getByRole("button", { name: "Give access" }).click();
    await expect(form.locator("pre", { hasText: "git clone" })).toContainText(`/machines-${k}/PROJECT.git`);
    await expect(form.locator(".recipes > :not([inert])")).toContainText("Replace PROJECT");
    await form.getByRole("button", { name: "Done" }).click();
    await expect(page.locator("#machine-access .item", { hasText: "backup" })).toContainText("Changes whole projects");

    // deploy tokens alone: no role, so nothing that takes one
    await page.goto(`/${ADMIN}/-/settings/machine_access`);
    await page.getByRole("button", { name: "Give access" }).click();
    expect(await ticks(form)).toBe("-- -- --");
    await expect(form).not.toContainText(/Protected branches|Whole project/);
  } finally {
    await api("delete", `/groups/${group.id}`);
  }
});

test("without registries, nothing about images and packages", async ({ page }) => {
  const { web, remove } = await freshProject(page, "machine-code", { "README.md": "# Code\n" });
  try {
    // the project by itself, and as it comes with its address
    await page.route(/\/api\/v1\/(projects\/[^/?]+$|resolve\?)/, async (route) => {
      const response = await route.fetch();
      const json = await response.json();
      const none = { registry: null, packages: null };
      await route.fulfill({ response, json: "kind" in json ? { ...json, project: json.project && { ...json.project, ...none } } : { ...json, ...none } });
    });
    // a link kept from when there was one ticks nothing
    await page.goto(`${web}/-/settings/machine_access?give=pull_images`);
    const form = page.getByRole("dialog");
    await expect(form.getByRole("group", { name: "Whole project the code, issues, merge requests, pipelines" })).toBeVisible();
    expect(await ticks(form)).toBe("--- ---");
    await box(form, "Whole project", "Make changes").click();
    expect(await ticks(form)).toBe("oo- xx-");
  } finally {
    await page.unrouteAll({ behavior: "ignoreErrors" });
    await remove();
  }
});
