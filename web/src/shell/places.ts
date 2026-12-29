import type { S } from "../api/client";
import type { Nav } from "./nav";

/** What a search starts from: the project or the group on screen. */
export type Origin = { kind: "project"; it: S["ProjectDetail"] } | { kind: "group"; it: S["GroupDetail"] };

/** Where a search looks: that project or group, the organization it is in, or everywhere (no `name`). */
export type Place = {
  name?: string;
  /** Its full path. */
  path?: string;
  /** What to ask the server for. */
  asks: { project_id?: number; group_id?: number };
  /** The same in the address of the search's page, which keeps where the search started. By ids: a path may
   *  change, and one all in digits would be read as an id. */
  at: { project_id?: number; group_id?: number; in?: "organization" | "everywhere" };
  /** Whether one may search its code: a Guest does not read a private project's. */
  code: boolean;
};

/** What the page on screen gives a search to start from; a person's own space is no group. */
export function originOf(nav: Nav): Origin | null {
  if (nav.kind === "project") return { kind: "project", it: nav.project };
  if (nav.kind === "group" && nav.group.kind === "group") return { kind: "group", it: nav.group };
  return null;
}

/** Where a search started there can look, the nearest first; three places at most. */
export function placesFrom(o: Origin | null): Place[] {
  if (!o) return [{ asks: {}, at: {}, code: true }];
  const here = o.kind === "project" ? { project_id: o.it.id } : { group_id: o.it.id };
  const top = o.it.ancestors[0];
  return [
    { name: o.it.name, path: o.it.full_path, asks: here, at: here, code: o.kind === "group" || o.it.can_read_code },
    ...(top?.kind === "group" ? [{ name: top.name, path: top.full_path, asks: { group_id: top.id }, at: { ...here, in: "organization" as const }, code: true }] : []),
    { asks: {}, at: { ...here, in: "everywhere" }, code: true },
  ];
}

/** A project's path as one writes it from a project or a group (its path): nothing for that project
 *  itself, what follows the group's for one it holds, else whole. */
export function pathFrom(from: string | undefined, path: string): string {
  if (path === from) return "";
  return from && path.startsWith(`${from}/`) ? path.slice(from.length + 1) : path;
}
