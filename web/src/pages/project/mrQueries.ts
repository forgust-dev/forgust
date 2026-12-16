import { useMemo } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { api, qs, type S } from "../../api/client";
import { awaiting } from "../../components/ui";
import { useAct } from "../../shell/toast";
import { useLogos } from "./blockMark";
import { needsMap, readSmart, type MrSmart } from "./mrSmart";
import type { Ctx } from "./Project";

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

/** The commit a merge request is at: its latest version's head. */
const headOf = (m: S["MrDetail"] | undefined) => m?.versions.reduce<S["MrDetail"]["versions"][number] | undefined>((a, v) => (!a || v.version > a.version ? v : a), undefined)?.head_sha;

/** A merge request's blocks of the Smart View, at its latest version: one query for its Blocks
 *  fact, the Smart View's card and its merge box. After a push, the last answer stays while the
 *  next one comes: what is on the page (a comment being written) is not taken away by a loader. */
export function useMrBlocks(ctx: Ctx, m: S["MrDetail"] | undefined) {
  const head = headOf(m);
  return useQuery({
    queryKey: ["mr", ctx.p.id, m?.iid, "blocks", head],
    queryFn: () => api.get<S["MrBlocks"]>(`/projects/${ctx.p.id}/merge_requests/${m!.iid}/blocks`),
    enabled: ctx.p.can_read_code && !!head,
    staleTime: 60_000,
    placeholderData: ofTheSame(ctx, m),
  });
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
