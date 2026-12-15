import { useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type S } from "../../api/client";
import { useAct } from "../../shell/toast";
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

/** A merge request's blocks of the Smart View, at its latest version: one query for its Blocks
 *  fact, the blocks that read what it removes, and its merge box. */
export function useMrBlocks(ctx: Ctx, m: S["MrDetail"]) {
  const head = m.versions.reduce<S["MrDetail"]["versions"][number] | undefined>((a, v) => (!a || v.version > a.version ? v : a), undefined)?.head_sha;
  return useQuery({
    queryKey: ["mr", ctx.p.id, m.iid, "blocks", head],
    queryFn: () => api.get<S["MrBlocks"]>(`/projects/${ctx.p.id}/merge_requests/${m.iid}/blocks`),
    enabled: ctx.p.can_read_code && !!head,
    staleTime: 60_000,
  });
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
