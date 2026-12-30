/* A merge request's comments, and what they tell of the viewer's review: asked for by its page, its diff and the card of
 * its steps. */
import { useCallback } from "react";
import { api, qs, type S } from "../../api/client";
import { queryOptions, useQuery, useQueryClient } from "../../api/query";
import { pushOf } from "../../components/timeline";
import type { Ctx } from "./Project";

export const notesOf = (ctx: Ctx, iid: number, version?: number) =>
  queryOptions({
    queryKey: ["mr", ctx.p.id, iid, "notes", version ?? "latest"],
    queryFn: () => api.get<S["NoteDto"][]>(`/projects/${ctx.p.id}/merge_requests/${iid}/notes${qs({ version })}`),
  });
export const useNotes = (ctx: Ctx, iid: number, version?: number) => useQuery(notesOf(ctx, iid, version));

/** Reads a merge request again after a write, and what waits for the reader (a reviewer's comment
 *  counts as their review); ends once its head and its comments are there, not the slower rest. */
export function useMrRefresh(ctx: Ctx, iid: number) {
  const qc = useQueryClient();
  const pid = ctx.p.id;
  // stable: the diff's comment boxes hold it (`review`)
  return useCallback(() => {
    const mr = ["mr", pid, iid];
    void qc.invalidateQueries({ queryKey: mr });
    void qc.invalidateQueries({ queryKey: ["work"] });
    const joined = { cancelRefetch: false };
    return Promise.all([qc.refetchQueries({ queryKey: mr, exact: true, type: "active" }, joined), qc.refetchQueries({ queryKey: [...mr, "notes"], type: "active" }, joined)]);
  }, [qc, pid, iid]);
}

/** When somebody, the viewer or another, last reviewed it (a comment on a line, an approval, changes
 *  requested), and the version they had before them. */
export function lastReview(notes: S["NoteDto"][], versions: S["MrDiff"][], username: string) {
  const mine = notes.filter((n) => n.author_username === username && (n.system ? n.body === "approved" || n.body === "requested changes" : n.review != null || n.new_line != null || n.old_line != null));
  const last = mine.at(-1);
  if (!last) return undefined;
  const at = Date.parse(last.created_at);
  const version = last.version ?? versions.find((v) => Date.parse(v.created_at) <= at)?.version;
  return version == null ? undefined : { at, version, approved: last.body === "approved" && last.system };
}

/** The versions a push made, the newest first: a new target makes one too, with nothing pushed. */
export const pushesOf = (versions: S["MrDiff"][]) => versions.filter((v, i) => i + 1 < versions.length && versions[i + 1].head_sha !== v.head_sha);

/** What was pushed since their review, if anything: how many commits, unless some took the place of others. */
export function sinceReview(notes: S["NoteDto"][], versions: S["MrDiff"][], username: string) {
  const mine = lastReview(notes, versions, username);
  if (!mine) return undefined;
  const pushed = pushesOf(versions).filter((v) => v.version > mine.version);
  if (!pushed.length) return undefined;
  let commits: number | undefined = 0;
  for (const v of pushed) {
    const said = notes.find((n) => n.system && pushOf(n.body) === v.version)?.body;
    const n = said && !said.includes("force-pushed") ? /^(?:pushed )?(\d+) commits? /.exec(said) : null;
    commits = n && commits !== undefined ? commits + Number(n[1]) : undefined;
  }
  return { approved: mine.approved, commits };
}
