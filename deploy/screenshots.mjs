// The README's screenshots, light and dark, from the seeded demo instance:
//   FORGUST_HOST=192.0.2.10 docker compose -f deploy/compose.demo.yml up -d --build
//   FORGUST_HOST=192.0.2.10 SEED_HISTORY=1 python3 deploy/seed.py
//   FORGUST_HOST=192.0.2.10 node deploy/screenshots.mjs [name]
// Writes .github/images/<name>-light.webp and <name>-dark.webp (all of them, or
// only the one named), lossless. Uses the web UI's Playwright (run `npm ci` in web/
// first) and libwebp's cwebp (`apt install webp`, `brew install webp`).
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const { chromium } = createRequire(join(root, "web/package.json"))("@playwright/test");

const host = process.env.FORGUST_HOST;
if (!host) throw new Error("set FORGUST_HOST to the address compose.demo.yml was started with");
const base = `http://${host}:8080`;
const password = process.env.SEED_PASSWORD ?? "forgust-demo-pass";
const out = join(root, ".github/images");
const only = process.argv[2];
try {
  execFileSync("cwebp", ["-version"], { stdio: "ignore" });
} catch {
  throw new Error("cwebp not found: install libwebp (`apt install webp`, `brew install webp`)");
}
// Playwright writes PNG only; cwebp turns each into a lossless WebP, about 40% of its size
const tmp = mkdtempSync(join(tmpdir(), "forgust-shots-"));
const P = "acme/shop";

const browser = await chromium.launch();
const contexts = {};
/** One signed-in context per user (null: signed out); each page picks its colour scheme. */
async function as(user) {
  if (!contexts[user]) {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1.5 });
    contexts[user] = ctx;
    if (user === null) return ctx;
    const r = await ctx.request.post(`${base}/api/v1/auth/login`, { data: { login: user, password } });
    if (!r.ok()) throw new Error(`sign-in as ${user}: ${r.status()} (is the instance seeded?)`);
  }
  return contexts[user];
}
async function api(path) {
  const r = await (await as("alice")).request.get(`${base}/api/v1${path}`);
  if (!r.ok()) throw new Error(`GET ${path}: ${r.status()}`);
  return r.json();
}
function need(value, what) {
  if (!value) throw new Error(`no ${what} in the demo: run deploy/seed.py first`);
  return value;
}

// the subjects, from what the seed made: looked up only for the shots that need them
const wanted = (...names) => !only || names.includes(only);
const project = await api(`/resolve?path=${encodeURIComponent(P)}`);
let mr, pipeline, job;
if (wanted("merge-request", "diff")) {
  const mrs = await api(`/projects/${project.id}/merge_requests?state=opened`);
  mr = need(mrs.find((m) => /discount/i.test(m.title)) ?? mrs[0], "open merge request");
}
if (wanted("pipeline", "job")) {
  // the main pipeline with the most jobs, once it has finished
  const mains = (await api(`/projects/${project.id}/pipelines`)).filter((p) => p.ref === "main");
  const details = await Promise.all(mains.map((p) => api(`/projects/${project.id}/pipelines/${p.iid}`)));
  pipeline = need(details.sort((a, b) => b.jobs.length - a.jobs.length)[0], "pipeline on main");
  for (let i = 0; ["running", "pending", "created"].includes(pipeline.status); i++) {
    if (i === 60) throw new Error(`pipeline #${pipeline.iid} still ${pipeline.status} after 10 minutes`);
    if (i === 0) console.log(`waiting for pipeline #${pipeline.iid} (${pipeline.status})…`);
    await new Promise((r) => setTimeout(r, 10_000));
    pipeline = await api(`/projects/${project.id}/pipelines/${pipeline.iid}`);
  }
  job = need(pipeline.jobs.find((j) => /^unit/.test(j.name)) ?? pipeline.jobs[0], "job");
}

let merged, image, pkg;
if (wanted("merged")) {
  // merged long enough ago to be in production, with a deployment after it
  const mrs = await api(`/projects/${project.id}/merge_requests?state=merged&per_page=100`);
  merged = need(mrs.find((m) => m.title === "Compute the total once"), "merged merge request with SEED_HISTORY=1");
}
if (wanted("registry-image")) image = need((await api(`/projects/${project.id}/registry`)).repositories[0], "container image");
if (wanted("package")) pkg = need((await api(`/projects/${project.id}/packages`))[0], "Python package");
const market = "acme/platform/marketplace";

const SHOTS = [
  // name, user (null: signed out), path (a function when it needs a subject above)
  ["login", null, "login"],
  ["dashboard", "alice", ""],
  ["group", "alice", "acme"],
  ["user", "alice", "bob"],
  ["code", "alice", P],
  ["file", "alice", `${P}/-/blob/main/shop/cart.py`],
  ["commits", "alice", `${P}/-/commits/main?view=list`],
  ["commits-tree", "alice", `${P}/-/commits/main?view=tree`],
  ["compare", "alice", `${P}/-/compare/v1.0.0...main`],
  ["smart-view", "alice", `${market}/-/smart_view`],
  ["merge-requests", "alice", `${P}/-/merge_requests`],
  ["merge-request", "alice", () => `${P}/-/merge_requests/${mr.iid}`],
  ["merged", "alice", () => `${P}/-/merge_requests/${merged.iid}`],
  ["diff", "alice", () => `${P}/-/merge_requests/${mr.iid}/diffs`],
  ["pipeline", "alice", () => `${P}/-/pipelines/${pipeline.iid}`],
  ["job", "alice", () => `${P}/-/jobs/${job.id}`],
  ["workflow-check", "alice", `${P}/-/pipelines/lint`],
  ["issues", "alice", `${P}/-/issues`],
  ["security", "alice", `${P}/-/security`],
  ["analytics", "alice", `${P}/-/analytics/ci?days=30`],
  ["releases", "alice", `${P}/-/releases`],
  ["registry", "alice", `${P}/-/container_registry`],
  ["registry-image", "alice", () => `${P}/-/container_registry/${image.id}`],
  ["package", "alice", () => `${P}/-/python_packages/${pkg.id}`],
  ["environments", "alice", `${P}/-/environments`],
  ["settings", "alice", `${P}/-/settings`],
  ["machine-access", "alice", `${P}/-/settings/machine_access?give=pull_packages`],
  ["profile-security", "alice", "profile/security"],
  ["admin", "root", "admin"],
  ["admin-users", "root", "admin/users"],
  ["admin-runners", "root", "admin/runners"],
  ["admin-storage", "root", "admin/storage"],
  ["admin-health", "root", "admin/health"],
];

for (const [name, user, at] of SHOTS) {
  if (only && only !== name) continue;
  const path = typeof at === "function" ? at() : at;
  const ctx = await as(user);
  await Promise.all(
    ["light", "dark"].map(async (scheme) => {
      const page = await ctx.newPage();
      await page.emulateMedia({ colorScheme: scheme });
      await page.goto(`${base}/${path}`);
      await page.waitForLoadState("networkidle");
      await page.evaluate(() => document.fonts.ready);
      const png = join(tmp, `${name}-${scheme}.png`);
      await page.screenshot({ path: png, animations: "disabled" });
      await page.close();
      execFileSync("cwebp", ["-quiet", "-lossless", "-z", "9", "-mt", png, "-o", join(out, `${name}-${scheme}.webp`)]);
      console.log(`wrote .github/images/${name}-${scheme}.webp from /${path}`);
    }),
  );
}
await browser.close();
rmSync(tmp, { recursive: true });
