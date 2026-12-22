// Taking access away asks first, saying who loses what: an SSH key, a deploy key, a deploy token
// and a project's access token, each kept by Cancel, then gone by the confirmation.
import { generateKeyPairSync } from "node:crypto";
import type { Page } from "@playwright/test";
import { test, expect, P, apiCall, csrfHeaders } from "./fixtures";

/** A fresh public key, as `ssh-keygen -t ed25519` writes it. */
function sshKey(): string {
  const raw = Buffer.from(generateKeyPairSync("ed25519").publicKey.export({ format: "jwk" }).x!, "base64url");
  const part = (b: Buffer) => {
    const length = Buffer.alloc(4);
    length.writeUInt32BE(b.length);
    return Buffer.concat([length, b]);
  };
  return `ssh-ed25519 ${Buffer.concat([part(Buffer.from("ssh-ed25519")), part(raw)]).toString("base64")} e2e`;
}

/** The row holding `text` goes by its button `button`: the window titled `title` asks first,
 *  Cancel keeps the row, `action` takes it away. */
async function askedFirst(page: Page, text: string, button: string, title: string, action: string) {
  const row = page.locator(".item", { hasText: text }).filter({ has: page.getByRole("button", { name: button, exact: true }) });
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

test("deleting a key or revoking a token asks first; Cancel keeps it", async ({ page }) => {
  const api = await apiCall(page);
  const pid = (await api("get", `/resolve?path=${P.slice(1)}`)).id;
  // desktop and mobile run side by side: names of their own
  const n = `${Date.now() % 1_000_000}${Math.random().toString(36).slice(2, 5)}`;
  const ssh = await api("post", "/user/keys", { title: `e2e ssh ${n}`, key: sshKey() });
  const deployKey = await api("post", `/projects/${pid}/deploy_keys`, { title: `e2e deploy key ${n}`, key: sshKey(), can_push: false });
  const deployToken = await api("post", `/projects/${pid}/deploy_tokens`, { name: `e2e-deploy-${n}`, scopes: ["read_repository"] });
  const accessToken = await api("post", `/projects/${pid}/access_tokens`, { name: `e2e-access-${n}`, access_level: "developer", scopes: ["read_api"] });
  try {
    await page.goto("/profile/keys");
    await askedFirst(page, `e2e ssh ${n}`, `Delete SSH key e2e ssh ${n}`, `Delete the SSH key “e2e ssh ${n}”?`, "Delete key");
    await page.goto(`${P}/-/settings/repository`);
    await askedFirst(page, `e2e deploy key ${n}`, `Delete deploy key e2e deploy key ${n}`, `Delete the deploy key “e2e deploy key ${n}”?`, "Delete key");
    // a revoked token stays listed, marked so
    const deploy = page.locator(".item", { hasText: `e2e-deploy-${n}` });
    await deploy.getByRole("button", { name: "Revoke", exact: true }).click();
    await expect(page.getByRole("alertdialog")).toContainText(`Revoke the deploy token “e2e-deploy-${n}”?`);
    await page.getByRole("alertdialog").getByRole("button", { name: "Cancel" }).click();
    await expect(deploy.getByRole("button", { name: "Revoke", exact: true })).toBeVisible();
    await deploy.getByRole("button", { name: "Revoke", exact: true }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Revoke token", exact: true }).click();
    await expect(deploy).toContainText("Revoked");
    await page.goto(`${P}/-/settings/integrations`);
    const access = page.locator(".item", { hasText: `e2e-access-${n}` });
    await access.getByRole("button", { name: "Revoke", exact: true }).click();
    await expect(page.getByRole("alertdialog")).toContainText(`Revoke the token “e2e-access-${n}”?`);
    await page.getByRole("alertdialog").getByRole("button", { name: "Revoke token", exact: true }).click();
    await expect(access).toContainText("Revoked");
  } finally {
    // what a failure half-way left behind; each call may find it gone already
    const headers = await csrfHeaders(page);
    for (const url of [`/user/keys/${ssh.id}`, `/projects/${pid}/deploy_keys/${deployKey.id}`, `/projects/${pid}/deploy_tokens/${deployToken.id}`, `/projects/${pid}/access_tokens/${accessToken.bot_user_id ?? accessToken.id}`])
      await page.request.delete(`/api/v1${url}`, { headers }).catch(() => undefined);
  }
});
