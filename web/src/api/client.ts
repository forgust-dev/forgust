import i18next from "i18next";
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

/** The server's answer is no: not there, not for whoever asks, signed out. Not that it could not answer: the
 *  network, a restart, too many requests at once. */
export const isRefusal = (e: unknown) => e instanceof ApiError && e.status < 500 && e.status !== 408 && e.status !== 429;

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

async function request<T>(method: string, path: string, body?: unknown, writes = method !== "GET", heads?: (h: Headers) => void): Promise<T> {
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
  }).catch((cause) => {
    // no network, or no server: in words, not the browser's own ("TypeError: Failed to fetch")
    throw Object.assign(new Error(i18next.t("unreachable"), { cause }), { name: "" });
  });
  const date = Date.parse(res.headers.get("date") ?? "");
  if (date) ahead = Math.max(ahead, date - Date.now());
  const text = await res.text();
  let data;
  try {
    data = text ? JSON.parse(text) : null;
  } catch (e) {
    // a proxy's own page, the server not there
    if (res.ok) throw e;
  }
  if (!res.ok) {
    throw new ApiError(res.status, data?.error ?? "error", data?.message ?? (res.status < 500 ? res.statusText : i18next.t("unreachable"))); // not words: a code
  }
  heads?.(res.headers);
  if (writes && MINE.test(path)) onMineChanged?.();
  const wrote = writes ? PROJECT_WRITE.exec(path) : null;
  if (wrote) onProjectWrite?.(Number(wrote[1]));
  return data as T;
}

export const api = {
  get: <T>(path: string) => request<T>("GET", path),
  /** A page of a list, and how many there are in all (`x-total`). */
  list: async <T>(path: string) => {
    let total = 0;
    const rows = await request<T[]>("GET", path, undefined, false, (h) => (total = Number(h.get("x-total"))));
    return { rows, total };
  },
  post: <T>(path: string, body: unknown = {}) => request<T>("POST", path, body),
  /** A read whose question is too long for an address (many commits, a text): sent as a POST, it changes nothing. */
  ask: <T>(path: string, body: unknown) => request<T>("POST", path, body, false),
  put: <T>(path: string, body: unknown) => request<T>("PUT", path, body),
  del: <T>(path: string) => request<T>("DELETE", path),
  /** A file uploaded to a project: to show or link in Markdown, or attach to a release. */
  upload: (projectId: number, file: File) => {
    const form = new FormData();
    form.append("file", file, file.name);
    return request<S["Uploaded"]>("POST", `/projects/${projectId}/uploads`, form);
  },
};

/** What is asked of many commits at once, which the server takes a hundred of. */
export const byHundreds = <T>(shas: string[], ask: (some: string[]) => Promise<T>) =>
  Promise.all(Array.from({ length: Math.ceil(shas.length / 100) }, (_, i) => ask(shas.slice(i * 100, (i + 1) * 100))));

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

/** What an action is pinned to, as it is shown: a commit reads best short, a digest after its `sha256:`. */
export const shortPin = (digest: string) => digest.slice(0, digest.startsWith("sha256:") ? 19 : 12);

/** A project's files at `ref` (and `path`): the Files page, the default branch's root too, every
 *  way there leads to; the project's own address is its Overview. */
export const filesLink = (web: string, ref: string, path?: string) => refLink(web, "tree", ref, path);

/** What `to` has that `from` has not. */
export const compareLink = (web: string, from: string, to: string) => refLink(web, "compare", `${from}...${to}`);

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

/** A bot as people know it: "dependabot", not "dependabot[bot]". */
export const botName = (name: string) => name.replace(/\[bot\]$/i, "").trim() || name;

export const LEVELS = ["guest", "reporter", "developer", "maintainer", "owner"] as const;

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
