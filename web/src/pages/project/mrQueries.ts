import { useMemo } from "react";
import { useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { api, qs, type S } from "../../api/client";
import { awaiting } from "../../components/ui";
import { useProjectEvents } from "../../shell/live";
import { useAct } from "../../shell/toast";
import { useLogos } from "./blockMark";
import { needsMap, readSmart, type MrSmart } from "./mrSmart";
import type { Ctx } from "./Project";

/** Invalidate MR queries when the server reports a change (shared SSE stream). */
export function useLiveUpdates(projectId: number) {
  const qc = useQueryClient();
  useProjectEvents(projectId, (ev) => {
    if (ev.type === "merge_request") {
      qc.invalidateQueries({ queryKey: ["mr", projectId, ev.iid] });
      qc.invalidateQueries({ queryKey: ["mrs", projectId] });
    }
    // a push to a source branch arrives as a merge_request event; one to a target
    // branch only changes whether MRs can merge: refresh just their status
    if (ev.type === "push") qc.invalidateQueries({ predicate: (q) => q.queryKey[0] === "mr" && q.queryKey[1] === projectId && q.queryKey[3] === "status" });
    // a Smart View map came in: the blocks a merge request changes are read from it
    if (ev.type === "smart_view") qc.invalidateQueries({ predicate: (q) => q.queryKey[0] === "mr" && q.queryKey[1] === projectId && q.queryKey[3] === "blocks" });
  });
}

/** An action on a merge request, said in a toast, then what it changes read again: the merge
 *  request, the lists, and what waits for whom (Home, the menu's "N to review"). */
export function useMrAct(ctx: Ctx, iid: number) {
  const qc = useQueryClient();
  return useAct(() => {
    qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, iid] });
    qc.invalidateQueries({ queryKey: ["mrs", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["work"] });
  });
}

/** Asks people to review it, beside those who are asked already. */
export function useAskToReview(ctx: Ctx, m: S["MrDetail"]) {
  const act = useMrAct(ctx, m.iid);
  return (who: S["UserBrief"][]) => act(() => api.put(`/projects/${ctx.p.id}/merge_requests/${m.iid}`, { reviewer_ids: [...m.reviewers, ...who].map((u) => u.id) }), "Asked to review");
}

/** The commit a merge request is at: its latest version's head. */
const headOf = (m: S["MrDetail"] | undefined) => m?.versions.reduce<S["MrDetail"]["versions"][number] | undefined>((a, v) => (!a || v.version > a.version ? v : a), undefined)?.head_sha;

/** A merge request's blocks of the Smart View, at its latest version: one query for its Blocks
 *  fact, the Smart View's card, its merge box and the Smart View itself. After a push or the merge,
 *  the last answer stays while the next one comes, and what it said of the changes while a job maps
 *  the new commit: what is on the page (a comment being written) is not taken away by a loader, nor
 *  moved twice. */
export function useMrBlocks(ctx: Ctx, m: S["MrDetail"] | undefined) {
  const qc = useQueryClient();
  const head = headOf(m);
  return useQuery({
    queryKey: ["mr", ctx.p.id, m?.iid, "blocks", head],
    queryFn: async () => {
      const mb = await api.get<S["MrBlocks"]>(`/projects/${ctx.p.id}/merge_requests/${m!.iid}/blocks`);
      const last = lastSaid(qc, ctx, m!.iid);
      // none yet (just merged), or the same map saying less than it did: it is not this version's
      const behind = !mb.changes || (mb.commit === last?.commit && !compared(mb) && compared(last));
      if (!last || !mb.commit || !behind) return mb;
      // its job ended without a map: none comes for this version
      const { run } = await api.get<S["SmartView"]>(`${ctx.base}/map${qs({ merge_request: m!.iid })}`);
      return run?.state === "failed" ? mb : { ...mb, changes: last.changes, readers: last.readers };
    },
    enabled: ctx.p.can_read_code && !!head,
    staleTime: 60_000,
    placeholderData: ofTheSame(ctx, m),
  });
}

/** Whether an answer says what becomes of the contracts and the databases: what a map's job compares
 *  for the version it maps, and the server tells for that one only. */
const compared = (mb: S["MrBlocks"]) => !!mb.changes && mb.changes.contracts.length + mb.changes.migrations.length > 0;

/** The last answer that told what a merge request changes, at whichever version. */
function lastSaid(qc: QueryClient, ctx: Ctx, iid: number): S["MrBlocks"] | undefined {
  const answers = qc.getQueryCache().findAll({ queryKey: ["mr", ctx.p.id, iid, "blocks"] }).filter((q) => q.queryKey.length === 5 && !!(q.state.data as S["MrBlocks"] | undefined)?.changes);
  return answers.sort((a, b) => b.state.dataUpdatedAt - a.state.dataUpdatedAt)[0]?.state.data as S["MrBlocks"] | undefined;
}

/** The last answer to the same question about the same merge request, at another version. */
const ofTheSame =
  (ctx: Ctx, m: S["MrDetail"] | undefined) =>
  <T,>(last: T | undefined, query: { queryKey: readonly unknown[] } | undefined): T | undefined =>
    query?.queryKey[1] === ctx.p.id && query.queryKey[2] === m?.iid ? last : undefined;

/** What a merge request does to the blocks, read (mrSmart.ts): its blocks, and the map when they
 *  name one they do not describe. `pending` until it can be drawn whole, the blocks' logos too. */
export function useMrSmart(ctx: Ctx, m: S["MrDetail"] | undefined): { smart?: MrSmart; blocks?: S["MrBlocks"]; pending: boolean } {
  const blocks = useMrBlocks(ctx, m);
  const mb = blocks.data;
  const wanted = needsMap(mb);
  const map = useQuery({
    // under its blocks' key: read again when they are
    queryKey: ["mr", ctx.p.id, m?.iid, "blocks", headOf(m), "map"],
    queryFn: () => api.get<S["SmartView"]>(`${ctx.base}/map${qs({ merge_request: m!.iid })}`),
    enabled: wanted && !!m,
    staleTime: 60_000,
    placeholderData: ofTheSame(ctx, m),
  });
  const marks = !!mb && (mb.blocks.length > 0 || !!mb.changes);
  const logos = useLogos(marks);
  const smart = useMemo(() => (m && mb ? readSmart(m, mb, wanted ? map.data?.map : undefined) : undefined), [m, mb, wanted, map.data]);
  return { smart, blocks: mb, pending: awaiting(blocks) || (wanted && awaiting(map)) || (marks && logos === undefined) };
}

/** Who owns a merge request's changed files (CODEOWNERS): one query for its fact and for the
 *  buttons that leave out who its own button asks. */
export function useMrCodeOwners(ctx: Ctx, iid: number) {
  return useQuery({
    queryKey: ["mr", ctx.p.id, iid, "code-owners"],
    queryFn: () => api.get<S["CodeOwners"]>(`/projects/${ctx.p.id}/merge_requests/${iid}/code_owners`),
    enabled: ctx.p.can_read_code,
  });
}
