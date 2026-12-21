import type { components } from "./schema";

export type S = components["schemas"];

export class ApiError extends Error {
  status: number;
  code: string;
  constructor(status: number, code: string, message: string) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

let csrf: string | null = null;
export function setCsrf(token: string | null) {
  csrf = token;
}

// Writes that change which projects and groups someone has, or how they are named:
// creating one, its path, transfer, archiving, settings, deleting (an import's project
// arrives later, by its job).
const MINE = /^\/(projects|groups)(\/\d+(\/(path|transfer|archive|unarchive))?)?$/;
let onMineChanged: (() => void) | null = null;
// Writes to a project (`/projects/<id>/…`, by its number): what needs attention in it may change
const PROJECT_WRITE = /^\/projects\/(\d+)\//;
let onProjectWrite: ((projectId: number) => void) | null = null;
/** Called after each write to a project, with its id (main.tsx): its menu's notes are read again. */
export function setOnProjectWrite(fn: (projectId: number) => void) {
  onProjectWrite = fn;
}
/** Called after each write that changes the user's lists of projects or groups (main.tsx). */
export function setOnMineChanged(fn: () => void) {
  onMineChanged = fn;
}

// The session's idle timeout counts the person's requests, not the page's own (polls, refetches
// after a live event): only a request made within a minute of the last click, key or scroll
// says `x-forgust-active`, so an open tab alone does not keep the session alive.
const ACTIVE_FOR = 60_000;
let lastInput = Date.now();
if (typeof window !== "undefined") {
  for (const ev of ["pointerdown", "keydown", "wheel", "touchstart"]) {
    window.addEventListener(ev, () => (lastInput = Date.now()), { capture: true, passive: true });
  }
}

// How far the server's clock is ahead of this computer's, in ms, from the date of its answers: cut
// to the second and read a little late, each says at least this much, so the most said is nearest.
let ahead = -Infinity;
/** The time by the server's clock: what counts up on a page goes by the clock that started it. */
export const serverNow = () => Date.now() + (Number.isFinite(ahead) ? ahead : 0);

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  if (Date.now() - lastInput <= ACTIVE_FOR) headers["x-forgust-active"] = "1";
  // a file goes as it is (avatars), a form as multipart (uploads); anything else as JSON
  const raw = body instanceof Blob || body instanceof FormData;
  if (body !== undefined && !(body instanceof FormData)) headers["content-type"] = body instanceof Blob ? body.type || "application/octet-stream" : "application/json";
  if (method !== "GET" && csrf) headers["x-csrf-token"] = csrf;
  const res = await fetch(`/api/v1${path}`, {
    method,
    headers,
    body: body === undefined ? undefined : raw ? (body as Blob | FormData) : JSON.stringify(body),
    credentials: "same-origin",
  });
  const date = Date.parse(res.headers.get("date") ?? "");
  if (date) ahead = Math.max(ahead, date - Date.now());
  const text = await res.text();
  const data = text ? JSON.parse(text) : null;
  if (!res.ok) {
    throw new ApiError(res.status, data?.error ?? "error", data?.message ?? res.statusText);
  }
  if (method !== "GET" && MINE.test(path)) onMineChanged?.();
  const wrote = method !== "GET" ? PROJECT_WRITE.exec(path) : null;
  if (wrote) onProjectWrite?.(Number(wrote[1]));
  return data as T;
}

export const api = {
  get: <T>(path: string) => request<T>("GET", path),
  post: <T>(path: string, body: unknown = {}) => request<T>("POST", path, body),
  put: <T>(path: string, body: unknown) => request<T>("PUT", path, body),
  del: <T>(path: string) => request<T>("DELETE", path),
  /** A file uploaded to a project: to show or link in Markdown, or attach to a release. */
  upload: (projectId: number, file: File) => {
    const form = new FormData();
    form.append("file", file, file.name);
    return request<S["Uploaded"]>("POST", `/projects/${projectId}/uploads`, form);
  },
};

/** Encode a full path (`acme/platform/api`) for `{id}` URL segments. */
export const enc = (p: string | number) => encodeURIComponent(String(p));
/** A path whose slashes stay slashes (branch names, file paths), each segment encoded. */
export const encPath = (p: string) => p.split("/").map(encodeURIComponent).join("/");
/** The folder a path is in (`""` at the top). */
export const parentOf = (path: string) => path.split("/").slice(0, -1).join("/");
/** The last name of a path. */
export const nameOf = (path: string) => path.split("/").pop() ?? "";
/** The folders above a path: `a/b/c.rs` is in `a` and `a/b`. */
export const ancestors = (path: string) => {
  const parts = path.split("/").slice(0, -1);
  return parts.map((_, i) => parts.slice(0, i + 1).join("/"));
};
/**
 * A project page for a ref and a path in it (`<web>/-/blob/<ref>/<path>`), both
 * encoded: a `#`, `?` or `%` in a branch or file name is part of the name, not
 * of the URL.
 */
export const refLink = (web: string, kind: string, ref: string, path?: string) =>
  `${web}/-/${kind}/${encPath(ref)}${path ? `/${encPath(path)}` : ""}`;

/** A whole commit id, SHA-1 or SHA-256. */
export const isFullSha = (s: string) => /^[0-9a-f]{40}$|^[0-9a-f]{64}$/.test(s);
/** A ref as it is shown: a commit by its first 8 characters, as everywhere; a branch or a tag by
 *  its name. */
export const refName = (ref: string) => (isFullSha(ref) ? ref.slice(0, 8) : ref);

/** A project's files at `ref` (and `path`): the Files page, the default branch's root too, every
 *  way there leads to; the project's own address is its Overview. */
export const filesLink = (web: string, ref: string, path?: string) => refLink(web, "tree", ref, path);

/** Text as a regular expression that matches it literally. */
export const escapeRe = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

export function qs(params: Record<string, string | number | boolean | undefined | null>): string {
  const u = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== null && v !== "") u.set(k, String(v));
  }
  const s = u.toString();
  return s ? `?${s}` : "";
}

/** "1 issue", "3 issues", "1,204 commits": a count and its noun. */
/** "1 issue", "3 issues": the number and its word on one line (a no-break space). */
export const plural = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString()}\u00a0${n === 1 ? one : many}`;

/** "a", "a and b", "a, b and c". */
export const listAnd = (l: string[]) => (l.length > 1 ? `${l.slice(0, -1).join(", ")} and ${l[l.length - 1]}` : (l[0] ?? ""));
/** A bot as people know it: "dependabot", not "dependabot[bot]". */
export const botName = (name: string) => name.replace(/\[bot\]$/i, "").trim() || name;

export const LEVELS = ["guest", "reporter", "developer", "maintainer", "owner"] as const;

export function timeAgo(ts: number | string): string {
  const t = typeof ts === "number" ? ts * 1000 : Date.parse(ts);
  const s = Math.max(0, (Date.now() - t) / 1000);
  if (s < 60) return "just now";
  const units: [number, string][] = [
    [60, "minute"],
    [3600, "hour"],
    [86400, "day"],
    [86400 * 30, "month"],
    [86400 * 365, "year"],
  ];
  let unit = units[0];
  for (const u of units) if (s >= u[0]) unit = u;
  const n = Math.floor(s / unit[0]);
  // the number and its unit on one line: "19 days" never breaks after 19
  return `${n}\u00a0${unit[1]}${n === 1 ? "" : "s"} ago`;
}

/** `timeAgo` in a few letters, where room is short (a phone's file tree, a blame's margin):
 *  "now", "5 min", "3 h", "19 d", "3 mo", "2 y". */
export function shortAgo(ts: number | string): string {
  const t = typeof ts === "number" ? ts * 1000 : Date.parse(ts);
  const s = Math.max(0, (Date.now() - t) / 1000);
  if (s < 60) return "now";
  if (s < 3600) return `${Math.floor(s / 60)}\u00a0min`;
  if (s < 86400) return `${Math.floor(s / 3600)}\u00a0h`;
  if (s < 86400 * 30) return `${Math.floor(s / 86400)}\u00a0d`;
  if (s < 86400 * 365) return `${Math.floor(s / (86400 * 30))}\u00a0mo`;
  return `${Math.floor(s / (86400 * 365))}\u00a0y`;
}

/**
 * How long until a moment to come: "in 5 minutes", "in 2 days" (timeAgo's
 * other way). One already past (a scheduler running late) is due any moment,
 * and says since when.
 */
export function timeUntil(ts: number | string): string {
  const t = typeof ts === "number" ? ts * 1000 : Date.parse(ts);
  const s = (t - Date.now()) / 1000;
  if (s <= -60) return `any moment now (due ${timeAgo(ts)})`;
  if (s < 60) return "any moment now";
  // each unit, and how many of it make the next
  const units: [number, string, number][] = [
    [60, "minute", 60],
    [3600, "hour", 24],
    [86400, "day", 30],
    [86400 * 30, "month", Infinity],
  ];
  for (const [size, name, next] of units) {
    const n = Math.round(s / size);
    // 59.5 minutes is "in 1 hour", not "in 60 minutes"
    if (n < next) return `in ${n}\u00a0${name}${n === 1 ? "" : "s"}`;
  }
  return "";
}

export function bytes(n: number): string {
  if (n < 1024) return `${n} B`;
  const u = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v < 10 ? 1 : 0)} ${u[i]}`;
}
