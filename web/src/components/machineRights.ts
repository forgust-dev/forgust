// What a machine may do, as the boxes of the Give access window say it: the credential they come to,
// and what a credential opens, by the server's rules (`project_role`, auth/authz.rs).
import { LEVELS } from "../api/client";

/** How far on each line, counting its boxes from the left, 0 for none: the code (pull, push, protected
 *  branches), the registries (pull, push and delete), the packages (install, publish), the whole project (read, change, its settings).
 *  A protected branch whose own rule lets Developers push lets in a bot that pushes too: it is one. */
export type Rights = { code: number; images: number; packages: number; project: number };
export type Line = keyof Rights;
export const NONE: Rights = { code: 0, images: 0, packages: 0, project: 0 };

export type Credential = { kind: "deploy_token" | "access_token"; scopes: string[]; role?: string };

/** The narrowest credential that opens them all: a deploy token, or a bot with a role where it takes one. */
export function pick({ code, images, packages, project }: Rights): Credential | null {
  if (!code && !images && !packages && !project) return null;
  const scopes =
    project > 1
      ? ["api"]
      : [
          project && "read_api",
          code > 1 ? "write_repository" : code && !project && "read_repository",
          images > 1 ? "write_registry" : images && !project && "read_registry",
          packages > 1 ? "write_package_registry" : packages && !project && "read_package_registry",
        ].filter((s) => typeof s === "string");
  if (!project && code < 3) return { kind: "deploy_token", scopes };
  return { kind: "access_token", scopes, role: LEVELS[Math.max(1, code, images, packages, project)] };
}

/** What a credential opens. A deploy token has no role: it pushes as a Developer does. */
export function opens({ kind, scopes, role }: Credential): Rights {
  const level = kind === "deploy_token" ? LEVELS.indexOf("developer") : LEVELS.findIndex((l) => l === role);
  const any = (...of: string[]) => of.some((s) => scopes.includes(s));
  /** What writes goes as far as the role; what only reads, to the first box. */
  const far = (reads: boolean, writes: boolean, boxes: number) => (level < 1 ? 0 : writes ? Math.min(level, boxes) : reads ? 1 : 0);
  return {
    code: far(any("read_api", "read_repository", "mcp"), any("api", "write_repository"), 3),
    images: far(any("read_api", "read_registry", "mcp"), any("api", "write_registry"), 2),
    packages: far(any("read_api", "read_package_registry", "mcp"), any("api", "write_package_registry"), 2),
    project: far(any("read_api"), any("api"), 3),
  };
}

/** Reading the whole project as a Maintainer, the role protected branches take, is reading its settings
 *  too: CI/CD variables (the values that are not masked), tokens' names, the audit log. */
export const readsSettings = ({ scopes, role }: Pick<Credential, "scopes" | "role">): boolean =>
  scopes.includes("read_api") && LEVELS.findIndex((l) => l === role) >= LEVELS.indexOf("maintainer");

/** The boxes that show ticked: those someone ticked, and what comes with them. */
export function shown(r: Rights): Rights {
  const c = pick(r);
  return c ? opens(c) : NONE;
}

/** What Whole project contains of a line. */
export const within = (r: Rights, line: Line): number => (line === "project" ? 0 : shown({ ...NONE, project: r.project })[line]);

/** Protected branches and Change settings take one role, Maintainer: with Make changes, the two go together. */
export const tied = (r: Rights): boolean => r.project === 3;

/** Whether an SSH key opens them all: it opens the code alone, and a protected branch takes its pushes by
 *  that branch's own rule. */
export const keyOpens = (r: Rights): boolean => r.code < 3 && !r.images && !r.packages && !r.project;

/** A box was ticked or unticked: its line now goes as far as `level`. */
export function turn(r: Rights, line: Line, level: number): Rights {
  const next = { ...r };
  if (line === "code" && tied(r) && level < 3) next.project = 2;
  if (line === "project" && tied(r) && level === 2) next.code = Math.min(next.code, 2);
  next[line] = level > within(next, line) ? level : 0;
  if (next.project === 2 && next.code === 3) next.project = 3;
  return next;
}

/** The boxes that say what a credential opens, but those another one contains. */
export function boxesOf(c: Credential): Rights {
  const all = opens(c);
  const beyond = (line: Line) => (all[line] > within(all, line) ? all[line] : 0);
  return { code: beyond("code"), images: beyond("images"), packages: beyond("packages"), project: all.project };
}
