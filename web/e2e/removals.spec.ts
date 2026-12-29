// Whatever leaves a list asks first, saying what goes: Cancel keeps the row, the confirmation
// takes it away. One test per list whose button used to act at the first click.
import { request as http, type Locator, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test, expect, P, SEED, ADMIN, apiCall, csrfHeaders } from "./fixtures";
import { E2E_URL } from "./forgust-runner";
import { PASSWORD } from "./global-setup";

/** A name no other run uses: desktop and mobile run side by side. */
const unique = () => `${Date.now() % 1_000_000}${Math.random().toString(36).slice(2, 5)}`;

/** The row of `list` holding `text` goes by its button `button`: the window titled `title` asks
 *  first, Cancel keeps the row, `action` takes it away. */
async function askedFirst(page: Page, list: Locator, text: string, button: string, title: string, action: string) {
  const row = list.locator(".item", { hasText: text });
  const dialog = page.getByRole("alertdialog");
  await row.getByRole("button", { name: button, exact: true }).click();
  await expect(dialog).toContainText(title);
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(row).toBeVisible();
  await row.getByRole("button", { name: button, exact: true }).click();
  await dialog.getByRole("button", { name: action, exact: true }).click();
  await expect(row).toHaveCount(0);
}

/** Calls the API and lets it fail: what a test leaves behind once it failed half-way. */
async function quietly(page: Page, method: "delete" | "post", url: string) {
  await page.request[method](`/api/v1${url}`, { headers: await csrfHeaders(page) }).catch(() => undefined);
}

const section = (page: Page, title: string) => page.locator("section", { has: page.getByRole("heading", { name: title, exact: true }) });

test("unprotecting a branch, a tag or an environment asks first", async ({ page }) => {
  const api = await apiCall(page);
  const pid = (await api("get", `/resolve?path=${P.slice(1)}`)).id;
  const n = unique();
  const branch = await api("post", `/projects/${pid}/protected_branches`, { name: `e2e-unprotect-${n}`, push_access_level: "maintainer", merge_access_level: "maintainer" });
  const tag = await api("post", `/projects/${pid}/protected_tags`, { name: `e2e-unprotect-${n}-*`, create_access_level: "maintainer" });
  const env = await api("post", `/projects/${pid}/protected_environments`, { name: `e2e-unprotect-${n}`, deploy_access_level: "maintainer" });
  try {
    await page.goto(`${P}/-/settings/repository`);
    await askedFirst(page, section(page, "Protected branches"), `e2e-unprotect-${n}`, `Unprotect e2e-unprotect-${n}`, `Unprotect the branch e2e-unprotect-${n}?`, "Unprotect");
    await askedFirst(page, section(page, "Protected tags"), `e2e-unprotect-${n}-*`, `Unprotect e2e-unprotect-${n}-*`, `Unprotect the tags e2e-unprotect-${n}-*?`, "Unprotect");
    await page.goto(`${P}/-/settings/ci_cd`);
    await askedFirst(page, section(page, "Protected environments"), `e2e-unprotect-${n}`, `Unprotect e2e-unprotect-${n}`, `Unprotect the environment e2e-unprotect-${n}?`, "Unprotect");
  } finally {
    await quietly(page, "delete", `/projects/${pid}/protected_branches/${branch.id}`);
    await quietly(page, "delete", `/projects/${pid}/protected_tags/${tag.id}`);
    await quietly(page, "delete", `/projects/${pid}/protected_environments/${env.id}`);
  }
});

test("removing a webhook, an approval rule or a project from the job token's list asks first", async ({ page }) => {
  const api = await apiCall(page);
  const pid = (await api("get", `/resolve?path=${P.slice(1)}`)).id;
  const n = unique();
  const url = `https://hooks.example.com/e2e-${n}`;
  const hook = await api("post", `/projects/${pid}/hooks`, { url, events: ["push"] });
  const rule = await api("post", `/projects/${pid}/approval_rules`, { name: `e2e rule ${n}`, approvals_required: 2, min_access_level: "developer" });
  const other = `${SEED.group}/${SEED.other}`;
  const otherId = (await api("get", `/resolve?path=${other}`)).id;
  await api("post", `/projects/${pid}/job_token_allowlist`, { project: other });
  try {
    await page.goto(`${P}/-/settings/integrations`);
    await askedFirst(page, section(page, "Webhooks"), url, `Delete webhook ${url}`, `Delete the webhook ${url}?`, "Delete webhook");
    await page.goto(`${P}/-/settings/merge_requests`);
    await askedFirst(page, section(page, "Merge request approvals"), `e2e rule ${n}`, `Delete approval rule e2e rule ${n}`, `Delete the approval rule “e2e rule ${n}”?`, "Delete rule");
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    await page.goto(`${P}/-/settings/ci_cd`);
    const allowlist = section(page, "Job token access");
    await allowlist.locator(".item", { hasText: other }).getByRole("button", { name: `Remove ${other}` }).click();
    await expect(page.getByRole("alertdialog")).toContainText("Its jobs can no longer read this project");
    await page.getByRole("alertdialog").getByRole("button", { name: "Cancel" }).click();
    await askedFirst(page, allowlist, other, `Remove ${other}`, `Remove the project ${other}?`, "Remove project");
  } finally {
    await quietly(page, "delete", `/projects/${pid}/hooks/${hook.id}`);
    await quietly(page, "delete", `/projects/${pid}/approval_rules/${rule.id}`);
    await quietly(page, "delete", `/projects/${pid}/job_token_allowlist/${otherId}`);
  }
});

test("deleting a private registry, a file lock or a GPG key asks first", async ({ page }) => {
  const api = await apiCall(page);
  const pid = (await api("get", `/resolve?path=${P.slice(1)}`)).id;
  const n = unique();
  // the instance's registries: every project's dependency updates sign in with them
  const host = `e2e-${n}.registry.example`;
  const registry = await api("post", "/admin/renovate/host_rules", { match_host: host, username: "bot", password: "secret" });
  // a lock, taken over git-lfs's API as a push would
  const token = (await api("post", "/user/tokens", { name: `e2e-lock-${n}`, scopes: ["write_repository"] })) as { id: number; token: string };
  const path = `assets/e2e-${n}.bin`;
  const locked = await page.request.post(`${E2E_URL}${P}.git/info/lfs/locks`, {
    headers: { authorization: `Basic ${Buffer.from(`${ADMIN}:${token.token}`).toString("base64")}`, accept: "application/vnd.git-lfs+json", "content-type": "application/vnd.git-lfs+json" },
    data: { path },
  });
  expect(locked.status(), await locked.text()).toBe(201);
  const lock = (await locked.json()).lock as { id: string };
  const key = gpgPublicKey();
  const gpg = key ? ((await api("post", "/user/gpg_keys", { key })) as { id: number; fingerprint: string }) : null;
  try {
    await page.goto("/admin/dependency-updates");
    await askedFirst(page, section(page, "Private registries"), host, `Delete ${host}`, `Delete the registry ${host}?`, "Delete registry");
    await page.goto(`${P}/-/settings/repository`);
    await askedFirst(page, section(page, "Locked files"), path, `Unlock ${path}`, `Unlock the file ${path}?`, "Unlock");
    if (gpg) {
      const id = gpg.fingerprint.slice(-16);
      await page.goto("/profile/gpg_keys");
      const shown = gpg.fingerprint.replace(/(.{4})/g, "$1 ").trim();
      await askedFirst(page, page.locator(".list"), shown, `Delete GPG key ${id}`, `Delete the GPG key ${id}?`, "Delete key");
    }
  } finally {
    await quietly(page, "delete", `/admin/renovate/host_rules/${registry.id}`);
    await quietly(page, "delete", `/projects/${pid}/lfs_locks/${lock.id}`);
    if (gpg) await quietly(page, "delete", `/user/gpg_keys/${gpg.id}`);
    await quietly(page, "delete", `/user/tokens/${token.id}`);
    await quietly(page, "post", `/user/tokens/${token.id}/remove`);
  }
  if (!gpg) test.info().annotations.push({ type: "left out", description: "no gpg here: the GPG key's part" });
});

test("removing an address, or signing a browser out, asks first", async ({ page }) => {
  const api = await apiCall(page);
  const n = unique();
  const email = `e2e-${n}@example.com`;
  // an administrator's own address may count at once: then the password is asked
  const address = (await api("post", "/user/emails", { email, current_password: PASSWORD })) as { id: number };
  // another browser of yours, named by what it says it is
  const browser = `E2E-browser-${n}`;
  const other = await http.newContext({ baseURL: E2E_URL, userAgent: browser });
  try {
    expect((await other.post("/api/v1/auth/login", { data: { login: ADMIN, password: PASSWORD } })).ok()).toBeTruthy();
    await page.goto("/profile/profile");
    await askedFirst(page, section(page, "Other email addresses"), email, "Remove", `Remove the address ${email}?`, "Remove address");
    await page.goto("/profile/sessions");
    await askedFirst(page, page.locator(".list"), browser, "Sign out", `Sign out ${browser}?`, "Sign out");
    expect((await other.get("/api/v1/session")).status()).toBe(401);
  } finally {
    await quietly(page, "delete", `/user/emails/${address.id}`);
    await other.dispose();
  }
});

/** A fresh OpenPGP public key, armored, from the gpg on this machine; null without one. */
function gpgPublicKey(): string | null {
  const home = mkdtempSync(join(tmpdir(), "forgust-e2e-gpg-"));
  const gpg = (...args: string[]) => execFileSync("gpg", ["--homedir", home, "--batch", "--pinentry-mode", "loopback", "--passphrase", "", ...args], { stdio: "pipe" }).toString();
  try {
    gpg("--quick-gen-key", "E2E <e2e@example.com>", "ed25519", "sign", "never");
    return gpg("--armor", "--export", "e2e@example.com");
  } catch {
    return null;
  } finally {
    try {
      execFileSync("gpgconf", ["--homedir", home, "--kill", "gpg-agent"], { stdio: "pipe" });
    } catch {
      // no agent was started
    }
    rmSync(home, { recursive: true, force: true });
  }
}
