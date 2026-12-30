import { useEffect, useRef } from "react";
import { useQueryClient, type Query } from "@tanstack/react-query";
import type { S } from "../api/client";
import { keys } from "../prefetch";
import { useAsk } from "./arrive";

/** A server event (see `events.rs`): `push`, `merge_request`, `pipeline`, `job`, `job_trace`,
 * `smart_view`, ... */
export type LiveEvent = {
  type: string;
  /** The project it happened in (none for the person's own events, see `UserEvent`). */
  project_id?: number;
  pipeline_id?: number;
  job_id?: number;
  iid?: number;
  status?: string;
  trace_size?: number;
};

/** What only the signed-in person hears: a notification that reached their
 * inbox (`screen`: they want it shown as it arrives), or their inbox changed
 * otherwise (read in another tab); their push to a project was kept. */
export type UserEvent = { type: "notification"; screen: boolean; notification: S["Notification"] } | { type: "inbox" } | { type: "pushed"; project_id: number };

type Listener = (ev: LiveEvent) => void;

// One SSE stream per tab, for every project the open views watch and the
// signed-in person's own events (browsers allow ~6 connections per site). It
// reconnects when a project comes into the set.
const listeners = new Map<number, Set<Listener>>();
const userListeners = new Set<(ev: UserEvent) => void>();
let source: EventSource | null = null;
let connectedFor = { me: false, ids: new Set<number>() };
let timer: number | null = null;

// The projects of a page on its way (arrive.ts), and what is said of each until the page is on
// screen, listening: its answers may be from before. Kept longer than a page is waited for.
const ahead = new Map<number, { events: LiveEvent[]; timer: number }>();
const AHEAD_MS = 3000;

function hearAhead(id: number) {
  const had = ahead.get(id);
  window.clearTimeout(had?.timer);
  ahead.set(id, { events: had?.events ?? [], timer: window.setTimeout(() => ahead.delete(id), AHEAD_MS) });
  // at once, with what the page asks for: what is said after its answers were read is heard
  if (!had) queueMicrotask(reconnect);
}

function reconnect() {
  if (timer != null) window.clearTimeout(timer);
  timer = null;
  const listened = [...listeners.entries()].filter(([, s]) => s.size > 0).map(([id]) => id);
  const ids = [...new Set([...listened, ...ahead.keys()])].sort((a, b) => a - b);
  const me = userListeners.size > 0;
  const none = !ids.length && !me;
  // one that says more than is asked for stays as it is: what happens while another opens is lost
  const live = source && source.readyState !== EventSource.CLOSED ? connectedFor : null;
  if (live && !none && live.me === me && ids.every((id) => live.ids.has(id))) return;
  source?.close();
  source = null;
  connectedFor = { me, ids: new Set(ids) };
  if (none || typeof EventSource === "undefined") return;
  source = new EventSource(`/api/v1/events?projects=${ids.join(",")}`);
  source.onmessage = (m) => {
    try {
      const ev = JSON.parse(m.data) as LiveEvent | UserEvent;
      if (ev.type === "notification" || ev.type === "inbox" || ev.type === "pushed") userListeners.forEach((f) => f(ev as UserEvent));
      else if ((ev as LiveEvent).project_id != null) {
        ahead.get((ev as LiveEvent).project_id!)?.events.push(ev as LiveEvent);
        listeners.get((ev as LiveEvent).project_id!)?.forEach((f) => f(ev as LiveEvent));
      }
    } catch {
      /* keep-alive or malformed */
    }
  };
}

function schedule() {
  if (timer == null) timer = window.setTimeout(reconnect, 30);
}

/** Call `handler` for every event of `projectId` while mounted, and for those that came while its
 *  page was on its way. */
export function useProjectEvents(projectId: number | undefined, handler: Listener) {
  const ref = useRef(handler);
  ref.current = handler;
  const onItsWay = useAsk() !== null;
  if (onItsWay && projectId) hearAhead(projectId);
  useEffect(() => {
    if (!projectId) return;
    const f: Listener = (ev) => ref.current(ev);
    if (!listeners.has(projectId)) listeners.set(projectId, new Set());
    listeners.get(projectId)!.add(f);
    ahead.get(projectId)?.events.forEach(f);
    schedule();
    return () => {
      listeners.get(projectId)?.delete(f);
      schedule();
    };
  }, [projectId]);
}

/** Call `handler` for what reaches the signed-in person (their inbox changed, their push was kept). */
export function useUserEvents(handler: (ev: UserEvent) => void) {
  const ref = useRef(handler);
  ref.current = handler;
  useEffect(() => {
    const f = (ev: UserEvent) => ref.current(ev);
    userListeners.add(f);
    schedule();
    return () => {
      userListeners.delete(f);
      schedule();
    };
  }, []);
}

/**
 * Refetch this project's CI views when a pipeline or job changes state
 * (bursts are coalesced; a job's log growing and its next phase, `job_trace` and `job_phase`, are
 * for its own page).
 */
export function useCiLive(pid: number) {
  const qc = useQueryClient();
  useProjectEvents(pid, (ev) => {
    // one timer per project, whatever the number of views using this: a burst
    // refetches each CI view once (not once per mounted hook)
    if ((ev.type !== "pipeline" && ev.type !== "job") || ciTimers.has(pid)) return;
    ciTimers.set(
      pid,
      window.setTimeout(() => {
        ciTimers.delete(pid);
        // and what a finished job's reports feed (once read, in the background,
        // the job's event comes again; what the Smart View says of each block's CI)
        // and the environments' deployments (a deploy is a job), how far a change got by them, and
        // what the menu's notes say (a failed pipeline or schedule run, production)
        for (const key of ["pipelines", "pipeline", "pipeline-broken", "job", "commit-statuses", "mr-pipelines", "mr-tests", "mr-coverage", "mr-coverage-change", "map-ci", "map-broken", "folder-block", "environments", "environment", "reach", "attention"])
          qc.invalidateQueries({ queryKey: [key, pid] });
        // the environments that run each release, on their page and on its own
        for (const of of ["list", "one"]) qc.invalidateQueries({ queryKey: ["releases", pid, of] });
      }, 250),
    );
  });
}
const ciTimers = new Map<number, number>();

/**
 * Refetch what is read from this project's Smart View when one of its maps changes (a commit
 * starts being mapped, its map comes in, or could not be made): the map and what is said on it,
 * the block of a file or a folder, the parts a pipeline broke, the blocks merge requests and
 * commits change.
 */
export function useMapLive(pid: number) {
  const qc = useQueryClient();
  useProjectEvents(pid, (ev) => {
    if (ev.type !== "smart_view") return;
    for (const key of ["map", "graph-blocks", "map-ci", "map-broken", "map-parts", "mr-map", "path-block", "folder-block", "pipeline-broken"]) qc.invalidateQueries({ queryKey: [key, pid] });
    // the lines of the merge requests' list
    qc.invalidateQueries({ queryKey: ["mrs", pid, "blocks"] });
    // a first read still running (a merge request just created) starts again: invalidateQueries
    // would let it end, on an answer from before the map
    const blocks = { predicate: (q: Query) => q.queryKey[0] === "mr" && q.queryKey[1] === pid && q.queryKey[3] === "blocks" };
    void qc.cancelQueries(blocks).then(() => qc.invalidateQueries(blocks));
  });
}

/**
 * Read a project's Branches or Tags page again when somebody pushes; the branches also when a merge request
 * or a pipeline changes, which their rows say. Several events at once, once: every two seconds at most for the
 * pipelines, which go on and on.
 */
export function useRefsLive(pid: number, of: "branches" | "tags") {
  const qc = useQueryClient();
  const next = useRef<{ at: number; timer: number }>(undefined);
  useEffect(() => () => window.clearTimeout(next.current?.timer), []);
  useProjectEvents(pid, (ev) => {
    if (ev.type !== "push" && !(of === "branches" && (ev.type === "merge_request" || ev.type === "pipeline"))) return;
    const wait = ev.type === "pipeline" ? 2000 : 250;
    const at = Date.now() + wait;
    if (next.current && next.current.at <= at) return;
    window.clearTimeout(next.current?.timer);
    const read = () => {
      next.current = undefined;
      void qc.invalidateQueries({ queryKey: [of, pid, "page"] });
    };
    next.current = { at, timer: window.setTimeout(read, wait) };
  });
}

/**
 * Read again what is shown of this project's registry when something is pushed to it or deleted: its
 * pages, the image on the Overview, what a job pushed, and the menu's entries for it.
 */
export function useRegistryLive(pid: number) {
  const qc = useQueryClient();
  useProjectEvents(pid, (ev) => {
    if (ev.type !== "registry") return;
    for (const key of ["registry", "job"]) qc.invalidateQueries({ queryKey: [key, pid] });
    qc.invalidateQueries({ queryKey: keys.project(pid) });
  });
}
