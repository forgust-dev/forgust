import { createHash, randomBytes } from "node:crypto";
import { test, expect, isMobile } from "./fixtures";

// An AI assistant signs in with OAuth: it registers, the person allows
// it on the consent page, and the code it gets back buys a token.

const b64url = (b: Buffer) => b.toString("base64url");

test("MCP sign-in: the consent page", async ({ page }) => {
  test.skip(isMobile(page), "one run is enough");
  const redirect = "http://127.0.0.1:9/callback";
  const reg = await page.request.post("/oauth/register", { data: { client_name: "E2E Assistant", redirect_uris: [redirect] } });
  expect(reg.status()).toBe(201);
  const { client_id } = await reg.json();
  const verifier = b64url(randomBytes(32));
  const challenge = b64url(createHash("sha256").update(verifier).digest());
  const q = new URLSearchParams({ client_id, redirect_uri: redirect, response_type: "code", code_challenge: challenge, code_challenge_method: "S256", scope: "mcp", state: "st8" });

  // the browser goes back to the client: catch it there
  let back = "";
  await page.route("http://127.0.0.1:9/**", (route) => {
    back = route.request().url();
    return route.fulfill({ status: 200, contentType: "text/plain", body: "ok" });
  });
  await page.goto(`/oauth/authorize?${q}`);
  await expect(page.getByRole("heading", { name: "Allow E2E Assistant?" })).toBeVisible();
  await expect(page.getByText("127.0.0.1", { exact: true })).toBeVisible();
  const write = page.getByLabel(/Also let it make changes/);
  await expect(write).not.toBeChecked();
  await page.getByRole("button", { name: "Allow" }).click();
  await expect.poll(() => back).toContain("code=");
  const answer = new URL(back);
  expect(answer.searchParams.get("state")).toBe("st8");

  const t = await page.request.post("/oauth/token", {
    form: { grant_type: "authorization_code", code: answer.searchParams.get("code")!, client_id, redirect_uri: redirect, code_verifier: verifier },
  });
  expect(t.status()).toBe(200);
  const token = await t.json();
  // the consent page gives code mode (`mcp_api`) with the tools
  expect(token.scope).toBe("mcp mcp_api");
  const r = await page.request.post("/api/v4/mcp", {
    headers: { authorization: `Bearer ${token.access_token}` },
    data: { jsonrpc: "2.0", id: 1, method: "tools/list" },
  });
  const tools = (await r.json()).result.tools.map((x: { name: string }) => x.name);
  expect(tools).toContain("get_merge_request");
  expect(tools).not.toContain("create_issue");

  // the person sees it with their tokens
  await page.goto("/profile/tokens");
  await expect(page.locator(".item", { hasText: "MCP: E2E Assistant" }).first()).toContainText("used by an AI assistant");

  // and among their assistants: what it said it is, how it signed in, what it did
  const version = `${Date.now()}`; // its own at each try: a retry finds the first one's in the list
  const name = `E2E Assistant ${version}`;
  const mcp = (body: object) => page.request.post("/api/v4/mcp", { headers: { authorization: `Bearer ${token.access_token}` }, data: { jsonrpc: "2.0", id: 2, ...body } });
  await mcp({ method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "e2e", title: "E2E Assistant", version } } });
  await mcp({ method: "tools/call", params: { name: "get_mcp_server_version", arguments: {} } });
  // the server keeps a call once it has answered it: the page is opened after that
  await expect
    .poll(async () => {
      const { agents } = await (await page.request.get("/api/v1/user/mcp_agents")).json();
      return agents.find((x: { agent: { client?: string } }) => x.agent.client === name)?.calls.length;
    })
    .toBe(1);
  await page.goto("/profile/assistants");
  const row = page.locator(".mcp-agent", { hasText: name });
  await expect(row).toContainText("signed in through the browser");
  await expect(row.locator(".badge", { hasText: "read-only" })).toBeVisible();
  await expect(row.locator(".mcp-calls")).toContainText("get_mcp_server_version");
  // its page: its calls by day, filtered
  await row.getByRole("link", { name: "All its activity" }).click();
  await expect(page.getByRole("heading", { name })).toBeVisible();
  await expect(page.locator(".mcp-calls")).toContainText("get_mcp_server_version");
  await page.getByRole("radio", { name: "Failed" }).click();
  await expect(page.getByText("None among the calls loaded.")).toBeVisible();
  await page.goto("/profile/assistants");
  // disconnecting it revokes its token: it calls no more
  await row.getByRole("button", { name: "Disconnect" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Disconnect" }).click();
  await expect(row).toHaveCount(0);
  expect((await mcp({ method: "tools/list" })).status()).toBe(401);
});

test("MCP setup: each assistant's command, signing in or with a token", async ({ page }) => {
  await page.goto("/profile/assistants");
  const url = new URL("/api/v4/mcp", page.url()).toString();
  const box = page.locator(".commands");
  await expect(box).toContainText(`claude mcp add --transport http forgust ${url}`);
  await expect(page.getByText("run /mcp and choose forgust")).toBeVisible();
  await expect(page.getByText("MCP server address", { exact: true })).toBeVisible();
  await expect(page.getByText("Command", { exact: true })).toBeVisible();
  await page.getByRole("group", { name: "Assistant" }).getByLabel("Assistant").click();
  await page.getByRole("option", { name: "Codex CLI" }).click();
  await expect(box).toContainText(`codex mcp add forgust --url ${url}`);
  await page.getByRole("radio", { name: "With a token" }).click();
  await expect(box).toContainText('bearer_token_env_var = "FORGUST_TOKEN"');
  await expect(page.getByRole("link", { name: "Access tokens" }).last()).toHaveAttribute("href", "/profile/tokens");
});
