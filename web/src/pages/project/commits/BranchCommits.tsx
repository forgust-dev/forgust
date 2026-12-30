import { useCallback, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useQueryClient } from "../../../api/query";
import { Segmented, Select } from "../../../components/controls";
import { useListAddress } from "../../../components/listAddress";
import { ErrorBox, ListHead, Q, SearchField, Spinner, useListed, useWaiting } from "../../../components/ui";
import { useCiLive, useMapLive } from "../../../shell/live";
import { usePref } from "../../../shell/theme";
import { useLastVisit, useLooked } from "../../../shell/visits";
import { RefPicker } from "../Code";
import { CompareButton } from "../History";
import { useLiveUpdates } from "../mrQueries";
import type { Ctx } from "../Project";
import { useMinute } from "../ci/Status";
import { Flow, Older } from "./Flow";
import { askCard, OpenCard } from "./OpenCard";
import { inHundreds, useBlocks, useGraphLive, useLanding, useLine, useMrBlocksOf, useOpen, useSignaturesOf, useStatuses, useUnfolding, visitsOf } from "./queries";
import { lineOf } from "./rows";

type View = "list" | "tree";

/** A branch's commits. List says where it stands; Tree says the same, and what is coming into it. A tag,
 *  or a commit, has a list alone: nothing comes into it. */
export function BranchCommits({ ctx, gitRef }: { ctx: Ctx; gitRef: string }) {
  const { t } = useTranslation(["commits", "code", "common"]);
  const pid = ctx.p.id;
  const { params, set, search, typed, setTyped } = useListAddress();
  const [last, keep] = usePref<View>("commits.view", "list");
  const asked = params.get("view");
  const view: View = asked === "tree" || asked === "list" ? asked : last;
  const [first] = useState(view);
  const block = params.get("block") ?? "";

  const seen = useLastVisit(visitsOf(pid), gitRef);
  const line = useLine(ctx, gitRef, block, search, seen?.head);
  const branch = line.data?.pages[0].branch;
  const tree = view === "tree" && branch !== false;
  const { open, conflicts } = useOpen(ctx, gitRef, tree);
  // opened on the tree, the page comes whole: not as the list first, which what is coming would push
  // down; turned to it, the list stays until what is coming is known
  const waiting = useWaiting(open) && first === "tree";
  // what is on screen, and what it was asked for: they change together
  const listed = useListed(line, { search, block });
  const read = useMemo(() => line.data && lineOf(line.data.pages), [line.data]);
  const settled = !line.isFetching && !open.isFetching;
  useLooked(visitsOf(pid), gitRef, branch ? read?.head : undefined);

  const pages = useMemo(() => line.data?.pages.flatMap((p) => inHundreds(p.commits.map((c) => c.id))) ?? [], [line.data]);
  // those of the branches without a merge request, by their last hundred: a block chosen leaves out the
  // ones that do not change it, and no other list tells it of them
  const theirs = block ? (open.data?.branches.map((b) => inHundreds(b.commits.map((c) => c.id))[0]) ?? []) : [];
  useCiLive(pid);
  useMapLive(pid);
  useLiveUpdates(pid);
  useGraphLive(pid);
  const statuses = useStatuses(ctx, pages, branch ? gitRef : undefined);
  const signatures = useSignaturesOf(ctx, pages);
  const blocks = useBlocks(ctx, [...pages, ...theirs]);
  const mrBlocks = useMrBlocksOf(ctx, open.data?.merge_requests.map((m) => m.iid) ?? []);
  const nameOf = (id: string) => blocks.all.find((b) => b.id === id)?.name ?? id;

  const unfolding = useUnfolding(ctx, read);
  const now = useMinute();
  const qc = useQueryClient();
  const onAsk = useCallback((iid: number) => askCard(qc, ctx, iid), [qc, ctx]);
  const choices = [...blocks.all, ...(block && !blocks.all.some((b) => b.id === block) ? [{ id: block, name: block }] : [])];
  return (
    <div className="stack list-page">
      <ListHead title={t("code:commits.title")} />
      <div className="repo-toolbar commits-toolbar">
        <RefPicker ctx={ctx} current={gitRef} path="" kind="commits" />
        {branch && (
          <Segmented
            label={t("view.label")}
            value={view}
            onChange={(v) => {
              keep(v);
              set("view", v);
            }}
            options={[
              { value: "list", label: t("view.list") },
              { value: "tree", label: t("view.tree") },
            ]}
          />
        )}
        <div className="spacer commits-toolbar-break" />
        {choices.length > 0 && (
          <Select
            label={t("blocks.label")}
            value={block}
            onChange={(v) => set("block", v)}
            options={[{ value: "", label: t("blocks.all") }, ...choices.map((b) => ({ value: b.id, label: b.name }))]}
          />
        )}
        <SearchField value={typed} onChange={setTyped} placeholder={t("filter")} />
        <CompareButton ctx={ctx} gitRef={gitRef} />
      </div>
      {view === "tree" && branch && open.error && !open.data && <ErrorBox error={open.error} />}
      <Q q={{ ...line, data: read }} hold={tree && waiting}>
        {(read) => (
          <>
            {tree && open.isLoading && <Spinner page />}
            <Shown
              read={read}
              open={open.data}
              settled={settled}
              at={`${listed.block} ${listed.search}`}
              flow={{
                web: ctx.web,
                branch: gitRef,
                now,
                conflicts,
                search: listed.search,
                block: listed.block ? { id: listed.block, name: nameOf(listed.block) } : undefined,
                statuses,
                signatures,
                blocks: blocks.of,
                byName: blocks.byName,
                mrBlocks,
                seen,
                ...unfolding,
                onAsk,
                card: (m, closing) => <OpenCard ctx={ctx} m={m} branch={gitRef} closing={closing} />,
                older: line.hasNextPage && <Older q={line} />,
              }}
              tree={tree}
            />
          </>
        )}
      </Q>
    </div>
  );
}

function Shown({ read, open, settled, at, tree, flow }: { read: ReturnType<typeof lineOf>; open: Parameters<typeof useLanding>[0]["open"]; settled: boolean; at: string; tree: boolean; flow: Omit<Parameters<typeof Flow>[0], "tree" | "line" | "open" | "landing"> }) {
  const shown = useLanding({ line: read, open: tree ? open : undefined }, settled, at);
  return <Flow {...flow} tree={tree && !!shown.open} line={shown.line} open={shown.open} landing={shown.landing} />;
}
