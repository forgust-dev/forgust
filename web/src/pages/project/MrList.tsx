/* A project's merge requests: the open ones by whose turn it is, each with the button that does what comes next or what it
 * waits for; the others the last updated first. */
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { GitBranch, Plus } from "lucide-react";
import { api, qs, type S } from "../../api/client";
import { keepPreviousData, useQuery } from "../../api/query";
import { Select } from "../../components/controls";
import { LabelLine, MilestoneChip, useLabels } from "../../components/labels";
import { useListAddress } from "../../components/listAddress";
import { StateOf, mrLook } from "../../components/states";
import { AuthorLink, Avatar, Empty, FilterTabs, ListHead, Pager, Q, SearchField, awaiting, noteAuthor, useListed, useNamed } from "../../components/ui";
import { attentionQuery, usePrefetch } from "../../prefetch";
import { useSession } from "../../session";
import { ago, moment } from "../../words";
import { useMilestones } from "./Milestones";
import { smartTo } from "./MrSmartCard";
import { SmartLine } from "./MrSmartLine";
import { RecentBranchBanner, StackChip } from "./MrStack";
import type { MrSmart } from "./mrSmart";
import { useMrLines } from "./mrQueries";
import type { Ctx } from "./Project";
import { GROUP_PAGE, NextStep, RowComments, TurnGroups, assignedTo, groupIn, plainTitle, useHeld, useTurnsLive, whyYours, type Around, type Grouped, type TurnGroup } from "./turns";

type Listed = "opened" | "merged" | "closed" | "all";
/** One of the list; an open one with whose turn it is, but among those of every state. */
type Mr = S["MrListItem"] & { turn?: S["Turn"] };

const groupsOf = (d: S["MrTurns"]): Grouped<Mr> => {
  const of = (g: S["MrsOfTurn"]) => ({ total: g.total, rows: g.merge_requests });
  return { yours: of(d.yours), others: of(d.others), nobody: of(d.nobody), drafts: of(d.drafts) };
};
const none: Mr[] = [];

export function MergeRequestList({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["mergeRequests", "turns"]);
  const { user } = useSession();
  const pid = ctx.p.id;
  // the state, the label, the milestone, the search and the group are in the address, as the issues'
  const { params, set, search: term, typed, setTyped, page, setPage } = useListAddress();
  const state = (params.get("state") as Listed) || "opened";
  const label = params.get("label") ?? "";
  const milestone = params.get("milestone") ?? "";
  const labels = useLabels(pid);
  const milestones = useMilestones(pid, "all");
  const group = groupIn(params, state === "opened");
  const filters = { search: term, label, milestone };
  const asked = { state, ...filters, group, page: group ? page : 1 };
  const q = useQuery({
    queryKey: ["mrs", pid, "list", asked],
    queryFn: async (): Promise<{ turns?: Grouped<Mr>; rows?: Mr[] }> =>
      state === "opened"
        ? { turns: groupsOf(await api.get<S["MrTurns"]>(`/projects/${pid}/merge_requests_by_turn${qs({ ...filters, group, page: asked.page, per_page: GROUP_PAGE })}`)) }
        : { rows: await api.get<S["MrListItem"][]>(`/projects/${pid}/merge_requests${qs({ state, ...filters, per_page: 100 })}`) },
    placeholderData: keepPreviousData,
  });
  const listed = useListed(q, { state, term, picked: !!label || !!milestone, group });
  const { shown, around } = useHeld<Mr>({ ...q, data: q.data?.turns }, JSON.stringify(asked));
  const all = shown ? [shown.yours, shown.others, shown.nobody, shown.drafts].flatMap((g) => g?.rows ?? none) : (q.data?.rows ?? none);
  const { lines, waiting } = useMrLines(ctx, all);
  useTurnsLive(pid, "mrs");
  const counts = useQuery({
    queryKey: ["mrs", pid, "count", term, label, milestone],
    queryFn: () => api.get<S["MrCount"]>(`/projects/${pid}/merge_requests_count${qs(filters)}`),
    placeholderData: keepPreviousData,
  });
  const c = counts.data;
  // the branches you just pushed stand above the list, which waits for their line
  const attention = useQuery({ ...attentionQuery(pid), enabled: ctx.p.can_push });
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed(t("title"));
  const newMr = ctx.p.can_push && (
    <Link className="btn primary" to={`${ctx.web}/-/merge_requests/new`}>
      <Plus size={14} /> {t("new")}
    </Link>
  );
  const row = (m: Mr, g?: TurnGroup) => <MrRow key={m.id} ctx={ctx} m={m} group={g} line={lines.get(m.iid)} me={user?.id} around={around(m, () => ({ ...m, state: "merged", merged_at: new Date().toISOString() }))} />;
  return (
    <div className="stack list-page">
      <ListHead title={t("title")}>{!named && newMr}</ListHead>
      <div className="list-toolbar">
        <FilterTabs
          label={t("state")}
          value={state}
          onChange={(v) => set("state", v === "opened" ? "" : v)}
          options={[
            { value: "opened", label: t("tabs.open"), count: c?.opened },
            { value: "merged", label: t("tabs.merged"), count: c?.merged },
            { value: "closed", label: t("tabs.closed"), count: c?.closed },
            { value: "all", label: t("tabs.all"), count: c && c.opened + c.merged + c.closed },
          ]}
        />
        {/* the search and the button keep together as the row wraps */}
        <div className="toolbar-end">
          {(labels.data?.length ?? 0) > 0 && (
            <Select
              label={t("filter.label")}
              value={label}
              onChange={(v) => set("label", v)}
              options={[{ value: "", label: t("filter.any_label") }, ...(labels.data ?? []).map((l) => ({ value: l.name, label: l.name }))]}
              style={{ width: 170 }}
            />
          )}
          {(milestones.data?.length ?? 0) > 0 && (
            <Select
              label={t("filter.milestone")}
              value={milestone}
              onChange={(v) => set("milestone", v)}
              // not words: the server's name for merge requests on none
              options={[{ value: "", label: t("filter.any_milestone") }, { value: "None", label: t("filter.no_milestone") }, ...(milestones.data ?? []).map((m) => ({ value: m.title, label: m.title }))]}
              style={{ width: 170 }}
            />
          )}
          <SearchField value={typed} onChange={setTyped} placeholder={t("filter.search")} />
          {named && newMr}
        </div>
      </div>
      {state === "opened" && <RecentBranchBanner ctx={ctx} />}
      <Q q={q} hold={waiting || awaiting(attention)}>
        {() =>
          all.length === 0 ? (
            <Empty>
              {listed.term ? t("none.search", { search: listed.term }) : listed.picked || listed.group ? t("none.match") : t(`none.${listed.state === "opened" ? "open" : listed.state}`)}
            </Empty>
          ) : shown ? (
            <TurnGroups shown={shown} only={listed.group} visitor={!user} all={t("turns:group.all_mrs")} row={row} />
          ) : (
            <div className="list rows turn-rows">{all.map((m) => row(m))}</div>
          )
        }
      </Q>
      {group && <Pager q={q} page={page} count={q.data?.turns?.[group]?.rows.length} perPage={GROUP_PAGE} onPage={setPage} />}
    </div>
  );
}

/** One of them: whose it is, what it is, why it waits, and what comes next. */
function MrRow({ ctx, m, group, line, me, around }: { ctx: Ctx; m: Mr; group?: TurnGroup; line?: MrSmart; me?: number; around: Around }) {
  const { t } = useTranslation(["turns", "common"]);
  const pf = usePrefetch({ kind: "mr", pid: ctx.p.id, iid: m.iid });
  const mine = me !== undefined && m.author_id === me;
  const author = m.author_username ? { username: m.author_username, name: m.author_name } : null;
  // whose it is besides whoever wrote it
  const assigned = m.assignees.filter((a) => a.id !== m.author_id);
  const turn = m.state === "opened" ? m.turn : undefined;
  const why = turn && whyYours(turn, author);
  const when = m.merged_at ?? m.closed_at ?? m.updated_at;
  const labelTo = (l: S["Label"]) => `${ctx.web}/-/merge_requests?label=${encodeURIComponent(l.name)}`;
  return (
    <div className="item mr-row">
      <Avatar name={noteAuthor(m)} username={m.author_username} title={noteAuthor(m)} />
      <div className="grow">
        <div className="row-title wrap">
          <Link to={`${ctx.web}/-/merge_requests/${m.iid}`} className="row-title" {...pf}>
            {/* the group, or the state at the end, says it otherwise */}
            {turn && m.draft && group !== "drafts" && <span className="draft-tag">{t("common:mr_state.draft")}</span>}
            <span className="ellipsis">{plainTitle(m.title)}</span>
          </Link>
          <StackChip stack={m.stack} />
          <LabelLine labels={m.labels} to={labelTo} />
        </div>
        <div className="row-meta">
          <span>!{m.iid}</span>
          <span>{mine ? t("row.yours") : <AuthorLink x={m} />}</span>
          {assigned.length > 0 && <span>{assignedTo(assigned, me)}</span>}
          {m.target_branch !== ctx.p.default_branch && !m.stack && (
            <span className="turn-into">
              <Trans
                t={t}
                i18nKey="row.into"
                components={{
                  branch: (
                    <span className="ref-chip small">
                      <GitBranch size={11} aria-hidden /> {m.target_branch}
                    </span>
                  ),
                }}
              />
            </span>
          )}
          {why && <span>{why}</span>}
          {turn?.auto && turn.step !== "ready" && <span>{t("why.auto")}</span>}
          {m.notes_count > 0 && <RowComments count={m.notes_count} />}
          {m.milestone_title && <MilestoneChip web={ctx.web} id={m.milestone_id} title={m.milestone_title} />}
          <span className="row-when">{ago(when)}</span>
          {/* last: on a phone it is a line of its own */}
          {line && <SmartLine s={line} to={smartTo(ctx, m)} />}
        </div>
      </div>
      <div className="turn-next">
        {turn
          ? // the group says it
            !(group === "drafts" && turn.step === "draft") && <NextStep ctx={ctx} m={m} turn={turn} around={around} />
          : <StateOf look={mrLook(m.state, m.draft)} />}
      </div>
      <span className="row-time" title={t(m.merged_at ? "row.merged" : m.closed_at ? "row.closed" : "row.updated", { when: moment(when) })}>
        {ago(when)}
      </span>
    </div>
  );
}
