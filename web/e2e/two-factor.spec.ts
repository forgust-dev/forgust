import { createHash, createHmac } from "node:crypto";
import type { Browser, Page } from "@playwright/test";
import { qr } from "../src/components/qr";
import { apiCall, expect, isMobile, test } from "./fixtures";

/** The current TOTP code for a base32 secret (RFC 6238: SHA-1, 30 s, 6 digits). */
function totp(secret: string, ahead = 0): string {
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  let bits = "";
  for (const c of secret.replace(/=+$/, "").toUpperCase()) bits += alphabet.indexOf(c).toString(2).padStart(5, "0");
  const key = Buffer.from(bits.match(/.{8}/g)!.map((b) => parseInt(b, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 1000 / 30) + ahead));
  const h = createHmac("sha1", key).update(counter).digest();
  const o = h[h.length - 1] & 0xf;
  return String((h.readUInt32BE(o) & 0x7fffffff) % 1_000_000).padStart(6, "0");
}

test("the QR code of a key is the one other encoders draw", () => {
  // for two addresses, a short name's and the longest's: the squares of npm's own encoder, hashed
  const drawn = (name: string) => {
    const rows = qr(`otpauth://totp/Forgust:${name}?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=Forgust`)!;
    return createHash("sha256").update(rows.map((row) => row.map(Number).join("")).join("\n")).digest("hex");
  };
  expect(drawn("ana")).toBe("61bab0dfa4c9907c28b151c54c616db5ee46a25b13586979cdaefcd18a50d6a7");
  expect(drawn("a".repeat(255))).toBe("63daea7c765be58cca3e13a6b4146e53b858302a8e42d933d1daf92bb1d78b90");
  // none for what it cannot hold: the key is typed then
  expect(qr("a".repeat(363))).toBeNull();
});

test("two-factor: recovery codes are shown once and sign in once", async ({ page, browser }) => {
  const admin = await apiCall(page);
  const username = `tfa${Date.now()}`;
  const pw = "a-long-test-password";
  const u = await admin("post", "/admin/users", { username, email: `${username}@example.com`, password: pw });

  const ctx = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  const me = await ctx.newPage();
  const signIn = async () => {
    await me.goto("/login");
    await me.getByLabel("Username or email").fill(username);
    await me.getByLabel("Password").fill(pw);
    await me.getByRole("button", { name: "Sign in", exact: true }).click();
  };
  try {
    await signIn();
    await expect.poll(() => me.evaluate(() => location.pathname)).not.toBe("/login");
    await me.goto("/profile/security");
    await me.getByRole("button", { name: "Set up an authenticator app" }).click();
    const win = me.getByRole("dialog", { name: "Set up an authenticator app" });
    const step = win.locator("[aria-current=step]");
    await expect(step).toContainText("Password");
    await win.getByLabel("Your password").fill(pw);
    await win.getByRole("button", { name: "Next" }).click();
    // the key, to type in fours, or in the address its QR code and its button hold
    await expect(step).toContainText("App");
    const secret = (await win.locator(".scan-key code").textContent())!.replace(/ /g, "");
    // a phone has the app: it opens it, with nothing to scan
    await expect(win.locator(".qr")).toBeVisible({ visible: !isMobile(page) });
    await expect(win.locator(".scan-open")).toBeVisible({ visible: isMobile(page) });
    await expect(win.locator(".scan-open")).toHaveAttribute("href", new RegExp(`^otpauth://totp/Forgust:${username}\\?secret=${secret}&`));
    // the sixth digit sends the code; a wrong one empties the field for the next
    const code = win.getByLabel("The 6-digit code it shows");
    await code.fill("12345");
    await code.press("6");
    await expect(win.getByText("the code is not valid")).toBeVisible();
    await expect(code).toHaveValue("");
    await code.fill(totp(secret));

    // the codes, this once: only its button closes them, whatever the account says behind
    await expect(step).toContainText("Recovery codes");
    const codes = (await win.locator(".recovery-codes").textContent())!.trim().split("\n");
    expect(codes).toHaveLength(10);
    await me.keyboard.press("Escape");
    await win.getByRole("button", { name: "I saved them" }).click();
    await expect(win).toHaveCount(0);
    await expect(me.getByText("10 recovery codes left.")).toBeVisible();

    // a lost authenticator: a recovery code instead
    await ctx.clearCookies();
    await signIn();
    await me.getByRole("button", { name: /Use a recovery code/ }).click();
    await me.getByLabel("Recovery code").fill(codes[0]);
    await me.getByRole("button", { name: "Verify" }).click();
    await expect.poll(() => me.evaluate(() => location.pathname)).not.toBe("/login");
    await me.goto("/profile/security");
    await expect(me.getByText("9 recovery codes left.")).toBeVisible();

    // used up: refused the second time
    await ctx.clearCookies();
    await signIn();
    await me.getByRole("button", { name: /Use a recovery code/ }).click();
    await me.getByLabel("Recovery code").fill(codes[0]);
    await me.getByRole("button", { name: "Verify" }).click();
    await expect(me.locator(".alert, .error-box, [role=alert]").first()).toBeVisible();
    await expect.poll(() => me.evaluate(() => location.pathname)).toBe("/login");
  } finally {
    await ctx.close();
    await admin("delete", `/admin/users/${u.id}`);
  }
});

/** A signed-in browser of a new account, and how to remove the account after. */
async function newAccount(page: Page, browser: Browser, prefix: string) {
  const admin = await apiCall(page);
  const username = `${prefix}${Date.now()}`;
  const pw = "a-long-test-password";
  const u = await admin("post", "/admin/users", { username, email: `${username}@example.com`, password: pw });
  const ctx = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  const me = await ctx.newPage();
  const signIn = async () => {
    await me.goto("/login");
    await me.getByLabel("Username or email").fill(username);
    await me.getByLabel("Password").fill(pw);
    await me.getByRole("button", { name: "Sign in", exact: true }).click();
  };
  const done = async () => {
    await ctx.close();
    await admin("delete", `/admin/users/${u.id}`);
  };
  return { me, ctx, username, pw, signIn, done };
}

/** Chromium's virtual authenticator (WebAuthn over CDP), in this page. */
async function virtualAuthenticator(me: Page, passkey: boolean) {
  const cdp = await me.context().newCDPSession(me);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", {
    options: { protocol: "ctap2", transport: passkey ? "internal" : "usb", hasResidentKey: passkey, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true },
  });
  return { cdp, authenticatorId };
}

const webauthnAvailable = async (page: Page) => (await (await page.request.get("/api/v1/setup")).json()).webauthn as boolean;

test("security key: a second factor after the password", async ({ page, browser }) => {
  test.skip(!(await webauthnAvailable(page)), "WebAuthn needs the server at https or localhost");
  const { me, pw, signIn, done } = await newAccount(page, browser, "key");
  try {
    await virtualAuthenticator(me, false);
    await signIn();
    await expect.poll(() => me.evaluate(() => location.pathname)).not.toBe("/login");
    await me.goto("/profile/security");
    const keys = me.locator(".card", { hasText: "Security keys" });
    // added in a window, its password field with an eye
    await keys.getByRole("button", { name: "Add a security key" }).click();
    const add = me.getByRole("dialog", { name: "Add a security key" });
    await add.getByLabel("Name").fill("Virtual key");
    await add.getByLabel("Confirm with your password").fill(pw);
    await expect(add.getByRole("button", { name: "Show" })).toBeVisible();
    await add.getByRole("button", { name: "Add security key" }).click();
    await expect(add).toHaveCount(0);
    await expect(keys.getByText("Virtual key")).toBeVisible();
    // the first second factor: recovery codes, this once
    await expect(me.getByText("Save your recovery codes")).toBeVisible();
    await me.getByRole("button", { name: "I saved them" }).click();
    await expect(me.getByRole("heading", { name: /^Two-factor authentication/ })).toContainText("Enabled");

    // the password, then the key
    await me.context().clearCookies();
    await signIn();
    await me.getByRole("button", { name: "Use your security key" }).click();
    await expect.poll(() => me.evaluate(() => location.pathname)).not.toBe("/login");

    // removed (the password again): two-factor is off
    await me.goto("/profile/security");
    await keys.getByRole("button", { name: "Remove…" }).click();
    await keys.getByLabel("Your password", { exact: true }).fill(pw);
    await keys.getByRole("button", { name: "Remove", exact: true }).click();
    await expect(keys.getByText("Virtual key removed.")).toBeVisible();
    await expect(me.getByRole("heading", { name: /^Two-factor authentication/ })).toContainText("Off");
  } finally {
    await done();
  }
});

test("passkey: sign in without a password", async ({ page, browser }) => {
  test.skip(!(await webauthnAvailable(page)), "WebAuthn needs the server at https or localhost");
  const { me, username, pw, signIn, done } = await newAccount(page, browser, "pk");
  try {
    await virtualAuthenticator(me, true);
    await signIn();
    await expect.poll(() => me.evaluate(() => location.pathname)).not.toBe("/login");
    await me.goto("/profile/security");
    const passkeys = me.locator(".card", { hasText: "Your passkeys" });
    await passkeys.getByRole("button", { name: "Add a passkey" }).click();
    const add = me.getByRole("dialog", { name: "Add a passkey" });
    await add.getByLabel("Name").fill("This laptop");
    await add.getByLabel("Confirm with your password").fill(pw);
    await add.getByRole("button", { name: "Add passkey" }).click();
    await expect(passkeys.getByText("This laptop")).toBeVisible();
    await expect(passkeys.getByText("never used")).toBeVisible();

    // signed out: no username, no password
    await me.context().clearCookies();
    await me.goto("/login");
    await me.getByRole("button", { name: "Sign in with a passkey" }).click();
    await expect.poll(() => me.evaluate(() => location.pathname)).not.toBe("/login");
    const who = await (await me.request.get("/api/v1/user")).json();
    expect(who.username).toBe(username);
    await me.goto("/profile/security");
    await expect(passkeys.getByText(/last used/)).toBeVisible();
  } finally {
    await done();
  }
});
