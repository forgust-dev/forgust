import { AlertTriangle, Archive, Ban, Bell, Check, ChevronDown, CircleCheck, CircleX, Clock, Code2, Copy, GitBranch, GitMerge, HardDrive, KeyRound, LayoutDashboard, Loader2, MessageSquare, Milestone, Pencil, Plus, Shield, ShieldAlert, Star, Tag, Trash2, UserRound, type LucideIcon } from "lucide-react";
import { useState } from "react";
import { Choice, CreateForm } from "../components/Create";
import { Avatar, Badge, Card, Commands, CopyCommand, CopyIcon, CopyLabel, Field, FieldGroup, ListHead, Lost, Section, Stat, StateBadge, WaysBack, type Copied, type Tone } from "../components/ui";
import { DoneMark, EmptyRow, ListSection, SaveRow, SettingSwitch, useSaved } from "../components/settings";
import { FormActions, Steps, useJustAdded } from "../components/FormDialog";
import { StateMark, StateOf, issueLook, mrLook } from "../components/states";
import { DetailHead } from "../components/DetailHead";
import { DockerIcon, RustIcon } from "../components/brands";
import { LabelChip, LabelLine } from "../components/labels";
import { Boxes, Choices, Combobox, Menu, RowActions, Segmented, Select, Suggest } from "../components/controls";
import { TagChips } from "../components/registry";
import { DecideCard, Ring } from "../components/decide";
import { PathStep } from "../components/path";
import { Visibility, VisibilityBadge } from "../components/visibility";
import { ProjectRow } from "./Dashboard";
import { Lasted, StatusBadge, StatusIcon } from "./project/ci/Status";
import { TimeStrip, type Part } from "./project/ci/TimeStrip";
import { JobsClock } from "./project/ci/Timeline";
import { DecisionRow } from "./project/decisions";
import { useChangeRows } from "./project/changes";
import { EnvLine, Way } from "./project/ci/Environments";
import { LastWeeks } from "./project/ci/LastWeeks";
import { ColumnChart, Distribution, LineChart, Timeline, percent, span } from "../components/charts";
import * as charts from "../components/charts";
import { ActivityCard, CodeGlance, InstallCard } from "./project/Overview";
import { BlockFaces, BlockName, ChipName } from "./project/blockMark";
import { BrokenBand, BrokenCard, type Broken } from "./project/broken";
import { PartCard, namer, shownParts, type BlocksNow } from "./project/parts";
import { FolderCard } from "./project/folderBlock";
import { Ask, MapCard } from "./project/MrSmartCard";
import { SmartLine, StillRead } from "./project/MrSmartLine";
import { PushedLine } from "./project/MrStack";
import { MrSays } from "./project/MrSmartMap";
import { readSmart } from "./project/mrSmart";
import { Flow, Fold, type FlowProps, type OnMap } from "./project/commits/Flow";
import { CardBody } from "./project/commits/OpenCard";
import { ReachLine, ReachSaid } from "./project/reach";
import { Waits } from "./project/turns";
import type { Commit, Coming, Line } from "./project/commits/rows";
import { ApiError, bytes, type S } from "../api/client";

const LABELS: S["Label"][] = (
  [
    ["bug", "#d1242f"],
    ["feature", "#1a7f37"],
    ["documentation", "#0969da"],
    ["priority::high", "#cf4a10"],
    ["Category: application security testing", "#6b7280"],
    ["backend", "#6b7280"],
    ["group::composition analysis", "#6b7280"],
    ["good first issue", "#8250df"],
    ["needs a design", "#bf3989"],
    ["workflow::ready for development", "#6b7280"],
  ] as const
).map(([name, color], id) => ({ id, name, color, description: "" }));

/** Two projects of a list, as any answer that lists projects has them. */
const PROJECTS = [
  { id: 1, name: "Shop", full_path: "acme/platform/shop", description: "Cart, pricing, checkout.", visibility: "internal", star_count: 12, archived: false, last_activity_at: "2026-12-20T10:00:00Z" },
  { id: 2, name: "Handbook", full_path: "acme/handbook", description: "", visibility: "public", star_count: 0, archived: true, last_activity_at: "2026-11-02T10:00:00Z" },
];

/** The Install card's commands: one verified by the project's own address, one by the address
 *  it was imported from, one its Maintainers vouch for that the registry does not verify. */
const INSTALL_TOOL: S["InstallLine"] = {
  ecosystem: "cargo",
  name: "shop-cli",
  usage: "command",
  command: "cargo install shop-cli",
  registry: "crates.io",
  url: "#ui",
  version: "1.4.2",
  verified: true,
  addresses: [],
  via: "project",
  address: null,
  added: false,
  read: true,
};
const INSTALL_WIDGET: S["InstallLine"] = {
  ecosystem: "npm",
  name: "@acme/shop",
  usage: "library",
  command: "npm install @acme/shop",
  registry: "npm",
  url: "#ui",
  version: "2.0.0",
  verified: true,
  addresses: [],
  via: "import",
  address: "github.com/acme/shop",
  added: false,
  read: true,
};
const INSTALL_VOUCHED: S["InstallLine"] = {
  ...INSTALL_TOOL,
  name: "shop-util",
  usage: "library",
  command: "cargo add shop-util",
  version: "0.9.0",
  verified: false,
  reason: "no_address",
  via: null,
  added: true,
  read: false,
};

/** What its Maintainers see of a command its registry does not verify, hidden until they show it:
 *  PyPI names no address. */
const INSTALL_UNVERIFIED: S["InstallLine"] = {
  ...INSTALL_TOOL,
  ecosystem: "pypi",
  name: "shop",
  usage: "library",
  command: "uv add shop",
  registry: "PyPI",
  version: "0.3.0",
  verified: false,
  reason: "no_address",
  via: null,
};

/** And of one never shown: deprecated on npm. */
const INSTALL_UNCONFIRMED: S["InstallUnconfirmed"] = {
  ecosystem: "npm",
  name: "shop-legacy",
  usage: "library",
  command: "npm install shop-legacy",
  registry: "npm",
  url: "#ui",
  reason: "deprecated",
  message: "use @acme/shop",
  addresses: [],
  added: false,
  read: true,
};

/** A monorepo's packages, each confirmed by the address the project was imported from (in the
 *  tip beside each registry), the card folded after three. */
const INSTALL_PACKAGES: S["InstallLine"][] = ["shop", "cart", "checkout", "payments", "search"].map((n) => ({
  ...INSTALL_WIDGET,
  name: `@acme/${n}`,
  command: `npm install @acme/${n}`,
}));

/** A made-up shop's blocks, for the Smart View's. */
const block = (id: string, name: string, kind: S["MapKind"], people: string[], more: Partial<S["MapBlock"]> = {}): S["MapBlock"] => ({
  id,
  name,
  kind,
  files: 12,
  configured: false,
  jobs: [],
  languages: [],
  manifests: [],
  owners: [],
  people: people.map((p) => ({ name: p, username: p.split(" ")[0].toLowerCase(), commits: 3, last: "2026-11-23T00:00:00Z" })),
  reviewers: [],
  roots: [{ path: id, dir: true }],
  ...more,
});
const SHOP_API = block("api", "Shop API", "rust", ["Bob Nguyen", "Alice Martin"], { role: "api" });
const SHOP_WEB = block("web", "Storefront", "node", ["Carol Diaz"], { role: "web", languages: [{ name: "TypeScript", files: 12 }] });
const SHOP_WORKER = block("worker", "Order worker", "go", ["Dave Okafor"], { description: "Takes the orders off the queue and sends their mail" });
const SHOP_MAIL = block("mail", "mail", "service", [], { role: "mail" });
const SHOP_DB = block("db", "db", "service", [], { image: "postgres:17" });
/** Two of them broken: one by its tests, whoever looks is not who knows it; one by a job that tells
 *  of no test. */
const SHOP_BROKEN: Broken[] = [
  { block: SHOP_WORKER, job: "worker-test", job_id: 1, pipeline_iid: 26, at: "2026-11-23T00:00:00Z", tests: 1, first: ["TestRetryBackoff"], ask: { id: 2, username: "dave", name: "Dave Okafor" } },
  { block: SHOP_WEB, job: "web-build", job_id: 2, pipeline_iid: 26, at: "2026-11-23T00:00:00Z", tests: 0, first: [], ask: null },
];
/** The shop's main parts, the biggest first, and what goes on in them: the worker broken, a change
 *  that may break the storefront, another that changes the API. */
const SHOP_PARTS: S["MapParts"] = {
  says: "biggest",
  parts: [
    { id: "api", blocks: ["api"], language: "Rust" },
    { id: "web", blocks: ["web"], language: "TypeScript" },
    { id: "worker", blocks: ["worker"], language: "Go" },
  ],
  smaller: 0,
  not_counted: false,
  needs: [{ from: "web", to: "api", kind: "uses", via: "web/package.json" }],
  runs_with: [{ id: "db", blocks: ["db"], name: "PostgreSQL", what: "Database" }],
  deployed_with: [],
};
const SHOP_PART_BLOCKS = [SHOP_API, SHOP_WEB, SHOP_WORKER, SHOP_DB];
const SHOP_MRS = [
  { iid: 14, title: "Pay in three times", author_username: "alice" },
  { iid: 15, title: "Faster carts", author_username: "bob" },
] as S["MrListItem"][];
const SHOP_NOW: BlocksNow = {
  broken: new Map([["worker", SHOP_BROKEN[0]]]),
  risks: new Map([["web", [SHOP_MRS[0]]]]),
  changing: new Map([["api", [SHOP_MRS[1]]]]),
  open: SHOP_MRS,
};
/** The shop's root, as the Overview's code card lists it. */
const SHOP_TREE: S["TreeResponse"] = {
  commit: "4f2a9c1",
  path: "",
  last_commit: null,
  entries: [
    { id: "1", kind: "tree", name: "api", path: "api" },
    { id: "2", kind: "tree", name: "web", path: "web" },
    { id: "3", kind: "tree", name: "worker", path: "worker" },
    { id: "4", kind: "blob", name: "compose.yml", path: "compose.yml" },
    { id: "5", kind: "blob", name: "README.md", path: "README.md" },
  ],
};

/** The Overview's code card with its switch, on the shop's main parts first. */
function CodeCardDemo() {
  const [shows, setShows] = useState<"files" | "parts">("parts");
  return <CodeGlance web="#ui" gitRef="main" tree={SHOP_TREE} commits={1284} parts={{ told: SHOP_PARTS, blocks: SHOP_PART_BLOCKS, now: SHOP_NOW, waiting: false }} shows={shows} onShow={setShows} me="dave" />;
}
/** A merge request that takes a route away, drops a table, and ties a block to another one. */
const MR_SMART = readSmart(
  { state: "opened", approvals: [], reviewers: [] },
  {
    commit: "",
    blocks: [SHOP_API, SHOP_WORKER].map((b) => ({ block: b, files: 2 })),
    unassigned: 0,
    suggested_reviewers: [],
    readers: [{ block: SHOP_WEB, suggested_reviewers: [] }],
    others: [SHOP_MAIL],
    changes: {
      blocks_added: [],
      blocks_changed: [],
      blocks_removed: [],
      blocks_renamed: [],
      links_added: [{ from: "worker", to: "mail", kind: "connects", via: "compose.yml", inferred: false }],
      links_removed: [],
      contracts: [{ path: "api/openapi.yaml", kind: "openapi", how: "changed", readers: ["web"], removed: [{ kind: "operation", name: "GET /carts/{id}" }], added: [{ kind: "operation", name: "POST /refunds" }], more_removed: 0, more_added: 0 }],
      migrations: [{ path: "api/migrations", how: "changed", readers: ["api"], done: [{ what: "drop_table", name: "carts", takes_away: true }], more: 0, unread: 0, added: [], edited: [], removed: [], more_edited: 0, more_removed: 0 }],
    },
  },
);

/** The shop's branch on a Tuesday of December, and what is coming into it: every case its commits draw. */
const FLOW = (() => {
  const on = (days: number, h: number, m: number) => new Date(2026, 11, 22 - days, h, m).getTime();
  const iso = (at: number) => new Date(at).toISOString();
  const names: Record<string, string> = { alice: "Alice Martin", bob: "Bob Nguyen", carol: "Carol Diaz", dave: "Dave Okafor", renovate: "Renovate" };
  const commit = (id: string, subject: string, by: string, at: number, more: Partial<Commit> = {}): Commit => {
    const who = { name: names[by], username: by, email: `${by}@example.com`, time: at / 1000 };
    return { id: id.padEnd(40, "0"), subject, author: who, committer: who, parents: [], breaking: /^\w+!:/.test(subject), ...more };
  };
  // what came, the newest first: each with its merge request, but for one that was pushed
  const merged = [
    { iid: 37, sha: ["5d0c91e2"], title: "fix: the total on a phone", by: "carol", at: on(0, 15, 21), from: "phone-total" },
    { iid: 31, sha: ["b83fa706"], title: "fix: refunds of half a cent", by: "alice", at: on(0, 14, 52), from: "half-a-cent", squashed: 12 },
    { iid: 30, sha: ["e19c4d57", "7c1e04ab", "f5a8f310"], title: "feat!: refunds by the API", by: "bob", at: on(0, 14, 20), from: "refunds" },
    { sha: ["c2f0c6a1"], title: "docs: how to ask for a refund", by: "dave", at: on(0, 11, 5) },
    { iid: 29, sha: ["00e687a3"], title: "chore(deps): bump vite to 8.1", by: "renovate", at: on(0, 9, 12), from: "renovate/vite" },
    { iid: 28, sha: ["13875b9a"], title: "chore(deps): bump axum to 0.9", by: "renovate", at: on(0, 9, 10), from: "renovate/axum" },
    { iid: 27, sha: ["f6f9ba4d"], title: "feat: gift cards", by: "carol", at: on(1, 17, 40), from: "gift-cards", brought: 3 },
    { iid: 26, sha: ["2ec41cea"], title: "chore: release 1.4.0", by: "carol", at: on(1, 10, 0), from: "release" },
    { iid: 25, sha: ["36615159"], title: "fix: a cart kept for a month", by: "bob", at: on(4, 16, 30), from: "kept-cart" },
    { iid: 24, sha: ["6a3bf4c2"], title: "feat!: prices with their taxes", by: "alice", at: on(4, 11, 2), from: "taxes" },
    { iid: 23, sha: ["e4e19b68"], title: "perf: the catalog is read once", by: "bob", at: on(4, 9, 48), from: "catalog" },
  ];
  const commits = merged.flatMap(({ iid, sha, title, by, at, brought }, i) =>
    sha.map((id, k) => commit(id, k ? ["refunds: tests", "refunds: a route"][k - 1] : title, by, at, { merge_request: iid, brought, in_production: i > 6, unseen: i < 6 })),
  );
  const [head, , broke] = commits;
  const env = (id: number, name: string, commit: string, at: number) => ({ id, name, tier: name, commit, deployed_at: iso(at) });
  const release = commits[9];
  const live = env(1, "production", release.id, on(1, 10, 20));
  const line: Line = {
    head: head.id,
    branch: true,
    commits,
    merged: new Map(merged.flatMap(({ iid, title, by, at, from, squashed }) => (iid ? [[iid, { iid, title, author_name: names[by], author_username: by, breaking: /^\w+!:/.test(title), merged_at: iso(at), source_branch: from!, update: from!.startsWith("renovate/"), commits_count: squashed }]] : []))),
    released: new Map([[release.id, [{ commit: release.id, tag: "v1.4.0", name: "1.4.0", released_at: iso(on(1, 10, 5)) }]]]),
    environments: [live, env(2, "staging", head.id, on(0, 15, 24))],
    ahead: { environment: live, since: release.id, commits: 9, breaking: 1 },
    whole: false,
  };
  // what is coming
  const coming = (iid: number, title: string, by: string, source_branch: string, own: [id: string, subject: string, at: number][], left: string | undefined, status: Partial<S["MergeStatus"]>, more: Partial<Coming> = {}): Coming => ({
    iid,
    title,
    source_branch,
    target_branch: "main",
    author_username: by,
    author_name: names[by],
    draft: false,
    breaking: /^\w+!:/.test(title),
    approvals: 0,
    behind: 2,
    created_at: iso(own.at(-1)![2]),
    updated_at: iso(own[0][2]),
    base: left?.padEnd(40, "0"),
    base_at: iso(on(9, 9, 0)),
    commits: own.map(([id, subject, at]) => commit(id, subject, by, at)),
    status: { approval_rules: [], blockers: [], reasons: [], reviews_awaited: 0, can_leave_train: false, can_merge: true, conflicts: [], fast_forward: false, merge_trains_enabled: false, pipeline_required: true, pipeline_status: "success", pipelines: [], unresolved_threads: 0, user_can_merge: true, ...status },
    ...more,
  });
  const waits: Partial<S["MergeStatus"]> = { can_merge: false, blockers: ["merge !35 first: a stack merges from the bottom up"], reasons: [{ kind: "after", iid: 35 }] };
  const mrs = [
    coming(35, "feat!: a mail for each order", "dave", "order-mail", [["a1c4e7f0", "feat!: a mail for each order", on(0, 10, 15)]], "13875b9a", {}),
    coming(36, "Say thanks in the mail", "dave", "thanks", [["b2d5f8a1", "Say thanks in the mail", on(0, 13, 5)]], undefined, waits, { on: 35 }),
    coming(32, "Show what is left in stock", "bob", "stock-left", [["c3e6a9b2", "Show what is left in stock", on(0, 12, 40)]], "f6f9ba4d", {}),
    coming(33, "Show when it arrives", "carol", "arrives", [["d4f7bac3", "Show when it arrives", on(0, 14, 5)], ["e5a8cbd4", "The days it takes, by carrier", on(1, 16, 0)]], "2ec41cea", { unresolved_threads: 1 }),
    coming(34, "Wrap it as a gift", "alice", "gift-wrap", [["f6b9dce5", "A ribbon, too", on(1, 11, 30)]], undefined, { can_merge: false, reasons: [{ kind: "draft" }] }, { draft: true }),
  ];
  const branch = { name: "dark-mail", commits: [commit("a7caedf6", "Try the mail in the dark", "alice", on(0, 15, 2))], base: broke.id, base_at: iso(on(0, 14, 20)) };
  const ran = (c: Commit, status: string, pipeline_iid: number): [string, S["CommitStatus"]] => [c.id, { sha: c.id, status, pipeline_iid, pipelines: [], on_ref: { status, pipeline_iid } }];
  const its = (...blocks: S["MapBlock"][]) => blocks.map((block, i) => ({ block, files: 9 - i }));
  const onMap = (c: Commit, blocks: S["MrBlock"][], ...changes: S["GraphMapChange"][]): [string, OnMap] => [c.id, { blocks, changes }];
  // the refunds brought the worker, which the API then needs
  const worker = {
    commit: broke.id,
    chapter: broke.id,
    names: { [SHOP_API.id]: SHOP_API.name, [SHOP_WORKER.id]: SHOP_WORKER.name },
    changes: {
      blocks_added: [{ id: SHOP_WORKER.id, name: SHOP_WORKER.name, kind: SHOP_WORKER.kind, role: SHOP_WORKER.role }],
      blocks_removed: [],
      blocks_renamed: [],
      kinds_changed: [],
      links_added: [{ from: SHOP_API.id, to: SHOP_WORKER.id, kind: "calls" as const, inferred: false, via: "" }],
      links_removed: [],
    },
  };
  const own = (n: number, by: string, at: number, subjects: string[]) => subjects.map((subject, i) => ({ ...commit(`${n}${i.toString(16)}b4bab6`, subject, by, at - i * 60_000), body: "" }));
  return {
    web: "#ui",
    branch: "main",
    now: on(0, 15, 30),
    line,
    open: { head: head.id, total: 8, merge_requests: mrs, branches: [branch] },
    conflicts: [{ iids: [32, 33], files: ["web/src/Cart.tsx"] }],
    statuses: new Map([ran(head, "running", 62), ran(commits[1], "success", 61), ran(broke, "failed", 60), ran(commits[5], "success", 58), ran(commits[8], "success", 57)]),
    blocks: new Map([
      onMap(head, its(SHOP_WEB)),
      onMap(commits[1], its(SHOP_API)),
      onMap(broke, its(SHOP_API, SHOP_WORKER), worker),
      onMap(commits[5], its(SHOP_API)),
      onMap(commits[8], its(SHOP_WEB, SHOP_API, SHOP_DB)),
    ]),
    mrBlocks: new Map([[35, its(SHOP_WORKER, SHOP_API)], [36, its(SHOP_WORKER)], [32, its(SHOP_WEB)], [33, its(SHOP_WEB, SHOP_API)], [34, its(SHOP_WEB)]]),
    seen: { at: on(0, 9, 45) },
    // squashed, those the branch does not have; and what a merge brought
    brought: new Map([
      [commits[1].id, own(1, "alice", on(0, 14, 40), ["As Bob says", "A test for each country", "Half a cent, both ways", "Round once", "Undo the last one", "Keep the cents apart", "A table of cases", "What a refund adds up to", "Fix the build", "Try with Decimal", "A failing test", "Start"])],
      [commits[8].id, own(2, "carol", on(2, 10, 3), ["gift cards: the mail", "gift cards: a balance", "gift cards: the code"])],
    ]),
  } satisfies Partial<FlowProps>;
})();

/** What production runs while the line above waits to be deployed there, the test site, where it failed, and a review app. */
const SHOP_ENVS = (() => {
  const at = (days: number, hour = 10) => new Date(new Date().setHours(hour, 20, 0, 0) - days * 86_400_000).toISOString();
  /** A tag starts with a v, here. */
  const from = (ref: string) => ({ ref, tag: ref.startsWith("v"), version: ref.startsWith("v") ? ref : null });
  const ran = (iid: number, ref: string, sha: string, status: string, when: string): S["Deployed"] => ({ id: iid, iid, environment_id: 0, ...from(ref), sha: sha.padEnd(40, "0"), status, username: "carol", created_at: when, finished_at: when });
  const env = (id: number, name: string, its: Partial<S["EnvironmentRow"]>): S["EnvironmentRow"] => ({
    id,
    project_id: 1,
    name,
    slug: name,
    tier: name,
    state: "available",
    external_url: `https://${name}.shop.example.com`,
    created_at: at(50),
    updated_at: at(50),
    to_start: false,
    can_stop: true,
    review_app: false,
    ...its,
  });
  const production = env(1, "production", {
    live: ran(19, "v1.4.0", "2ec41cea", "success", at(9)),
    last_deployment: ran(23, "main", "5d0c91e2", "blocked", at(8)),
    to_start: true,
    behind: { commits: 9, breaking: 1 },
    next: { can_start: true, commits: 9, behind: 0, breaking: 1, already: { id: 2, name: "staging", since: at(8) } },
  });
  const staging = env(2, "staging", {
    live: ran(22, "main", "5d0c91e2", "success", at(8)),
    last_deployment: ran(24, "main", "00e687a3", "failed", at(0, 1)),
    behind: { commits: 6, breaking: 0 },
    next: { can_start: false, commits: 6, behind: 0, breaking: 0 },
  });
  const review = env(3, "review/gift-cards", {
    tier: "development",
    review_app: true,
    live: ran(4, "gift-cards", "77ab01d9", "success", at(1)),
    last_deployment: ran(4, "gift-cards", "77ab01d9", "success", at(1)),
    merge_request: { iid: 27, title: "Gift cards at the checkout", state: "opened", author: { id: 3, name: "Carol Diaz", username: "carol" } },
    auto_stop_at: at(-3),
  });
  const lately = (environment_id: number, iid: number, ref: string, sha: string, when: string, success = true): S["RecentDeployment"] => ({ environment_id, iid, ...from(ref), sha, success, at: when });
  const recent = [
    lately(1, 14, "v1.3.0", "a1", at(20)),
    lately(1, 19, "v1.4.0", "a2", at(9)),
    lately(2, 13, "v1.3.0", "a1", at(20)),
    // three times the same day
    lately(2, 15, "main", "31fa0c8d", at(12, 7)),
    lately(2, 16, "main", "9c02be57", at(12, 11)),
    lately(2, 17, "main", "b84f02c7", at(12, 16)),
    lately(2, 18, "v1.4.0", "a2", at(10)),
    lately(2, 20, "main", "c40de9b1", at(9), false),
    lately(2, 22, "main", "5d0c91e2", at(8)),
    lately(2, 24, "main", "00e687a3", at(0, 1), false),
  ];
  return { production, staging, review, recent };
})();

/** The way to production and what ran there lately, a review app, then the card of what waits: a step ahead, then a step back. */
function DeployDemo() {
  const changeRows = useChangeRows("#ui");
  const carol: S["Person"] = { name: "Carol Diaz", username: "carol", email: "carol@example.com", time: Date.now() / 1000 - 7200 };
  const change = (merge_request: number, title: string) => ({ merge_request, title, commit: `${merge_request}`.padEnd(40, "0"), breaking: /^\w+!:/.test(title) });
  const ahead = { commits: 9, behind: 0, total: 7, breaking: 1, changes: [change(30, "feat!: refunds by the API"), change(27, "feat: gift cards"), change(37, "fix: the total on a phone"), change(31, "fix: refunds of half a cent")], updates: [29, 28] };
  const back = { commits: 0, behind: 3, total: 3, breaking: 1, changes: [change(24, "feat!: prices with their taxes"), change(25, "fix: a cart kept for a month"), change(23, "perf: the catalog is read once")], updates: [] };
  const start = (
    <button type="button" className="btn run">
      Deploy
    </button>
  );
  return (
    <div className="ui-kit-rows">
      <Way
        web="#ui"
        main="main"
        last={{ id: "00e687a3".padEnd(40, "0"), subject: "Merge branch 'half-a-cent' into 'main'", body: "", parents: [], author: carol, committer: carol }}
        stops={[[SHOP_ENVS.staging], [SHOP_ENVS.production]]}
        onDeploy={() => Promise.resolve()}
      />
      <LastWeeks web="#ui" envs={[SHOP_ENVS.production, SHOP_ENVS.staging]} recent={SHOP_ENVS.recent} />
      <div className="list rows">
        <EnvLine web="#ui" main="main" e={SHOP_ENVS.review} onStop={() => {}} />
      </div>
      <DecideCard label="Example: a step ahead" eyebrow="Waiting for you" title="Deploy 5d0c91e2 to production" sub="deploy is a manual job, it runs when someone starts it." actions={start} rowsTitle="What it brings: 9 commits, 1 breaking" {...changeRows(ahead, "v1.4.0", "main")} />
      <DecideCard label="Example: a step back" eyebrow="Waiting for you" title="Deploy v1.3.0 to production" sub="rollback is a manual job, it runs when someone starts it." actions={start} rowsTitle="Goes back 3 commits: what it takes away" {...changeRows(back, "v1.4.0", "v1.3.0")} />
    </div>
  );
}

/** How far three changes of the shop got: on its way, in production, then taken back from there. */
const REACHED = ((): S["GraphReach"][] => {
  const place = (tier: string, since?: string, not?: Partial<S["ReachEnvironment"]>): S["ReachEnvironment"] => ({ id: ["production", "staging", "testing"].indexOf(tier), name: tier, tier, here: !!since, since, ...not });
  const change = (sha: string, at: string, ...environments: S["ReachEnvironment"][]): S["GraphReach"] => ({ branch: "main", commit: sha.padEnd(40, "0"), at, releases: true, environments });
  return [
    change("00e687a3", "2026-12-22T09:02:00Z", place("production", undefined, { next: "to_start" }), { ...place("production"), id: 3, name: "production-eu" }, place("staging", "2026-12-22T09:20:00Z")),
    {
      ...change("2ec41cea", "2026-12-21T09:40:00Z", place("production", "2026-12-21T10:20:00Z"), place("staging", "2026-12-21T09:52:00Z"), place("testing", "2026-12-21T09:44:00Z")),
      release: { tag: "v1.4.0", name: "Shop 1.4", released_at: "2026-12-21T10:05:00Z" },
    },
    change("b41d07ce", "2026-12-19T14:05:00Z", place("production", undefined, { until: "2026-12-20T16:31:00Z" }), place("staging", "2026-12-19T14:21:00Z")),
  ];
})();

/** Each in the card of its merge request, and in the sentence its commit and its issue have. */
function ReachDemo() {
  return (
    <div className="ui-kit-reach">
      {REACHED.map((r) => (
        <div key={r.commit}>
          <section className="mr-card">
            <h2 className="mr-card-title">Merged</h2>
            <ReachLine web="#ui" reach={r} into={r} />
          </section>
          <ReachSaid web="#ui" reach={r} />
        </div>
      ))}
    </div>
  );
}

/** What a merge request may wait for: a pill for a state among others, grey words for what is only not done yet. */
const TURNS: S["Turn"][] = [
  { step: "ready" as const },
  { step: "ready" as const, whose: [{ id: 2, username: "bob", name: "Bob Nguyen" }] },
  { step: "changes" as const, people: [{ id: 2, username: "bob", name: "Bob Nguyen" }] },
  { step: "conflicts" as const },
  { step: "failed" as const },
  { step: "running" as const },
  { step: "draft" as const },
  { step: "review" as const, whose: [{ id: 3, username: "carol", name: "Carol Diaz" }] },
  { step: "reviewer" as const },
  { step: "after" as const, after: 5 },
].map((t) => ({ yours: false, whose: [], people: [], count: 1, auto: false, ...t }));

/** What is left before a merge request merges, before an issue is in production; then the lists' own words, a discussion
 *  that is over, and where what is new starts. */
function StepsDemo() {
  const edit = (
    <button type="button" className="link-btn small">
      <Pencil size={13} aria-hidden /> Edit
    </button>
  );
  return (
    <div className="ui-kit-rows">
      <div className="ui-kit-reach">
        <section className="mr-card ready-card path-card">
          <div className="readiness-head">
            <Ring done={2} total={4} title="2 of 4 checks pass" />
            <div className="grow">
              <h2 className="mr-card-title">Waiting for your review</h2>
              <p className="readiness-sub">2 steps left before the merge</p>
            </div>
          </div>
          <ol className="path">
            <PathStep st="done" name="Pipeline #62 passed" />
            <PathStep st="bad" name="Conflicts with main" fold={{ says: "2 files", of: <span className="small">web/src/Cart.tsx, web/src/Stock.tsx</span> }} />
            <PathStep st="now" current name="Review" fold={{ says: "0/1", name: "Reviewers", of: <span className="small">Bob was asked 2 hours ago</span> }}>
              <div className="path-acts">
                <button type="button" className="btn run">
                  Review the changes
                </button>
                <button type="button" className="btn">
                  Approve
                </button>
              </div>
            </PathStep>
            <PathStep st="todo" name="Merge into main" />
          </ol>
        </section>
        <section className="mr-card path-card">
          <h2 className="mr-card-title">In progress</h2>
          <p className="path-sub">Opened by alice 2 days ago</p>
          <ol className="path">
            <PathStep
              st="done"
              name={
                <span className="path-who">
                  <Avatar name="Carol Diaz" username="carol" />
                  <span>Carol Diaz is on it</span>
                </span>
              }
              aside={edit}
            />
            <PathStep st="now" current name="No merge request yet">
              <div className="path-acts">
                <button type="button" className="btn small">
                  <GitBranch size={13} aria-hidden /> Create a branch
                </button>
              </div>
            </PathStep>
            <PathStep st="run" name="staging" aside={<span className="reach-when tone-info">deploying</span>} />
            <PathStep st="todo" name="production" aside={<span className="reach-when">not yet</span>} />
          </ol>
        </section>
      </div>
      <div className="ui-kit-row">
        {TURNS.map((turn, n) => (
          <Waits key={n} turn={turn} />
        ))}
      </div>
      <div>
        <button type="button" className="thread-line" aria-expanded={false}>
          <Check size={14} className="ic-ok" aria-hidden />
          <Avatar name="Bob Nguyen" username="bob" />
          <span className="ellipsis grow">Should a code that expired say so?</span>
          <span className="mono faint thread-at">cart.py:42</span>
          <span className="thread-count">
            <MessageSquare size={13} aria-hidden /> 3
          </span>
          <ChevronDown size={14} aria-hidden />
        </button>
        <div className="tl-new">2 updates since your last visit</div>
      </div>
    </div>
  );
}

/** What came lately, beside a release branch that went on by itself. */
const BESIDE: Line = {
  ...FLOW.line,
  commits: FLOW.line.commits.slice(0, 5).map((c) => ({ ...c, in_production: null, unseen: null })),
  environments: [],
  ahead: null,
  foot: "split",
  against: { commit: "9d2b61f4".padEnd(40, "0"), branch: true, commits: 5, breaking: 1, behind: 2, base: FLOW.line.commits[5].id, base_at: FLOW.line.merged.get(29)!.merged_at },
};

/** That branch, in the tree, in the list, then compared with another one. */
function CommitsDemo() {
  const [unfolded, setUnfolded] = useState<ReadonlySet<string>>(new Set(FLOW.brought.keys()));
  const props: Omit<FlowProps, "tree"> = {
    ...FLOW,
    unfolded,
    onFold: ({ key }) => setUnfolded((had) => (had.has(key) ? new Set([...had].filter((k) => k !== key)) : new Set([...had, key]))),
    card: (m, closing) => (
      <Fold closing={closing}>
        <CardBody m={m} branch="main" to="#ui" status={m.status ?? undefined} about="How its description starts: what it changes, and for whom." changes={{ additions: 214, deletions: 38, summary: [["web/src/Cart.tsx", 120, 30], ["web/src/Stock.tsx", 88, 0], ["web/src/styles.css", 6, 8]].map(([path, additions, deletions]) => ({ old_path: path, new_path: path, additions, deletions })) as S["Diff"]["summary"] }}>
          <button type="button" className="btn">
            Merge
          </button>
        </CardBody>
      </Fold>
    ),
    older: (
      <button type="button" className="btn small">
        Older
      </button>
    ),
  };
  return (
    <div className="ui-kit-rows">
      <Flow {...props} tree />
      <Flow {...props} tree={false} />
      <Flow {...props} tree={false} line={BESIDE} seen={undefined} older={undefined} compared={{ name: "release/1.4", swap: "#ui" }} />
    </div>
  );
}

/** something copied, as its button shows it: idle, copied, refused */
const COPY_STATES: Copied[] = [null, "copied", "failed"];

/** Each tone, what it says, and its usual icon. */
const TONES: [Tone, string, LucideIcon][] = [
  ["ok", "It is fine", CircleCheck],
  ["danger", "It broke", CircleX],
  ["warn", "It waits", Clock],
  ["info", "It runs", Loader2],
  ["merged", "Merged", GitMerge],
  ["neutral", "Nothing to say", Ban],
];
const CI = ["success", "failed", "running", "pending", "scheduled", "manual", "canceled", "skipped", "created"];
const SEVERITIES = ["critical", "high", "medium", "low", "info"];
const cap = (s: string) => s[0].toUpperCase() + s.slice(1);

/** A job that started a moment before the page. */
const RUNNING = { status: "running", started_at: new Date(Date.now() - 83_000).toISOString() };

/** The UI convention on one page (`/-/ui`, linked from nowhere): every family, each in its one
 *  shape, to reuse rather than draw again. One shape per family, one color per meaning. */
export function UiKit() {
  return (
    <div className="page stack ui-kit">
      <ListHead title="UI convention" sub="One shape per family, one color per meaning. Reuse these; do not draw new ones." />

      <Section title="States" description="Where a thing is: a pill tinted with its tone, its icon and its word (StateBadge), before a title. In a dense list, its icon alone in the same color (StateMark). While it runs, its time counts by itself (Lasted).">
        <div className="ui-kit-rows">
          <div className="ui-kit-row">
            {TONES.map(([tone, word, icon]) => (
              <StateBadge key={tone} tone={tone} icon={icon}>
                {word}
              </StateBadge>
            ))}
          </div>
          <div className="ui-kit-row">
            {[mrLook("opened"), mrLook("opened", true), mrLook("merged"), mrLook("closed"), issueLook("opened"), issueLook("closed")].map((l, i) => (
              <StateOf key={i} look={l} />
            ))}
          </div>
          <div className="ui-kit-row">
            {CI.map((s) => (
              <StatusBadge key={s} status={s} />
            ))}
            <span className="mono">
              <Lasted of={RUNNING} />
            </span>
          </div>
          <div className="ui-kit-row">
            {SEVERITIES.map((s) => (
              <span key={s} className={`sev sev-${s}`}>
                {cap(s)}
              </span>
            ))}
          </div>
          <div className="ui-kit-row">
            {[mrLook("opened"), mrLook("merged"), mrLook("closed"), issueLook("opened")].map((l, i) => (
              <StateMark key={i} look={l} />
            ))}
            {CI.map((s) => (
              <StatusIcon key={s} status={s} />
            ))}
          </div>
        </div>
      </Section>

      <Section title="Labels" description="What a team chose to sort things by: the one family in free colors, theirs. A list's row has them on one line: those that fit, then how many more.">
        <div className="ui-kit-rows">
          <div className="ui-kit-row">
            {LABELS.slice(0, 4).map((l) => (
              <LabelChip key={l.id} label={l} />
            ))}
          </div>
          <div className="list rows">
            <div className="item">
              <StateMark look={issueLook("opened")} className="row-icon" />
              <div className="grow">
                <div className="row-title wrap">
                  <a href="#ui">Total is off by one cent</a>
                  <LabelLine labels={LABELS} />
                </div>
                <div className="row-meta">
                  <span>#2</span>
                  <span>opened 2 days ago by dave</span>
                </div>
              </div>
            </div>
          </div>
        </div>
      </Section>

      <Section title="Projects" description="A project, the same in every list (ProjectRow): its picture or its initial, its address with its groups quieter than its name, who can see it, then when it last moved. A search marks what it found.">
        <div className="list rows">
          {PROJECTS.map((p) => (
            <ProjectRow key={p.id} p={p} term={p.id === 2 ? "book" : undefined} />
          ))}
        </div>
      </Section>

      <Section title="Attributes" description="A property of a thing: its visibility, a role, what protects it, a kind. A fine grey outline (Badge, .pill), never colored.">
        <div className="ui-kit-rows">
          <div className="ui-kit-row">
            <VisibilityBadge v="public" />
            <VisibilityBadge v="internal" />
            <VisibilityBadge v="private" />
            <Badge>
              <UserRound size={11} aria-hidden /> owner
            </Badge>
            <Badge>
              <Star size={11} aria-hidden /> default
            </Badge>
            <Badge>
              <Shield size={11} aria-hidden /> protected
            </Badge>
            <Badge>
              <HardDrive size={11} aria-hidden /> LFS
            </Badge>
            <Badge>bot</Badge>
          </div>
          <div className="ui-kit-row">
            <span className="pill ref-mark">
              <Star size={11} aria-hidden /> default
            </span>
            <span className="pill ref-mark">
              <Shield size={11} aria-hidden /> protected
            </span>
            <span className="muted small">In a list of branches or tags, the marks to find at a glance: the text's color, a step stronger, still uncolored (.pill.ref-mark).</span>
          </div>
          <div className="ui-kit-row">
            <Visibility v="public" />
            <Visibility v="internal" />
            <Visibility v="private" />
            <span className="muted small">After a name in a list of projects or groups, or at a card's foot: the same icon and word, without the outline (Visibility).</span>
          </div>
        </div>
      </Section>

      <Section title="References" description="A branch, a tag, a commit, a milestone: a grey chip in mono, clickable, the same on every page (.ref-chip, .sha, .milestone-chip). An image's names, in its row: five, latest among them, then how many more, which shows the others in place (TagChips); its commit's shas apart from them, by a commit's icon.">
        <div className="ui-kit-row">
          <a className="ref-chip" href="#references">
            <GitBranch size={12} /> main
          </a>
          <a className="ref-chip small" href="#references">
            <GitBranch size={11} /> feature/discounts
          </a>
          <a className="ref-chip small" href="#references">
            <Tag size={11} /> v1.4.0
          </a>
          <a className="sha" href="#references">
            e37a083f
          </a>
          <a className="milestone-chip" href="#references">
            <Milestone size={12} /> v1.1
          </a>
          <TagChips to={() => "/-/ui"} tags={["1.4.2", "1.4", "1", "stable", "main", "nightly", "latest"]} />
          <TagChips to={() => "/-/ui"} tags={["e37a083f", "main-e37a083f"]} sha />
        </div>
      </Section>

      <Section title="Counters" description="How many: a small grey number right after what it counts. Unread is the one counter in color.">
        <div className="ui-kit-row">
          <span>
            Open <span className="tab-count">9</span>
          </span>
          <span>
            Your projects <span className="section-count">8</span>
          </span>
          <span className="ui-kit-bell">
            <Bell size={17} aria-hidden />
            <span className="inbox-count">9</span>
          </span>
        </div>
      </Section>

      <Section title="Buttons" description="Primary: the one main action of a page or a section; faded while it cannot act yet or while it works (aria-busy). Secondary: every other one. Ghost: an action in a list or a card. Taking something away: in a list or a page's head, Delete is a trash (its tooltip says Delete) and any other verb a red word, outlined (Remove, Revoke, Unprotect…), as a Danger zone's button is; both ask first, and the confirmation's button is solid; in a line of text, a red word. An icon alone has its tooltip. One that names people goes on a second line rather than out of its box (wrap). Commands to run elsewhere are in one box, with Copy in its corner (Commands). Three heights: large for a creation page's submit and its Cancel, and Merge; the usual one, a page head's New and Add buttons included; small in rows.">
        <div className="ui-kit-rows">
          <div className="ui-kit-row">
            <button type="button" className="btn primary large">
              <Plus size={15} /> New merge request
            </button>
            <button type="button" className="btn large">
              Cancel
            </button>
          </div>
          <div className="ui-kit-row">
            <button type="button" className="btn primary">
              Save
            </button>
            <button type="button" className="btn">
              Schedules
            </button>
            <button type="button" className="btn ghost">
              Show done
            </button>
            <button type="button" className="btn danger">
              Delete project
            </button>
            <button type="button" className="icon-btn" title="Edit this file" aria-label="Edit this file">
              <Pencil size={16} />
            </button>
          </div>
          <div className="ui-kit-row">
            <button type="button" className="btn small primary">
              Save
            </button>
            <button type="button" className="btn small">
              Compare
            </button>
            <button type="button" className="btn small wrap">
              Ask @alice, @bob, @carol to review
            </button>
            <button type="button" className="btn small ghost">
              Mark all read
            </button>
            <button type="button" className="btn small danger">
              Revoke
            </button>
            <button type="button" className="icon-btn" title="Delete" aria-label="Delete the label bug">
              <Trash2 size={15} />
            </button>
            <button type="button" className="btn small danger solid">
              Delete label
            </button>
            <button type="button" className="icon-btn" title="Copy" aria-label="Copy">
              <Copy size={14} />
            </button>
          </div>
          <div className="ui-kit-row">
            <button type="button" className="btn small primary" disabled>
              Add member
            </button>
            <button type="button" className="btn small primary" disabled aria-busy="true">
              Saving…
            </button>
            <button type="button" className="btn small" disabled>
              Share
            </button>
          </div>
          {/* something copied: idle, copied, refused */}
          <div className="ui-kit-row">
            {COPY_STATES.map((c) => (
              <button key={c ?? "idle"} type="button" className="btn small">
                <CopyLabel copied={c} />
              </button>
            ))}
            {COPY_STATES.map((c) => (
              <button key={c ?? "idle"} type="button" className="icon-btn" title="Copy" aria-label="Copy">
                <CopyIcon copied={c} size={14} />
              </button>
            ))}
          </div>
          <div style={{ maxWidth: 480 }}>
            <Commands text={"git clone https://forge.example.com/acme/shop.git\ncd shop"} />
          </div>
          <div className="ui-kit-row">
            <CopyCommand text="docker pull forge.example.com/acme/shop:1.4.2" of="shop:1.4.2" />
            <span className="muted small">A row's own command, to pull its image or to install its chart, is a Copy at its end, the command its tip (CopyCommand).</span>
          </div>
          <div className="ui-kit-row">
            <Menu
              align="start"
              title="Push to a registry"
              items={[{ label: "Containers", icon: <DockerIcon size={15} />, to: "/-/ui" }, "separator", { label: "Cargo", icon: <RustIcon size={15} />, soon: "Soon" }]}
              trigger={
                <button type="button" className="icon-btn bordered" title="Push to a registry" aria-label="Push to a registry">
                  <Plus size={15} />
                </button>
              }
            />
            <span className="muted small">A menu opened in a page is as small as its buttons, and as wide as its words; it has a title where its entries alone don't say what they do (Menu); what is to come is greyed, "Soon" at its end.</span>
          </div>
          <div className="ui-kit-row">
            <RowActions name="acme/shop" items={[{ label: "Repack", onSelect: () => {} }, { label: "Settings", to: "/-/ui" }]} />
            <span className="muted small">What acts on a row of the admin area's lists waits under its ⋯ (RowActions): a verb each, a page to open as a link.</span>
          </div>
          <div className="ui-kit-row">
            <button type="button" className="link-btn small">
              Reply
            </button>
            <button type="button" className="link-btn small danger">
              Delete
            </button>
          </div>
        </div>
      </Section>

      <Section title="A project's Overview" description="What a visitor reads first: the facts in one line under the description, each in its words and its number, none in color; beside the README, how to install it (a public project's: each command in a box with Copy, and under it the registry, leading to the package's page, with the version an install gets and “verified” in green when the registry says the package is the project's, else “not verified” in amber, on its Maintainers' word (hidden until they show it, unless they added it); a Maintainer hides one from visitors, and it stays listed for them, its box dashed), its activity (its default branch's commits each week of the last 20, in grey, how many people wrote them, the faces of those who wrote most side by side, bots apart; when nobody did, since when it is quiet), and where the project is, a row each for its default branch's pipeline, its latest release and its next milestone, only those it has. In its head, the star: a small button, its count a counter (none yet: the word alone); once given, the star is filled in orange, what the person selected, and the project comes first in their switcher and on their Projects page.">
        <div className="ui-kit-rows" style={{ alignItems: "flex-start" }}>
          <div className="ui-kit-row">
            <button type="button" className="btn small star-btn" aria-pressed="false">
              <Star size={14} aria-hidden /> Star
            </button>
            <button type="button" className="btn small star-btn" aria-pressed="false">
              <Star size={14} aria-hidden /> Star <span className="star-count">4</span>
            </button>
            <button type="button" className="btn small star-btn on" aria-pressed="true">
              <Star size={14} aria-hidden /> Starred <span className="star-count">5</span>
            </button>
          </div>
          <div style={{ width: 300 }}>
            <InstallCard card={{ lines: [INSTALL_TOOL, INSTALL_WIDGET, INSTALL_VOUCHED], hidden: [], unconfirmed: [], editable: false }} />
          </div>
          <div style={{ width: 300 }}>
            <InstallCard
              card={{ lines: [INSTALL_TOOL, INSTALL_VOUCHED], hidden: [INSTALL_WIDGET, INSTALL_UNVERIFIED], unconfirmed: [INSTALL_UNCONFIRMED], editable: true }}
              onHide={async () => {}}
              onAdd={async () => {}}
            />
          </div>
          <div style={{ width: 300 }}>
            <InstallCard card={{ lines: INSTALL_PACKAGES, hidden: [], unconfirmed: [], editable: false }} />
          </div>
          <div style={{ width: 300 }}>
            <ActivityCard web="#ui" branch="main" c={ACTIVITY} charts={charts} />
          </div>
          <div style={{ width: 300 }}>
            <ActivityCard web="#ui" branch="main" c={QUIET} charts={charts} last={LAST_COMMIT} />
          </div>
          <section className="side-card where-card" style={{ width: 300 }} aria-label="Status">
            <h2>Status</h2>
            <ul>
              <li>
                <StatusIcon status="success" size={15} />
                <div>
                  <strong>main</strong>
                  <a href="#ui">Pipeline #27 passed, 5 days ago</a>
                </div>
              </li>
              <li>
                <StatusIcon status="success" size={15} />
                <div>
                  <a href="#ui">
                    <strong>production</strong>
                  </a>
                  <a className="where-site" href="#ui">
                    shop.example.com
                  </a>
                  <span>Deployed 2 days ago</span>
                </div>
              </li>
              <li>
                <Tag size={15} />
                <div>
                  <a href="#ui">
                    <strong>v1.0.0</strong>
                  </a>
                  <span>Released 1 month ago · 4 assets</span>
                </div>
              </li>
              <li>
                <Milestone size={15} />
                <div>
                  <a href="#ui">
                    <strong>v1.1</strong>
                  </a>
                  <span>1 of 3 done · due in 6 days</span>
                  <div className="ms-bar" role="progressbar" aria-valuenow={33} aria-valuemin={0} aria-valuemax={100} aria-label="v1.1 progress">
                    <span style={{ width: "33%" }} />
                  </div>
                </div>
              </li>
            </ul>
          </section>
        </div>
      </Section>
      <Section title="Line coverage" description="On a merge request's diff, from the coverage report of the version's own pipeline: a stripe on the new line number's edge, green where tests ran the line, red where none did, nothing where the report says nothing. Its tooltip says how many times.">
        <div className="ui-kit-diff">
          <div className="diff-line">
            <span className="n">3</span>
            <span className="n cov-hit" title="Covered: ran 4 times">
              3
            </span>
            <span className="s"> </span>
            <span className="t">def total(cart):</span>
          </div>
          <div className="diff-line add">
            <span className="n" />
            <span className="n cov-hit" title="Covered: ran 4 times">
              4
            </span>
            <span className="s">+</span>
            <span className="t">{"    return sum(i.price for i in cart)"}</span>
          </div>
          <div className="diff-line add">
            <span className="n" />
            <span className="n cov-miss" title="Not covered by tests">
              5
            </span>
            <span className="s">+</span>
            <span className="t">{"    raise EmptyCart()"}</span>
          </div>
          <div className="diff-line add">
            <span className="n" />
            <span className="n">6</span>
            <span className="s">+</span>
            <span className="t" />
          </div>
        </div>
      </Section>

      <Section title="Blocks of the Smart View" description="A block, wherever a page names one: its logo and its name (BlockName), in a chip where it stands by itself (.block-chip), with the faces of who knows it (BlockFaces). A merge request's page draws what it changes and what that reaches (MapCard): amber may break, deletes or leaves no map, green comes, red goes, grey is fine. Over the Smart View it is one sentence (MrSays), whose chips say the same by their edge and choose their block. When a check sees nothing but the Smart View does, the ring of its steps is whole and amber (Ring, care). One that is broken now says by what, the same everywhere (project/broken.tsx): on the pipeline and the job that broke it, with who to ask (BrokenCard, its logo in a tile, BlockTile); across the card that is about it, in a band (BrokenBand). Elsewhere, a line where it helps: in the list of merge requests (SmartLine), in a diff, under what a file other blocks use loses (StillRead), at the end of a finding (BlockName and BlockFaces); beside the files, what a folder is (FolderCard). The main parts (project/parts.tsx), the biggest parts of the default branch: on the Smart View's first tab a card each (PartCard), who knows it on its edge, what goes on with it across its bottom, the loudest first (broken in red with who to ask, what a change may break in amber, who is changing it); on the Overview, in the code's card a click away from the root's files (CodeGlance, Files | Main parts, kept per browser), a row each (PartRows), what is broken across and first.">
        <div className="ui-kit-rows">
          <div className="ui-kit-row">
            <BlockName b={SHOP_API} to="#ui" />
            <span className="block-line">
              <a className="block-chip" href="#ui">
                <ChipName b={SHOP_WEB} />
              </a>
              <BlockFaces b={SHOP_WEB} max={2} />
            </span>
            <a className="block-chip" href="#ui">
              <ChipName b={SHOP_API} />
              <BlockFaces b={SHOP_API} max={2} links={false} />
            </a>
          </div>
          <div className="mr-card ready-card ui-kit-row">
            <Ring done={2} total={3} title="2 of 3 checks pass" />
            <Ring done={3} total={3} title="3 of 3 checks pass" />
            <Ring done={3} total={3} care title="3 of 3 checks pass" />
          </div>
          <MrSays
            m={{ iid: 12, title: "Refund an order", state: "opened", draft: false }}
            to="#ui"
            said={[
              { kind: "changes", blocks: [SHOP_API] },
              { kind: "adds", blocks: [SHOP_WORKER] },
              { kind: "removes", blocks: [SHOP_MAIL] },
              { kind: "break", blocks: [SHOP_WEB] },
            ]}
            has={(id) => id !== "mail"}
            chosen={null}
            select={() => {}}
            close={() => {}}
          />
          <BrokenCard web="#ui" broken={{ blocks: SHOP_BROKEN, more: 0 }} />
          <div className="card">
            <div className="card-head">
              <strong>Order worker</strong>
            </div>
            <BrokenBand web="#ui" b={SHOP_BROKEN[0]} />
            <div className="card-body">Whatever the card says of it.</div>
          </div>
          <FolderCard web="#ui" about={{ path: "worker", block: SHOP_WORKER, broken: SHOP_BROKEN[0], needs: { blocks: [SHOP_DB, SHOP_MAIL], more: 0 }, used_by: { blocks: [SHOP_API], more: 0 } }} />
          <div className="smart-frame parts-frame">
            <div className="parts-stage">
              <div className="parts-cols">
                {shownParts(SHOP_PARTS, SHOP_PART_BLOCKS, SHOP_NOW).map((p) => (
                  <div className="parts-col" key={p.id}>
                    <PartCard p={p} on={false} dim={false} who={namer(SHOP_PART_BLOCKS, "dave")} onSelect={() => {}} />
                  </div>
                ))}
              </div>
            </div>
          </div>
          <CodeCardDemo />
          <div className="list rows">
            <div className="item">
              <StateMark look={mrLook("opened")} className="row-icon" />
              <div className="grow">
                <div className="row-title">
                  <a href="#ui">Refund an order</a>
                </div>
                <div className="row-meta">
                  <span>!12</span>
                  <span>opened 2 days ago by alice</span>
                  <SmartLine s={MR_SMART} to={() => "#ui"} />
                </div>
              </div>
            </div>
          </div>
          <div className="ui-kit-diff">
            <div className="diff-line del">
              <span className="n">20</span>
              <span className="n" />
              <span className="s">-</span>
              <span className="t">{"  /carts/{id}:"}</span>
            </div>
            <StillRead blocks={[SHOP_WEB]} to={() => "#ui"} />
            <div className="diff-line add">
              <span className="n" />
              <span className="n">20</span>
              <span className="s">+</span>
              <span className="t">{"  /refunds:"}</span>
            </div>
          </div>
          <MapCard s={MR_SMART} to={() => "#ui"} file="#ui" ask={() => <Ask who={[{ id: 1, username: "carol", name: "Carol Diaz" }]} waited={[]} onAsk={() => {}} />} />
        </div>
      </Section>

      <Section title="A branch's commits" description="Where a branch stands, a row each merge request (pages/project/commits: Flow, rows of text and one drawing behind them, lines.ts). Tree has what is coming over now, the next one to get in the closest to it, and below what came; List has what came alone, said the same way. An open branch has one of six tones to tell it from the others, never a state; what is merged is neutral. A dashed line goes to where it will get in; one without a merge request starts at now; a layer of a stack leaves the one it is on; two that cannot both land are tied, in amber. On the branch: a dot each, longer for several (a rebase, updates that follow one another), a tag for a release, red from the commit that broke it to the one that fixed it, a dot that turns while its pipeline runs, grey for what production has. What a row holds is on a button, in one place on every row, which unfolds it; beside the branch then, what a merge brought, on a line that leaves it and comes back, or what was squashed, on a dotted one that never touches it: the branch does not have those. Compared with another one (Compare), its line goes down to it, or, when that one went on, to where the two split. A row says only what is out of the ordinary: neither a pipeline that passed nor a signature that holds; what it touches is a logo each technology, the most changed first, its blocks in the tip (their names, where one technology makes them all: byName); one that changed the Smart View's map itself has its icon, which says what and leads to the map of that day.">
        <CommitsDemo />
      </Section>

      <Section title="Environments" description="The way to production (Way): the default branch, then a card for each environment, by tier: what runs there first, since when, how far behind the branch it is, then what comes to it, at its foot. One foot is dark, the closest to production that waits for the one reading, who may start it. Under it, what ran where these last two weeks (LastWeeks): a block for each version, by its name, those of a same day too short for theirs counted in one; a red dot for a deployment that failed, a dashed square for what waits or is on its way. A review app is a line (EnvLine), by the merge request it shows. What takes the place of something else says what it brings, change by change (useChangeRows): what breaks first, the dependency updates on one line, then the way to all of it; one that goes back says what it takes away.">
        <DeployDemo />
      </Section>

      <Section title="How far a change got" description="Down the card of a merged one, a step each (ReachLine): the branch that took it, then its release and the environments that have it, done, with their day and time; then, those it has still to get to, closer to production than where it is: not yet, or in its tone what became of the deployment that would bring it, or when it was rolled back. Four environments, else production and staging, and the others in a fold that says how many have it. Elsewhere the one thing to say of it, in a sentence (ReachOf): a commit's facts, an issue under the merge request that closed it.">
        <ReachDemo />
      </Section>

      <Section title="What is left, and whose turn it is" description="Down the card of a merge request (dark) and of an issue (light), a step a line (PathStep): done, green; the next one, open, with its buttons, amber for whoever does it, a clock when somebody else does; red what is in the way; an empty circle what comes later, a dashed one what nobody asks for. One step alone is open; its button is white for whoever's turn it is, an outline for the others, to whom the line under the title says whose it is; what another holds is behind a button that says how it stands (0/1, 2 files). In a list, whoever does what comes next has its button, the others what it waits for (Waits): a pill for a state, grey words for what is only not done yet, or for who has to do it. A discussion that is over takes a line, which opens it; an orange line says where what is new since the last visit starts.">
        <StepsDemo />
      </Section>

      <Section title="Charts" description="Numbers over time (components/charts.tsx, drawn by Recharts): columns for counts, side by side, or stacked when they are the parts of a whole (pipelines by outcome); a line for durations and percentages, washed when it is alone; a grey bar per part for a breakdown in its own order, dots on a time line for moments. A series takes the tone of what it counts (opened green, merged violet, closed grey); its legend is round 8 px dots; the axis' values are round; a step's values show in one tip on hover, on a tap, or with the arrow keys. No hex colors, no motion.">
        <ChartsDemo />
      </Section>

      <Section title="Where time went" description="One job's, on one line at the foot of its facts (TimeStrip): each part in its place and as wide as it lasted, then what it adds up to in words, and the one step to know: the longest, the one going on in blue, the one that failed in red. A step leads to its place in the log, which says its time too. Several jobs', on one clock (JobsClock: a pipeline's Timeline, Analytics' critical path): a row each, hatched while it waited for a runner; those that made the pipeline last in the strong tone, each tied to the one it waited for; an earlier try pale; a long while when nothing ran is cut short, and said.">
        <TimesDemo />
      </Section>

      <Section title="A page's head" description="A page about one thing (an issue, a merge request, a milestone, a release, an environment, a pipeline and its jobs, a runner, a container image and its tags) starts the same (DetailHead): its state line (the state's pill, its number, who, when), its title at one size, and its actions at the title's right in one order: the words, those that change its state first, then the pencil, then the trash. Its facts come after.">
        <DetailHead
          state={
            <>
              <StateOf look={issueLook("opened")} />
              <span>#12</span>
              <span>alice opened 2 days ago</span>
            </>
          }
          title="The cart forgets its items on Safari"
          words={
            <button type="button" className="btn">
              <CircleCheck size={14} /> Close issue
            </button>
          }
          edit={{ label: "Edit title and description", onClick: () => {} }}
          remove={{ label: "Delete", onClick: () => {} }}
        />
      </Section>

      <Section title="Containers" description="A card holds content; a list is a card of rows; the dark panel says what waits for you, one per page at most, at the top. A banner is the whole page's state, an alert a form's result.">
        <div className="ui-kit-rows">
          <Card title="Test summary" actions={<button type="button" className="btn small ghost">Show all tests</button>}>
            10 tests · 0 failed · 9 passed · 1 skipped
          </Card>
          <DecideCard
            label="Example"
            eyebrow="Needs an administrator"
            title="1 thing needs you"
            sub="From the health checks."
            actions={
              <button type="button" className="btn run">
                Open Health
              </button>
            }
            rows={[{ key: "email", tone: "warn", text: "Email · not configured" }]}
          />
          {/* on a project's Overview, the decisions after the first: a row each, with its action */}
          <div className="list rows">
            <DecisionRow d={{ key: "triage", label: "To triage", icon: ShieldAlert, eyebrow: "To triage", title: "2 high findings", sub: "Open on the default branch: fix them, or dismiss them with a reason.", act: { label: "Look at the first", to: "#ui" } }} />
          </div>
          <div className="banner info" role="note">
            <Loader2 size={16} className="spin" aria-hidden />
            <span className="grow">A newer commit is being mapped: this is the map of the one before.</span>
          </div>
          <div className="banner" role="note">
            <AlertTriangle size={16} aria-hidden />
            <span className="grow">This project's storage is 92% full.</span>
          </div>
          <div className="banner neutral" role="note">
            <Archive size={16} aria-hidden />
            <span className="grow">This project is archived: everything stays readable, nothing can change.</span>
            <button className="btn small">Unarchive</button>
          </div>
          <div className="banner danger" role="note">
            <CircleX size={16} aria-hidden />
            <span className="grow">The commit could not be mapped.</span>
          </div>
          <PushedDemo />
          <div className="alert ok">
            <CircleCheck size={15} aria-hidden /> Saved.
          </div>
          <div className="alert error">
            <CircleX size={15} aria-hidden /> This name is taken: choose another.
          </div>
        </div>
      </Section>

      <Section title="Nothing to show" description="A page with nothing at its address, not for one's role, or that failed (Lost): a page's title, why, then the ways back (WaysBack), to its project or its group by name, then Home.">
        <div className="list">
          <Lost title="Not found" ways={<WaysBack />}>
            <p>This page does not exist, or you do not have access to it.</p>
          </Lost>
        </div>
      </Section>

      <FieldsDemo />
      <CreateDemo />
      <SettingsDemo />
    </div>
  );
}

/** The branches just pushed (MrStack.tsx), on their line. */
function PushedDemo() {
  const [shown, setShown] = useState(true);
  const ago = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
  if (!shown) return null;
  return (
    <PushedLine
      web="/-/ui#"
      branches={[
        { name: "feat/gift-cards", pushed_at: ago(2) },
        { name: "fix/retry-backoff", pushed_at: ago(60) },
      ]}
      onDismiss={() => setShown(false)}
    />
  );
}

const DAY = 86_400_000;
/** The week `ago` weeks before the made-up one of the charts (Nov 24, 2026), as an axis names it. */
const weekOf = (ago: number) => new Date(Date.UTC(2026, 10, 24) - ago * 7 * DAY).toLocaleDateString(undefined, { month: "short", day: "numeric", timeZone: "UTC" });

/** Twenty weeks of a made-up project's commits (Monday Jul 13 to Nov 23, 2026), for its Activity. */
const COMMITS = [0, 2, 2, 2, 4, 0, 0, 0, 0, 3, 1, 0, 0, 0, 0, 0, 1, 6, 9, 2];
const person = (name: string, commits: number, username: string | null = null) => ({ name, username, commits, first_day: "2025-03-02" });
const ACTIVITY: S["Contributors"] = {
  since: "2026-07-13T00:00:00Z",
  counted: true,
  truncated: false,
  first_day: "2025-03-02",
  commits: COMMITS.reduce((a, b) => a + b, 0),
  authors: 7,
  new_authors: 1,
  returning_authors: 6,
  bus_factor: 2,
  top: [person("Alice Martin", 12), person("Bob Nguyen", 6), person("Carol Diaz", 4), person("Dave Okafor", 4), person("Erin Kowalski", 2)],
  weeks: COMMITS.map((commits, i) => ({
    week: new Date(Date.UTC(2026, 6, 13) + i * 7 * DAY).toISOString().slice(0, 10),
    commits,
    active: Math.min(commits, 3),
    new: 0,
  })),
  bots: [{ name: "dependabot[bot]", username: null, commits: 3, first_day: "2026-08-03" }],
  reviews: 0,
  reviewers: 0,
  review_bus_factor: null,
  top_reviewers: [],
  merge_to_release: { count: 0 },
  fix_to_release: { count: 0 },
};
/** The same project, without a commit in those weeks. */
const QUIET: S["Contributors"] = { ...ACTIVITY, commits: 0, authors: 0, top: [], bots: [], weeks: ACTIVITY.weeks.map((w) => ({ ...w, commits: 0, active: 0 })) };
const LAST_COMMIT: S["CommitInfo"] = {
  id: "4f1c2a9",
  parents: [],
  subject: "Release 2.3",
  body: "",
  author: { name: "Alice Martin", email: "alice@example.com", time: Date.UTC(2026, 3, 30) / 1000 },
  committer: { name: "Alice Martin", email: "alice@example.com", time: Date.UTC(2026, 3, 30) / 1000 },
};

/** Eight weeks of made-up activity, for the charts. */
const WEEKS = Array.from({ length: 8 }, (_, i) => weekOf(7 - i));
const OPENED = [5, 8, 3, 6, 9, 4, 7, 2];
const MERGED = [4, 6, 5, 3, 8, 6, 5, 1];
// the third week alone between two without a merge: a dot
const TO_MERGE = [30_000, null, 52_000, null, 41_000, 90_000, 36_000, 61_000];
const P50 = [380, 410, 395, 520, null, 450, 430, 400];
const P95 = [900, 1_150, 980, 1_700, null, 1_300, 1_020, 960];
/** A year of weeks of pipelines: passed, failed, other. */
const YEAR = Array.from({ length: 52 }, (_, i) => ({
  label: weekOf(51 - i),
  values: [i % 13 === 6 ? 0 : 6 + ((i * 7) % 11), i % 5 === 0 ? 3 : i % 3 === 0 ? 1 : 0, i % 4 === 0 ? 1 : 0],
}));
/** A month of the default branch's coverage, a little up. */
const COVERAGE = Array.from({ length: 30 }, (_, i) => ({
  label: new Date(Date.UTC(2026, 10, 1) + i * DAY).toLocaleDateString(undefined, { month: "short", day: "numeric", timeZone: "UTC" }),
  values: [i % 9 === 4 ? null : Math.round((84 + i * 0.09 + ((i * 5) % 7) * 0.12) * 10) / 10],
}));

/** A job's time, part by part: passed, then failed in a step. */
const part = (key: string, group: Part["group"], label: string, secs: number, more?: Partial<Part>): Part => ({ key, group, kind: key, label, command: false, secs, failed: false, ...more });
const PARTS = [
  part("wait", "wait", "Waiting for a runner", 4),
  part("image_pull", "setup", "Image pull", 21),
  part("cache_restore", "setup", "Restore cache", 4),
  part("checkout", "step", "Checkout", 1.3),
  part("build", "step", "cargo build", 38, { command: true }),
  part("test", "step", "cargo test", 84, { command: true }),
  part("cache_save", "after", "Save cache", 6),
];

/** A pipeline that took its time: a test run again, a deployment started two hours later. */
const ran = (id: number, name: string, needs: string[], [queued, started, finished]: [number, number, number], more?: Partial<S["JobDto"]>) => {
  const at = (s: number) => new Date(Date.UTC(2026, 10, 30, 9) + s * 1000).toISOString();
  const times = { queued_at: at(queued), started_at: at(started), finished_at: at(finished), queued_duration: started - queued, duration: finished - started };
  return { id, name, needs, depth: needs.length, status: "success", retried: false, allow_failure: false, ...times, ...more } as S["JobDto"];
};
const JOBS = [
  ran(1, "lint", [], [0, 2, 40]),
  ran(2, "build", [], [0, 12, 95]),
  ran(3, "test", ["build"], [96, 99, 180], { retried: true, status: "failed" }),
  ran(4, "test", ["build"], [215, 218, 372]),
  ran(5, "docs", ["build"], [96, 100, 150], { status: "failed" }),
  ran(6, "deploy", ["test"], [7300, 7302, 7360]),
];

function TimesDemo() {
  return (
    <div className="stack">
      {[PARTS, PARTS.slice(0, -1).map((p) => ({ ...p, failed: p.key === "test" }))].map((parts, i) => (
        <dl key={i} className="facts-bar">
          <div>
            <dt>Status</dt>
            <dd>
              <StatusBadge status={i ? "failed" : "success"} />
            </dd>
          </div>
          <TimeStrip parts={parts} onStep={() => {}} />
        </dl>
      ))}
      <div className="card card-body">
        <JobsClock web="/acme/shop" jobs={JOBS} path={JOBS.filter((j) => [2, 4, 6].includes(j.id))} />
      </div>
    </div>
  );
}

function ChartsDemo() {
  const now = Date.UTC(2026, 10, 30);
  return (
    <div className="stack">
      <div className="stat-grid analytics-stats">
        <Stat label="Time to merge" value={span(129_600)} hint="median of 42 merge requests · 90% within 4 days" />
        <Stat label="Releases" value={6} hint="one every 2 weeks · latest v1.4, 3 days ago" />
      </div>
      <div className="analytics-grid">
        <ColumnChart
          title="Per week"
          sub="44 opened · 38 merged"
          per="week"
          series={[
            { label: "Opened", tone: "ok" },
            { label: "Merged", tone: "merged" },
          ]}
          points={WEEKS.map((w, i) => ({ label: w, values: [OPENED[i], MERGED[i]] }))}
        />
        <LineChart title="Median time to merge" per="week" series={[{ label: "Time to merge", tone: "merged" }]} points={WEEKS.map((w, i) => ({ label: w, values: [TO_MERGE[i]] }))} format={span} />
        <ColumnChart
          title="Pipelines per week"
          sub="a year, stacked by outcome"
          stacked
          per="week"
          series={[
            { label: "Passed", tone: "ok" },
            { label: "Failed", tone: "danger" },
            { label: "Other", tone: "neutral" },
          ]}
          points={YEAR}
        />
        <LineChart
          title="Duration per week"
          per="week"
          series={[
            { label: "Median", tone: "info" },
            { label: "95th percentile", tone: "neutral" },
          ]}
          points={WEEKS.map((w, i) => ({ label: w, values: [P50[i], P95[i]] }))}
          format={span}
        />
        <LineChart title="Coverage per day" series={[{ label: "Lines", tone: "ok" }]} points={COVERAGE} format={(v) => percent(v)} fromZero={false} top={100} />
        <ColumnChart
          title="Artifacts uploaded per week"
          per="week"
          series={[{ label: "Artifacts", tone: "neutral" }]}
          points={WEEKS.map((w, i) => ({ label: w, values: [[120, 340, 0, 95, 610, 230, 180, 405][i] * 1024 * 1024] }))}
          format={bytes}
        />
        <ColumnChart
          title="A quiet period"
          per="week"
          series={[
            { label: "Opened", tone: "ok" },
            { label: "Closed", tone: "neutral" },
          ]}
          points={WEEKS.map((w) => ({ label: w, values: [0, 0] }))}
        />
        <Distribution
          title="Open for"
          label="Open issues by age"
          rows={[
            { label: "Under a week", value: 4 },
            { label: "1–4 weeks", value: 9 },
            { label: "1–3 months", value: 3 },
            { label: "Over a year", value: 0 },
          ]}
        />
        <Timeline label="Releases" from={new Date(now - 90 * DAY)} to={new Date(now)} marks={[70, 52, 40, 21, 9, 3].map((d, i) => ({ at: new Date(now - d * DAY), label: `v1.${i - 1 < 0 ? "0-rc" : i - 1}` }))} />
      </div>
    </div>
  );
}

const PEOPLE = [
  { username: "alice", name: "Alice Martin", role: "maintainer" },
  { username: "bob", name: "Bob Builder" },
  { username: "carol", name: "Carol Dupont" },
  { username: "dave", name: "Dave Lee", role: "developer" },
];

/** What one types, ticks and chooses (components/ui.tsx, components/controls.tsx). */
function FieldsDemo() {
  const [text, setText] = useState("Carts keep their items for 30 days.");
  const [scan, setScan] = useState(true);
  const [method, setMethod] = useState("merge");
  const [jobs, setJobs] = useState("containers");
  const [code, setCode] = useState(0);
  const [whole, setWhole] = useState(false);
  const [ssh, setSsh] = useState(false);
  const [ref, setRef] = useState("v1.3.0");
  const pull = code > 0 || whole;
  return (
    <Section
      title="Fields"
      description="What is typed is lighter than its label; a text area takes the fields' font, mono for what a machine reads. A box stands on the first line of its words. A segment too long for its share keeps its own width. Choices that each need a line of detail are cards. Rights are cards with a box each, three to a line, under what the line is about: all of them always there, at their place; one that comes with another is ticked in grey, its tip saying which (on a phone, its line). A list too long to scan has a filter, and may take what is typed there as it is (a commit). What folds opens by its chevron."
    >
      <div className="stack">
        <Field label="Description">
          <textarea rows={2} value={text} onChange={(e) => setText(e.target.value)} />
        </Field>
        <Field label="Public key" hint="Contents of ~/.ssh/id_ed25519.pub (or another public key)">
          <textarea className="mono" rows={2} placeholder="ssh-ed25519 AAAA…" />
        </Field>
        <label className="check" style={{ maxWidth: 440 }}>
          <input type="checkbox" checked={scan} onChange={(e) => setScan(e.target.checked)} />
          <span>Merge requests whose pipeline finds new critical or high security findings can only be merged once those are fixed or dismissed</span>
        </label>
        <div style={{ maxWidth: 300 }}>
          <Segmented
            label="Method"
            value={method}
            onChange={setMethod}
            options={["Merge", "Squash", "Rebase", "Fast-forward"].map((label) => ({ value: label.toLowerCase(), label }))}
          />
        </div>
        <div style={{ maxWidth: 440 }}>
          <FieldGroup label="Jobs run">
            <Choices
              label="Jobs run"
              value={jobs}
              onChange={setJobs}
              options={[
                { value: "containers", label: "In containers", hint: "Each job in its own" },
                { value: "host", label: "On the machine itself", hint: "Where there is no Docker" },
              ]}
            />
          </FieldGroup>
        </div>
        <div>
          <Combobox
            label="Compared with"
            style={{ width: 170 }}
            value={ref}
            onChange={setRef}
            filter="Branch, tag or commit"
            options={[
              { value: "main", label: "main", group: "Branches" },
              { value: "release/1.2", label: "release/1.2", group: "Branches" },
              { value: "v1.3.0", label: "v1.3.0", group: "Tags" },
            ]}
            typed={(q) => (/^[0-9a-f]{4,}$/.test(q) ? { value: q, label: q, group: "Commit" } : undefined)}
          />
        </div>
        <div style={{ maxWidth: 576 }}>
          <Boxes
            lines={[
              {
                icon: <Code2 size={16} aria-hidden />,
                name: "Repository",
                about: "the code",
                boxes: [
                  { label: "Clone and pull", hint: "A server that deploys", checked: pull, disabled: whole, why: "With Whole project", came: whole, onChange: (on) => setCode(on ? 1 : 0) },
                  { label: "Push", hint: "A script that commits", checked: code > 1, onChange: (on) => setCode(on ? 2 : 1) },
                ],
              },
              {
                icon: <LayoutDashboard size={16} aria-hidden />,
                name: "Whole project",
                about: "the code, issues, merge requests, pipelines",
                unless: "not with an SSH key",
                shut: ssh,
                boxes: [{ label: "Read", hint: "An AI assistant", checked: whole, onChange: setWhole }],
              },
              {
                icon: <KeyRound size={16} aria-hidden />,
                name: "Connects with",
                about: "an SSH key opens the repository only",
                one: true,
                boxes: [
                  { label: "Token", hint: "Over HTTPS", checked: !ssh, onChange: () => setSsh(false) },
                  { label: "New SSH key", hint: "Made by Forgust", checked: ssh, disabled: whole, onChange: () => setSsh(true) },
                ],
              },
            ]}
          />
        </div>
        <details className="more-rules">
          <summary>Advanced rules: patterns for commit messages, author emails and branch names</summary>
          <p className="small muted" style={{ margin: 0 }}>
            What almost nobody changes.
          </p>
        </details>
      </div>
    </Section>
  );
}

/** A field for one among many (Suggest, components/controls.tsx), on a few made-up people. */
function SuggestDemo() {
  const [who, setWho] = useState("");
  const q = who.trim().toLowerCase();
  const found = PEOPLE.filter((p) => !q || p.username.includes(q) || p.name.toLowerCase().includes(q));
  return (
    <Section
      title="Settings: one among many"
      description="A person or a group is found as it is typed: the server suggests, the first is highlighted, Enter or a click puts it in the field, and what is typed stays valid. Those already here say what they are; adding one again changes it, and the button says so."
    >
      <Field label="Username">
        <Suggest
          value={who}
          onChange={setWho}
          items={found}
          itemValue={(p) => p.username}
          empty="Nobody matches"
          placeholder="Search by name or username"
          render={(p) => (
            <>
              <Avatar name={p.name} />
              <span className="select-text">
                <span>{p.name}</span>
                <span className="select-hint">@{p.username}</span>
              </span>
              {p.role && <span className="suggest-mark">Member · {p.role}</span>}
            </>
          )}
        />
      </Field>
    </Section>
  );
}

/** A creation page's shape (components/Create.tsx), with nothing created. */
function CreateDemo() {
  const [source, setSource] = useState("gift-cards");
  const [title, setTitle] = useState("Pay with a gift card");
  const [squash, setSquash] = useState(false);
  return (
    <Section
      title="A creation page"
      description="What gets a page of its own (an issue, a merge request, a milestone, a release, a project, an organization) is made, and edited, on a page of one shape (CreatePage). On the left, what is written, its name first; on the right what is chosen, a Choice each, in the card of the page it makes; across the top, what comes from Git, read as a sentence. Cancel and the action end what is written, what went wrong just above them; on a phone they come last. What is a row of a list is added in a window instead."
    >
      <CreateForm
        action="Create merge request"
        back="/-/ui"
        ready={!!title.trim()}
        submit={async () => {
          throw new ApiError(422, "example", "These branches already have a merge request: !12.");
        }}
        lead={
          <span className="create-lead-part">
            <span>From</span>
            <Select
              label="From"
              value={source}
              onChange={setSource}
              options={[
                { value: "gift-cards", label: "gift-cards" },
                { value: "refunds", label: "refunds" },
              ]}
            />
          </span>
        }
        side={
          <>
            <Choice label="Reviewers">
              <button type="button" className="link-btn small">
                <UserRound size={13} /> Choose
              </button>
            </Choice>
            <Choice label="On merge" hint="Its commits become one.">
              <label className="check">
                <input type="checkbox" checked={squash} onChange={(e) => setSquash(e.target.checked)} /> Squash them
              </label>
            </Choice>
          </>
        }
      >
        <Field label="Title">
          <input className="create-name" style={{ maxWidth: "none" }} value={title} onChange={(e) => setTitle(e.target.value)} />
        </Field>
        <Field label="Description">
          <textarea rows={4} />
        </Field>
      </CreateForm>
    </Section>
  );
}

/** The settings' own rules (components/settings.tsx), with nothing sent anywhere. */
function SettingsDemo() {
  const form = useSaved({ name: "Marketplace" });
  const [adding, setAdding] = useState(false);
  const [rules, setRules] = useState<string[]>([]);
  const [pattern, setPattern] = useState("");
  const fresh = useJustAdded();
  return (
    <>
      <Section
        title="Settings: saving"
        description="A form of several fields has one Save, grey until something changes, then Saved beside it; the page asks before it is left with changes. A setting that is one switch saves as it is flipped. What comes later by itself (a machine that uses the access it was given) has the same mark beside the window's button, grey until then, and nothing waits for it."
      >
        <form
          className="stack"
          onSubmit={(e) => {
            e.preventDefault();
            form.done();
          }}
        >
          <Field label="Name">
            <input value={form.value.name} onChange={(e) => form.set({ name: e.target.value })} />
          </Field>
          <SaveRow dirty={form.dirty} saved={form.saved} />
          <SettingSwitch checked onSave={() => new Promise((done) => setTimeout(done, 300))}>
            Use the instance&apos;s shared runners
          </SettingSwitch>
          <div className="ui-kit-row">
            <DoneMark done={false}>Not used yet</DoneMark>
            <DoneMark>Used just now</DoneMark>
          </div>
        </form>
      </Section>
      <ListSection
        title="Settings: a list"
        description="What is there first, or one line when nothing is. Its button opens the form in a window; the row added is highlighted as it comes. Each rule says what it lets happen."
        add="Protect a branch"
        adding={adding}
      onClose={() => setAdding(false)}
        onAdd={() => setAdding(true)}
        form={
          <form
            className="stack"
            onSubmit={(e) => {
              e.preventDefault();
              setRules([...rules, pattern]);
              fresh.mark(pattern);
              setPattern("");
              setAdding(false);
            }}
          >
            <Field label="Branch or pattern">
              <input value={pattern} onChange={(e) => setPattern(e.target.value)} />
            </Field>
            <FormActions label="Protect" disabled={!pattern.trim()} onCancel={() => setAdding(false)} />
          </form>
        }
      >
        {rules.length === 0 ? (
          <EmptyRow>No protected branches.</EmptyRow>
        ) : (
          <div className="list">
            {rules.map((r) => (
              <div className={"item" + fresh.fresh(r)} key={r}>
                <div className="grow">
                  <code>{r}</code>
                  <div className="small muted">Maintainers can push and merge · no force push</div>
                </div>
              </div>
            ))}
          </div>
        )}
      </ListSection>
      <Section
        title="Settings: a window in steps"
        description="For what takes more than a form: a runner, whose command is pasted elsewhere, an authenticator app, a mirror; an import names its own under its page's title. The steps are named from the first (Steps): those done in green, the one it is at in the text's color. One that waits for something says so, and the window goes on by itself when it comes."
      >
        <Steps names={["Settings", "The machine", "Connected"]} at={1} />
        <div className="alert muted">
          <Loader2 size={15} className="spin" aria-hidden /> Waiting for the machine…
        </div>
      </Section>
      <SuggestDemo />
      <Section title="Settings: danger zone" description="What cannot be undone lightly, at the bottom of its page: one row per action, what it does beside it. Deleting asks to type the name." danger>
        <div className="danger-rows">
          <div className="danger-row">
            <div className="grow">
              <strong>Delete this project</strong>
              <p className="small muted">Its repository, issues, merge requests, pipelines and everything else go with it, for good.</p>
            </div>
            <button type="button" className="btn danger">
              Delete project
            </button>
          </div>
        </div>
      </Section>
    </>
  );
}
