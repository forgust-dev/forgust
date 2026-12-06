import { apiCall, expect, test } from "./fixtures";

declare global {
  interface Window {
    /** the clipboard the page is kept from, to read it back */
    realClipboard: Clipboard;
  }
}

// Over plain HTTP (but localhost) the page is not a secure context: no navigator.clipboard.
test("copying without the clipboard API: the old way, else it says so and selects the text", async ({ page }) => {
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.addInitScript(() => {
    window.realClipboard = navigator.clipboard;
    Object.defineProperty(Navigator.prototype, "clipboard", { get: () => undefined, configurable: true });
  });
  const read = () => page.evaluate(() => window.realClipboard.readText());
  const write = (s: string) => page.evaluate((s) => window.realClipboard.writeText(s), s);
  const name = `copy ${Date.now()}`;
  await page.goto("/profile/tokens");
  await page.getByRole("button", { name: "Create a token" }).click();
  await page.getByLabel("Name").fill(name);
  await page.getByRole("button", { name: "Create token" }).click();
  const field = page.getByLabel("Copy value");
  const token = await field.inputValue();
  expect(token).not.toBe("");

  // through a hidden field and execCommand("copy")
  await write("before");
  await page.getByRole("button", { name: "Copy", exact: true }).click();
  await expect(page.getByText("Copied", { exact: true })).toBeVisible();
  expect(await read()).toBe(token);
  await expect(page.getByText("Copied", { exact: true })).toBeHidden();

  // the browser refuses that too: it says so, and the token is selected to copy by hand
  await page.evaluate(() => (document.execCommand = () => false));
  await write("before");
  await page.getByRole("button", { name: "Copy", exact: true }).click();
  await expect(page.getByText("Failed to copy")).toBeVisible();
  await expect(page.getByText("Copied", { exact: true })).toBeHidden();
  await expect(field).toBeFocused();
  expect(await field.evaluate((i: HTMLInputElement) => [i.selectionStart, i.selectionEnd])).toEqual([0, token.length]);
  expect(await read()).toBe("before");

  // tidy: revoke it
  const api = await apiCall(page);
  const tokens: { id: number; name: string }[] = await api("get", "/user/tokens");
  await api("delete", `/user/tokens/${tokens.find((t) => t.name === name)!.id}`);
});
