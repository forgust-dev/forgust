import type { S } from "../../api/client";

// What the Smart View's pages and the others (a file's, a merge request's) say of a block. Kept
// apart from SmartView.tsx, which brings the graph's libraries with it.

/** A block's title: its name, but its id when the name is only its path (an image, a schema). */
export const blockTitle = (b: S["MapBlock"]) => (b.name === b.roots[0]?.path ? b.id : b.name);

/** A declared owner's path here, a user's or a group's (`@ana`, `@acme/platform`), without its `@`. None
 *  when it cannot be one: what a repository's file says is never a link out of here, nor a broken one. */
export const ownerPath = (o: string) => /^@([A-Za-z0-9_.-]+(?:\/[A-Za-z0-9_.-]+)*)$/.exec(o)?.[1];

/** Someone to ask about a block: by their account, a group's path, or the name in their commits. */
export type Expert = { name: string; username?: string };

/** Who to ask about a block: its declared owners, then who reviewed it, then who changed it, each
 *  once, at most `max`. */
export function experts(b: S["MapBlock"], max: number): Expert[] {
  const called = new Map([...b.people, ...b.reviewers].flatMap((p) => (p.username ? [[p.username.toLowerCase(), p.name]] : [])));
  const owner = (o: string): Expert => {
    const path = ownerPath(o);
    // a group has no account: its path names it
    return path && !path.includes("/") ? { name: called.get(path.toLowerCase()) ?? path, username: path } : { name: o.slice(1) };
  };
  const all: Expert[] = [
    ...b.owners.filter((o) => /^@./.test(o)).map(owner),
    ...b.reviewers.map((r) => ({ name: r.name, username: r.username })),
    ...b.people.map((p) => ({ name: p.name, username: p.username ?? undefined })),
  ];
  const seen = new Set<string>();
  const key = (p: Expert) => (p.username ?? p.name).toLowerCase();
  return all.filter((p) => !seen.has(key(p)) && !!seen.add(key(p))).slice(0, max);
}

/** The same, by username or name. */
export const whoKnows = (b: S["MapBlock"], max: number): string[] => experts(b, max).map((p) => p.username ?? p.name);

/** A contract's kind, as a merge request's changes and the Smart View's banner name it. */
export const CONTRACT_KIND: Record<S["MapContractKind"], string> = { openapi: "OpenAPI", proto: "Protobuf", graphql: "GraphQL" };

/** What a link does, as a sentence says it: `web uses db`. */
export const LINK_VERB: Record<S["MapLinkKind"], string> = { uses: "uses", builds: "builds", runs: "runs", depends_on: "depends on", connects: "connects to", calls: "calls" };
