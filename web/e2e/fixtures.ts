import { generateKeyPairSync } from "node:crypto";
import { request, test as base, expect, type APIRequestContext, type Locator, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { E2E_URL } from "./forgust-runner";
import { ADMIN, SEED } from "./global-setup";

export { expect, SEED, ADMIN };

/** Every test fails on an uncaught page error or a console error. */
export const test = base.extend<{ errors: string[] }>({
  errors: [
    async ({ page }, use) => {
      const errors: string[] = [];
      page.on("pageerror", (e) => errors.push(String(e)));
      // anything the page's CSP blocks is a failure too, not just a console line
      await page.addInitScript(() => {
        document.addEventListener("securitypolicyviolation", (e) => console.error(`CSP blocked ${e.blockedURI} (${e.violatedDirective})`));
      });
      page.on("console", (m) => {
        // 400/401/403/404/409: answers the page shows (validation, sign-in, access, a conflict); 5xx and the rest fail
        if (m.type() === "error" && !/status of 40[01349]/.test(m.text())) errors.push(m.text());
      });
      await use(errors);
      expect(errors, "page errors").toEqual([]);
    },
    { auto: true },
  ],
});

export const P = `/${SEED.group}/${SEED.project}`;

export const isMobile = (page: Page) => (page.viewportSize()?.width ?? 1000) < 900;

/** Goes to a page by the menu: in the sidebar, the entry named `section`; on a phone, in the bar at the bottom, that
 * entry, then the page (`name`) of those it shows. */
export async function byMenu(page: Page, section: string, name = section) {
  if (!isMobile(page)) return page.locator(".sidebar").getByRole("link", { name: section }).click();
  await page.locator(".bottom-bar").getByRole("button", { name: section }).click();
  await page.locator(".bar-pages.open").getByRole("link", { name }).click();
}

/** Wait for an SPA route (no full navigation happens, so no waitForURL). */
export async function at(page: Page, path: string | RegExp) {
  await expect.poll(() => page.evaluate(() => location.pathname + location.hash)).toMatch(typeof path === "string" ? new RegExp(`^${path.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`) : path);
}

/** A menu or a list that has come in, and moves no more. */
export const still = (popup: Locator) => expect.poll(() => popup.evaluate((e) => e.hasAttribute("data-starting-style") || e.getAnimations().length > 0)).toBe(false);

/** Opens the avatar's menu, then the list one of its lines opens (the language's; the theme's, on
 * a phone), by a finger where there is one, and gives that list. Each has come in first: to click
 * on what still moves, Playwright scrolls the page, the pointer is off the line, the list closes. */
export async function avatarList(page: Page, line: RegExp) {
  const menus = page.getByRole("menu");
  await page.locator(".avatar-btn").click();
  await still(menus);
  const opens = menus.getByRole("menuitem", { name: line });
  await (isMobile(page) ? opens.tap() : opens.click());
  await expect(menus).toHaveCount(2);
  await still(menus.last());
  return menus.last();
}

/** Headers that let `page.request` write to the API as the signed-in user. */
export async function csrfHeaders(page: Page): Promise<Record<string, string>> {
  const session = await (await page.request.get("/api/v1/session")).json();
  return { "x-csrf-token": session.csrf_token };
}

/** Calls `/api/v1` as the signed-in user and fails the test on an error answer:
 * `const call = await apiCall(page); await call("post", "/projects", {...})`. */
export async function apiCall(page: Page) {
  return calls(page.request, await csrfHeaders(page));
}

const calls = (as: APIRequestContext, headers: Record<string, string>) => async (method: "get" | "post" | "put" | "delete", url: string, data?: unknown) => {
  const r = await as[method](`/api/v1${url}`, { headers, data });
  expect(r.ok(), `${method} ${url}: ${await r.text()}`).toBeTruthy();
  return r.status() === 204 ? null : r.json();
};

/** Somebody else, a member of `project`: their username, what they do through the API (`api`), and `remove`, once the
 *  project is gone. */
export async function colleague(page: Page, project: { id: number }, name: string, access_level = "developer") {
  const admin = await apiCall(page);
  const username = `${name}-${Date.now() % 100000}`;
  const password = `${username}-Pass-2026!`;
  const { id } = await admin("post", "/admin/users", { username, email: `${username}@example.com`, password });
  const as = await request.newContext({ baseURL: E2E_URL });
  const remove = async () => {
    await as.dispose();
    await admin("delete", `/admin/users/${id}`);
  };
  try {
    await admin("post", `/projects/${project.id}/members`, { username, access_level });
    const login = await as.post("/api/v1/auth/login", { data: { login: username, password } });
    expect(login.ok(), await login.text()).toBeTruthy();
    return { id: id as number, username, remove, api: calls(as, { "x-csrf-token": (await login.json()).session.csrf_token }) };
  } catch (e) {
    await remove();
    throw e;
  }
}

/** A project of its own (settings other specs must not see), with a first
 * commit on `main` pushed over git; `files` are its content. Delete it after.
 * A public one is the signed-in user's own: the suite's group is private.
 * `git` runs in the clone it was pushed from (`origin`), `commit` adds one there. */
export async function freshProject(page: Page, prefix: string, files: Record<string, string | Uint8Array>, opts: { visibility?: "public" } = {}) {
  const csrf = await csrfHeaders(page);
  const call = await apiCall(page);
  const group = await call("get", `/resolve?path=${SEED.group}`);
  const n = Date.now() % 1_000_000;
  const path = `${prefix}-${n}`;
  const where = opts.visibility ? { visibility: opts.visibility } : { namespace_id: group.id };
  const project = await call("post", "/projects", { ...where, name: `${prefix} ${n}`, path });
  // the commits API needs a branch to start from: the first commit goes over git
  const token = (await call("post", "/user/tokens", { name: `e2e-${path}`, scopes: ["write_repository"] })).token as string;
  const dir = mkdtempSync(join(tmpdir(), `forgust-e2e-${prefix}-`));
  const git = (...args: string[]) => execFileSync("git", args, { cwd: dir, stdio: "pipe" }).toString().trim();
  const commit = (message: string, files: Record<string, string | Uint8Array>) => {
    for (const [f, content] of Object.entries(files)) {
      mkdirSync(dirname(join(dir, f)), { recursive: true });
      writeFileSync(join(dir, f), content);
    }
    git("add", ".");
    git("commit", "-q", "-m", message);
    return git("rev-parse", "HEAD");
  };
  git("init", "-q", "-b", "main");
  git("config", "user.name", "E2E");
  git("config", "user.email", "e2e@example.com");
  commit("init", files);
  const url = new URL(project.http_url);
  url.username = ADMIN;
  url.password = token;
  git("remote", "add", "origin", url.toString());
  git("push", "-q", "origin", "main");
  // the page leaves first: what it still asks of the project would fail as the project goes
  // (a git command on a repository being removed), and count as the page's error
  const remove = async () => {
    await page.goto("about:blank");
    return page.request.delete(`/api/v1/projects/${project.id}`, { headers: csrf });
  };
  return { project, web: `/${project.full_path}`, api: call, git, commit, remove };
}

/** A fresh public key, as `ssh-keygen -t ed25519` writes it. */
export function sshKey(): string {
  const raw = Buffer.from(generateKeyPairSync("ed25519").publicKey.export({ format: "jwk" }).x!, "base64url");
  const part = (b: Buffer) => {
    const length = Buffer.alloc(4);
    length.writeUInt32BE(b.length);
    return Buffer.concat([length, b]);
  };
  return `ssh-ed25519 ${Buffer.concat([part(Buffer.from("ssh-ed25519")), part(raw)]).toString("base64")} e2e`;
}

/** What `docker login` opens of an image, to whoever signs in so, with nothing else: `pull`, `push`, `delete`. */
export async function granted(origin: string, image: string, user: string, password: string): Promise<string[]> {
  const auth = `Basic ${Buffer.from(`${user}:${password}`).toString("base64")}`;
  const r = await fetch(`${origin}/jwt/auth?service=container_registry&scope=repository:${image}:pull,push,delete`, { headers: { authorization: auth } });
  if (!r.ok) return [];
  const [, claims] = ((await r.json()) as { token: string }).token.split(".");
  return JSON.parse(Buffer.from(claims, "base64url").toString()).access[0]?.actions ?? [];
}
