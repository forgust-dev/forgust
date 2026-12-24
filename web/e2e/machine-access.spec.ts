// Giving a machine access: the form asks what it does and hands over commands that work as pasted,
// the list says what each one does, and a secret is rotated without a cut.
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Locator } from "@playwright/test";
import { test, expect, freshProject, apiCall, isMobile, sshKey } from "./fixtures";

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

test("a server pulls code: from the Clone menu to a clone, then a new secret", async ({ page }) => {
  const { web, remove } = await freshProject(page, "machine", { "README.md": "# Machine\n" });
  try {
    await page.goto(web);
    await page.getByRole("button", { name: /^(Clone|Code)$/ }).first().click();
    await page.getByRole("link", { name: "Give access" }).click();
    const form = page.getByRole("dialog");
    await expect(form.getByRole("radio", { name: /^Pull code/ })).toBeChecked();
    await expect(form.getByRole("radio", { name: /^Pull code/ })).toBeFocused();
    // 90 days unless chosen otherwise
    await expect(form.getByRole("combobox", { name: "Expires" })).toContainText("In 90 days");
    await form.getByLabel("Name").fill("prod-1");
    await form.getByRole("button", { name: "Give access" }).click();
    const command = form.locator("pre", { hasText: "git clone" });
    await expect(command).toBeVisible();
    const first = (await command.innerText()).trim();
    expect(pasted(first)).toMatch(/^[0-9a-f]{40}/);
    await form.getByRole("button", { name: "Done" }).click();
    await expect(form).toHaveCount(0);
    // the address does not open the form again
    expect(page.url()).not.toContain("give=");

    const row = page.locator("#machine-access .item", { hasText: "prod-1" });
    await expect(row).toContainText("Pulls code");
    await expect(row).toContainText("Deploy token");
    await page.reload();
    await expect(row).toContainText(/used .*(now|ago)/);

    // a new secret; the old one works meanwhile
    await row.getByRole("button", { name: "Rotate prod-1" }).click();
    await form.getByRole("button", { name: "Create the new secret" }).click();
    await expect(form).toContainText("The old secret works for 24 more hours");
    const second = (await command.innerText()).trim();
    expect(second).not.toEqual(first);
    pasted(second);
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

test("pushing to protected branches takes a bot with a role; the API too", async ({ page }) => {
  const { web, remove } = await freshProject(page, "machine-bot", { "README.md": "# Bot\n" });
  try {
    await page.goto(`${web}/-/settings/machine_access`);
    const form = page.getByRole("dialog");
    await page.getByRole("button", { name: "Give access" }).click();
    await form.getByRole("radio", { name: /^Push code/ }).click();
    await expect(form).toContainText("protected branches refuse its pushes");
    await expect(form.getByRole("combobox", { name: "Role" })).toHaveCount(0);
    await form.getByRole("switch", { name: "It pushes to protected branches" }).click();
    await expect(form.getByRole("combobox", { name: "Role" })).toContainText("Maintainer");
    await form.getByLabel("Name").fill("release-bot");
    await form.getByRole("button", { name: "Give access" }).click();
    pasted((await form.locator("pre", { hasText: "git clone" }).innerText()).trim());
    await form.getByRole("button", { name: "Done" }).click();
    const row = page.locator("#machine-access .item", { hasText: "release-bot" });
    await expect(row).toContainText("Access token");
    await expect(row).toContainText("maintainer");
    await expect(row).toContainText("Pulls and pushes code");

    await page.getByRole("button", { name: "Give access" }).click();
    // the role is the purpose's, not the one another purpose needed
    await form.getByRole("radio", { name: /^Push code/ }).click();
    await form.getByRole("switch", { name: "It pushes to protected branches" }).click();
    await form.getByRole("radio", { name: /^Call the API/ }).click();
    await expect(form.getByRole("combobox", { name: "Role" })).toContainText("Reporter");
    // to change things, only the roles that can
    await form.getByRole("radio", { name: "Read and change" }).click();
    await expect(form.getByRole("combobox", { name: "Role" })).toContainText("Developer");
    await form.getByRole("combobox", { name: "Role" }).click();
    await expect(page.getByRole("option")).toHaveText(["Developer", "Maintainer"]);
    await page.keyboard.press("Escape");
    await form.getByRole("radio", { name: "Read", exact: true }).click();
    await expect(form.getByRole("combobox", { name: "Role" })).toContainText("Reporter");
    await form.getByLabel("Name").fill("dashboard");
    await form.getByRole("combobox", { name: "Expires" }).click();
    await page.getByRole("option", { name: "Never" }).click();
    await form.getByRole("button", { name: "Give access" }).click();
    const curl = await form.locator("pre", { hasText: "curl" }).innerText();
    const [, token, url] = /PRIVATE-TOKEN: (\S+)' (\S+)/.exec(curl)!;
    const said = await page.request.fetch(url, { headers: { "PRIVATE-TOKEN": token, cookie: "" } });
    expect(said.status()).toBe(200);
    await form.getByRole("button", { name: "Done" }).click();
    await expect(page.locator("#machine-access .item", { hasText: "dashboard" })).toContainText("never expires");
    // nothing wider than a phone
    if (isMobile(page)) expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
    // from the registry: what it is for is chosen, and the window starts there
    await page.goto(`${web}/-/settings/machine_access?give=pull_images`);
    await expect(form.getByRole("radio", { name: /^Pull images/ })).toBeChecked();
    await expect(form.getByRole("radio", { name: /^Pull images/ })).toBeFocused();
    await form.getByLabel("Name").fill("cluster");
    await form.getByRole("button", { name: "Give access" }).click();
    await expect(form.locator("pre")).toContainText("docker login");
    await form.getByRole("radio", { name: "Kubernetes", exact: true }).click();
    await expect(form.locator("pre")).toContainText("kubectl create secret docker-registry cluster");
  } finally {
    await remove();
  }
});

test("the code, the images and the API: a row each in the form, an icon each in the list", async ({ page }) => {
  const { web, project, api, remove } = await freshProject(page, "machine-about", { "README.md": "# About\n" });
  const icon = (at: Locator) => at.locator("svg").getAttribute("class");
  try {
    await api("post", `/projects/${project.id}/deploy_tokens`, { name: "build-farm", scopes: ["read_repository", "write_registry"], expires_at: null });
    await page.goto(`${web}/-/settings/machine_access?give=pull_code`);
    const form = page.getByRole("dialog");
    const card = (name: string) => form.getByRole("radio", { name: new RegExp(`^${name}`) });
    const at = async (name: string) => (await card(name).boundingBox())!;
    for (const [pull, push] of [["Pull code", "Push code"], ["Pull images", "Push images"], ["Call the API", "Something else"]]) {
      expect((await at(push)).y, `${push} beside ${pull}`).toBeCloseTo((await at(pull)).y, 0);
      expect((await at(push)).x).toBeGreaterThan((await at(pull)).x);
    }
    expect((await at("Pull images")).y).toBeGreaterThan((await at("Pull code")).y);
    const code = await icon(card("Pull code"));
    const images = await icon(card("Pull images"));
    expect(await icon(card("Push code"))).toBe(code);
    expect(await icon(card("Push images"))).toBe(images);
    expect(new Set([code, images, await icon(card("Call the API")), await icon(card("Something else"))]).size).toBe(4);

    // a token's scopes, the same way
    await card("Something else").click();
    const top = async (scope: string) => (await form.getByRole("checkbox", { name: scope, exact: true }).boundingBox())!.y;
    expect(await top("write_repository")).toBeCloseTo(await top("read_repository"), 0);
    expect(await top("read_registry")).toBeGreaterThan(await top("read_repository"));
    expect(await top("write_registry")).toBeCloseTo(await top("read_registry"), 0);
    await form.getByRole("button", { name: "Cancel" }).click();

    const row = page.locator("#machine-access .item", { hasText: "build-farm" });
    expect(await icon(row.getByText("Pulls code", { exact: true }))).toBe(code);
    expect(await icon(row.getByText("Pulls and pushes images", { exact: true }))).toBe(images);
    if (isMobile(page)) {
      // what it does has the whole row, its buttons under it
      const facts = (await row.locator(".row-meta").boundingBox())!;
      expect((await row.getByRole("button", { name: /^Rotate/ }).boundingBox())!.y).toBeGreaterThanOrEqual(facts.y + facts.height);
    }
  } finally {
    await remove();
  }
});

test("an SSH key pulls code; a project's old links lead here", async ({ page }) => {
  const { web, remove } = await freshProject(page, "machine-ssh", { "README.md": "# SSH\n" });
  try {
    for (const old of ["repository#deploy-keys", "repository#deploy-tokens", "integrations#access-tokens"]) {
      await page.goto(`${web}/-/settings/${old}`);
      await expect(page).toHaveURL(new RegExp(`${web}/-/settings/machine_access$`));
      await expect(page.locator("#machine-access")).toBeVisible();
    }
    await page.getByRole("button", { name: "Give access" }).click();
    const form = page.getByRole("dialog");
    await form.getByLabel("Name").fill("backup-host");
    await form.getByRole("radio", { name: "An SSH key" }).click();
    await form.getByRole("textbox", { name: /^Public key/ }).fill(sshKey());
    await form.getByRole("button", { name: "Give access" }).click();
    // no secret to copy: the machine holds its own
    await expect(form).toContainText("The key can be used now.");
    await expect(form.locator("pre")).toContainText(/git clone (ssh:\/\/)?git@.*machine-ssh-\d+\.git/);
    await form.getByRole("button", { name: "Done" }).click();
    const row = page.locator("#machine-access .item", { hasText: "backup-host" });
    await expect(row).toHaveClass(/just-added/);
    await expect(row).toContainText("Deploy key");
    await expect(row).toContainText("expires in 3 months");
    // its secret never leaves the machine: nothing to rotate from here
    await expect(row.getByRole("button", { name: /^Rotate/ })).toHaveCount(0);
  } finally {
    await remove();
  }
});

test("a group gives access to all its projects; old links lead here", async ({ page }) => {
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
    // a deploy key is a project's
    await expect(form.getByRole("radio", { name: "An SSH key" })).toHaveCount(0);
    await form.getByLabel("Name").fill("backup");
    await form.getByRole("button", { name: "Give access" }).click();
    await expect(form.locator("pre", { hasText: "git clone" })).toContainText(`/machines-${k}/PROJECT.git`);
    await expect(form).toContainText("Replace PROJECT");
  } finally {
    await api("delete", `/groups/${group.id}`);
  }
});
