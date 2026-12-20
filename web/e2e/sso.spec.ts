import { test, expect, isMobile } from "./fixtures";

// Sign-in through a provider (single sign-on). The suite's server has no
// provider and has its accounts: what the server answers is stood in for.

const corp = [{ name: "corp", display_name: "Corp" }];

test("SSO: the first administrator comes through a provider from the setup page", async ({ browser, page }) => {
  test.skip(isMobile(page), "one run is enough");
  const guest = await (await browser.newContext({ storageState: { cookies: [], origins: [] } })).newPage();
  await guest.route("**/api/v1/auth/providers", (route) => route.fulfill({ json: corp }));
  let sent: unknown = null;
  await guest.route("**/api/v1/setup/oidc/corp", (route) => {
    sent = route.request().postDataJSON();
    return route.fulfill({ json: { url: "http://127.0.0.1:9/authorize?client_id=forgust" } });
  });
  let went = "";
  await guest.route("http://127.0.0.1:9/**", (route) => {
    went = route.request().url();
    return route.fulfill({ status: 200, contentType: "text/plain", body: "the provider" });
  });
  await guest.goto("/setup?token=the-token");
  await expect(guest.getByRole("heading", { name: "Create the first administrator" })).toBeVisible();
  await guest.getByRole("button", { name: "Continue with Corp" }).click();
  await expect.poll(() => went).toContain("/authorize");
  expect(sent).toEqual({ token: "the-token" });

  // without the token, nothing to send
  await guest.goto("/setup");
  await expect(guest.getByRole("button", { name: "Continue with Corp" })).toBeDisabled();

  // what did not work out comes back to the welcome page
  let firstAdmins: typeof corp = [];
  await guest.route("**/api/v1/setup", (route) =>
    route.request().method() === "GET"
      ? route.fulfill({ json: { needs_setup: true, email_enabled: false, webauthn: false, version: null, first_admin_providers: firstAdmins } })
      : route.fallback(),
  );
  await guest.goto(`/login?error=${encodeURIComponent("the provider did not return a verified email")}`);
  await expect(guest.getByRole("heading", { name: "Welcome to Forgust" })).toBeVisible();
  await expect(guest.getByText("the provider did not return a verified email")).toBeVisible();
  await expect(guest.getByRole("link", { name: /Continue with/ })).toHaveCount(0);

  // a provider whose administrators' groups make the first administrator: no setup link needed
  firstAdmins = corp;
  await guest.goto("/login");
  await expect(guest.getByRole("link", { name: "Continue with Corp" })).toHaveAttribute("href", "/api/v1/auth/oidc/corp/start");
  await expect(guest.getByText("must be in one of Corp's administrators' groups")).toBeVisible();
  await guest.context().close();
});

test("SSO: with password and passkey sign-in off, the sign-in page offers the providers alone", async ({ browser, page }) => {
  test.skip(isMobile(page), "one run is enough");
  // the suite's server has no provider: the switch waits for one
  await page.goto("/admin/settings#sign-in");
  await expect(page.getByRole("switch", { name: "Sign in with a password or a passkey" })).toBeDisabled();
  await expect(page.getByText("Off needs a sign-in provider, configured in forgust.toml.")).toBeVisible();

  const guest = await (await browser.newContext({ storageState: { cookies: [], origins: [] } })).newPage();
  await guest.route("**/api/v1/auth/providers", (route) => route.fulfill({ json: corp }));
  // a slow answer: no password field meanwhile, whose password manager menu would stay
  // over the provider's button
  await guest.route("**/api/v1/setup", async (route) => {
    await new Promise((r) => setTimeout(r, 500));
    await route.fulfill({ json: { needs_setup: false, email_enabled: true, webauthn: true, version: null, first_admin_providers: [], local_sign_in: false } });
  });
  await guest.addInitScript(() => {
    new MutationObserver(() => {
      if (document.querySelector("input[type=password], input[autocomplete=username]")) (window as unknown as { sawPassword: boolean }).sawPassword = true;
    }).observe(document, { childList: true, subtree: true });
  });
  await guest.goto("/login");
  await expect(guest.getByRole("link", { name: "Continue with Corp" })).toHaveClass(/primary/);
  expect(await guest.evaluate(() => (window as unknown as { sawPassword?: boolean }).sawPassword ?? false)).toBe(false);
  await expect(guest.getByLabel("Username or email")).toHaveCount(0);
  await expect(guest.getByLabel("Password")).toHaveCount(0);
  await expect(guest.getByRole("button", { name: "Sign in with a passkey" })).toHaveCount(0);
  await expect(guest.getByText("Forgot password?")).toHaveCount(0);
  await guest.context().close();
});
