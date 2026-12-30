import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { keepPreviousData, queryOptions, useQuery, useQueryClient, type Query } from "../../api/query";
import { api, qs, type S } from "../../api/client";
import { useWaiting } from "../../components/ui";
import { fetchers, keys } from "../../prefetch";
import { useProjectEvents } from "../../shell/live";
import { useAct } from "../../shell/toast";
import { preloadLogos, withLogos } from "./blockMark";
import { recount } from "./milestones/stands";
import { readSmart, type MrSmart } from "./mrSmart";
import type { Ctx } from "./Project";

/** Invalidate MR queries when the server reports a change (shared SSE stream). */
export function useLiveUpdates(projectId: number) {
  const qc = useQueryClient();
  const only = (...what: unknown[]) => qc.invalidateQueries({ predicate: ({ queryKey: k }: Query) => k[0] === "mr" && k[1] === projectId && what.includes(k[3]) });
  useProjectEvents(projectId, (ev) => {
    if (ev.type === "merge_request") {
      qc.invalidateQueries({ queryKey: ["mr", projectId, ev.iid] });
      qc.invalidateQueries({ queryKey: ["mrs", projectId] });
      recount(qc, projectId);
      // another one's version, or its end, is one less or more to conflict with
      only("clashes");
    }
    // a push to a source branch arrives as a merge_request event; one to a target
    // branch only changes whether MRs can merge: refresh just that
    if (ev.type === "push") only("status", "clashes");
  });
}

/** An action on a merge request, said in a toast, then what it changes read again, refused too (what it is asked on may
 *  have changed meanwhile): the merge request, the lists, and what waits for whom (Home, the menu's "N to review"). */
export function useMrAct(ctx: Ctx, iid: number) {
  const qc = useQueryClient();
  return useAct(() => {
    qc.invalidateQueries({ queryKey: ["mr", ctx.p.id, iid] });
    qc.invalidateQueries({ queryKey: ["mrs", ctx.p.id] });
    // those it closes, and whose turn it is on them
    qc.invalidateQueries({ queryKey: ["issues", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["issue", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["work"] });
    recount(qc, ctx.p.id);
  }, { always: true });
}

export const mrQuery = (ctx: Ctx, iid: number) => queryOptions({ queryKey: keys.mr(ctx.p.id, iid), queryFn: () => fetchers.mr(ctx.p.id, iid) });

/** What stands between it and its merge, and whose turn it is. */
export const mrStatusQuery = (ctx: Ctx, iid: number) =>
  queryOptions({ queryKey: ["mr", ctx.p.id, iid, "status"], queryFn: () => api.get<S["MrStatus"]>(`/projects/${ctx.p.id}/merge_requests/${iid}/merge_status`) });

/** Its commits: its tab lists them, and the commits page those of one that was squashed. */
export const mrCommitsQuery = (ctx: Ctx, iid: number) =>
  queryOptions({ queryKey: ["mr", ctx.p.id, iid, "commits"], queryFn: () => api.get<S["CommitInfo"][]>(`/projects/${ctx.p.id}/merge_requests/${iid}/commits`) });

/** The open ones its merge would put in conflict, each fine with their target until then: for whoever
 *  can merge it. */
export const clashesQuery = (ctx: Ctx, iid: number) =>
  queryOptions({ queryKey: ["mr", ctx.p.id, iid, "clashes"], queryFn: () => api.get<S["GraphConflict"][]>(`${ctx.base}/graph/conflicts${qs({ merge_request: iid })}`) });

/** Asks people to review it, beside those who are asked already. */
export function useAskToReview(ctx: Ctx, m: S["MrDetail"], said?: string) {
  const { t } = useTranslation("mergeRequests");
  const act = useMrAct(ctx, m.iid);
  return (who: S["UserBrief"][]) => act(() => api.put(`/projects/${ctx.p.id}/merge_requests/${m.iid}`, { reviewer_ids: [...m.reviewers, ...who].map((u) => u.id) }), said ?? t("asked"));
}

/** The map a merge request is told on, and how the job that makes its own goes. Not under "mr": a
 *  comment does not download it again, a map that comes in does. */
export const mrMap = (ctx: Ctx, iid: number) =>
  queryOptions({ queryKey: ["mr-map", ctx.p.id, iid], queryFn: () => api.get<S["SmartView"]>(`${ctx.base}/map${qs({ merge_request: iid })}`), staleTime: 60_000, retry: false });

/** A merge request's blocks of the Smart View, at its latest version: one query for its Blocks fact,
 *  the Smart View's card, its steps and the Smart View itself, answered once they can be drawn
 *  whole (with the logos). After a push or the merge, the last answer stays while the next one
 *  comes, and what it said of the changes while a job maps the new commit: nothing on the page moves
 *  twice. */
export function useMrBlocks(ctx: Ctx, iid: number | undefined) {
  const qc = useQueryClient();
  const queryKey = ["mr", ctx.p.id, iid, "blocks"];
  return useQuery({
    queryKey,
    queryFn: async (): Promise<S["MrBlocks"]> => {
      let mb = await api.get<S["MrBlocks"]>(`/projects/${ctx.p.id}/merge_requests/${iid}/blocks`);
      // without the map, its blocks all the same
      const view = () => qc.fetchQuery(mrMap(ctx, iid!)).catch(() => undefined);
      const last = qc.getQueryData<S["MrBlocks"]>(queryKey);
      // none yet (just merged), or the same map saying less than it did: it is not this version's
      const behind = !!mb.commit && !!last?.changes && (!mb.changes || (mb.commit === last.commit && !compared(mb) && compared(last)));
      // its job ended without a map: none comes for this version
      if (behind && (await view())?.run?.state !== "failed") mb = { ...mb, changes: last.changes, readers: last.readers, others: last.others };
      if (mb.blocks.length || mb.changes) await preloadLogos();
      return mb;
    },
    enabled: ctx.p.can_read_code && iid !== undefined,
    staleTime: 60_000,
  });
}

/** Whether an answer says what becomes of the contracts and the databases: what a map's job compares
 *  for the version it maps, and the server tells for that one only. */
const compared = (mb: S["MrBlocks"]) => !!mb.changes && mb.changes.contracts.length + mb.changes.migrations.length > 0;

/** What a merge request does to the blocks, read (mrSmart.ts): once for the same answer, whatever
 *  else changes of it (a comment), and again in another language. */
export function useMrSmart(ctx: Ctx, m: S["MrDetail"] | undefined): MrSmart | undefined {
  const { t } = useTranslation("mergeRequests");
  const mb = useMrBlocks(ctx, m?.iid).data;
  return useMemo(() => (m && mb ? readSmart(m, mb) : undefined), [mb, m?.state, m?.approvals, m?.reviewers, t]);
}

/** The blocks each of these open merge requests changes. */
export const mrLinesQuery = (ctx: Ctx, iids: number[]) =>
  queryOptions({
    // with their list's own: read again with it
    queryKey: ["mrs", ctx.p.id, "blocks", iids],
    queryFn: () => withLogos(api.get<S["MrLine"][]>(`/projects/${ctx.p.id}/merge_requests_blocks${qs({ iids: iids.join(",") })}`), (lines) => lines.length),
    enabled: ctx.p.can_read_code && iids.length > 0,
    placeholderData: keepPreviousData,
  });

/** What each open merge request of a list does to the blocks, by its number: nothing of those the
 *  Smart View knows nothing of. The list waits for it, a moment at most, so that no line of it comes
 *  in after the others. */
export function useMrLines(ctx: Ctx, list: S["MrListItem"][] | undefined) {
  const { t } = useTranslation("mergeRequests");
  const open = (list ?? []).filter((m) => m.state === "opened");
  const q = useQuery(mrLinesQuery(ctx, open.map((m) => m.iid)));
  const lines = useMemo(() => {
    const of = new Map(open.map((m) => [m.iid, m]));
    return new Map(
      (q.data ?? []).flatMap((l): [number, MrSmart][] => {
        const m = of.get(l.iid);
        return m ? [[l.iid, readSmart({ ...m, approvals: l.approved_by.map((username) => ({ username })) }, l.blocks)]] : [];
      }),
    );
  }, [q.data, list, t]);
  return { lines, waiting: useWaiting(q) };
}

/** Who owns a merge request's changed files (CODEOWNERS): one query for its fact and for the
 *  buttons that leave out who its own button asks. */
export function useMrCodeOwners(ctx: Ctx, iid: number | undefined) {
  return useQuery({
    queryKey: ["mr", ctx.p.id, iid, "code-owners"],
    queryFn: () => api.get<S["CodeOwners"]>(`/projects/${ctx.p.id}/merge_requests/${iid}/code_owners`),
    enabled: ctx.p.can_read_code && iid !== undefined,
  });
}
