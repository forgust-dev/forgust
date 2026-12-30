/* A project's issues: the open ones by whose turn it is, or on a board by how far each got; the closed ones the last
 * updated first. */
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { Plus } from "lucide-react";
import { api, qs, type S } from "../../api/client";
import { keepPreviousData, useQuery, useQueryClient } from "../../api/query";
import { Segmented, Select } from "../../components/controls";
import { LabelLine, MilestoneChip, useLabels } from "../../components/labels";
import { useListAddress } from "../../components/listAddress";
import { StateOf, issueLook } from "../../components/states";
import { templatesOf } from "../../components/templates";
import { AuthorLink, ConfidentialMark, Empty, FilterTabs, ListHead, Pager, Q, SearchField, useListed, useNamed } from "../../components/ui";
import { useSession } from "../../session";
import { usePref } from "../../shell/theme";
import { ago, moment } from "../../words";
import { IssueBoard } from "./IssueBoard";
import { DueFact, IssueNext, OnIt, onIt, type Issue } from "./issueNext";
import { useMilestones } from "./Milestones";
import type { Ctx } from "./Project";
import { GROUP_PAGE, RowComments, TurnGroups, assignedTo, groupIn, rowsOf, useHeld, useTurnsLive, type Around, type Grouped } from "./turns";

type State = "opened" | "closed" | "all";
type View = "list" | "board";
type Shown = { counts: { opened: number; closed: number }; turns?: Grouped<Issue>; can_take?: boolean; rows?: Issue[]; board?: S["IssueBoard"] };

const PER_PAGE = 50;

const groupsOf = (d: S["IssueTurns"]): Grouped<Issue> => {
  const of = (g: S["IssuesOfTurn"]) => ({ total: g.total, rows: g.issues });
  return { yours: of(d.yours), others: of(d.others), nobody: of(d.nobody) };
};

export function IssueList({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["issues", "common", "turns"]);
  const qc = useQueryClient();
  const { user } = useSession();
  const pid = ctx.p.id;
  const { params, set, search: term, typed, setTyped, page, setPage } = useListAddress();
  const state = (params.get("state") as State) || "opened";
  const label = params.get("label") ?? "";
  const milestone = params.get("milestone") ?? "";
  const milestones = useMilestones(pid, "all");
  const labels = useLabels(pid);
  // the list or the board, as last chosen; what is closed has no board
  const [last, keepView] = usePref<View>("issues.view", "list");
  const chosen = params.get("view");
  const view: View = state !== "opened" ? "list" : chosen === "board" || chosen === "list" ? chosen : last;
  const group = groupIn(params, state === "opened" && view === "list");
  const filters = { search: term, label, milestone };
  const asked = { state, view, ...filters, group, page: view === "board" || (state === "opened" && !group) ? 1 : page };
  const q = useQuery({
    queryKey: ["issues", pid, "list", asked],
    queryFn: async (): Promise<Shown> => {
      if (view === "board") {
        const board = await api.get<S["IssueBoard"]>(`/projects/${pid}/issues_board${qs(filters)}`);
        return { counts: board, board };
      }
      if (state === "opened") {
        const d = await api.get<S["IssueTurns"]>(`/projects/${pid}/issues_by_turn${qs({ ...filters, group, page: asked.page, per_page: GROUP_PAGE })}`);
        return { counts: d, turns: groupsOf(d), can_take: d.can_take };
      }
      const d = await api.get<S["IssueList"]>(`/projects/${pid}/issues${qs({ state, ...filters, page, per_page: PER_PAGE })}`);
      return { counts: d, rows: d.issues };
    },
    placeholderData: keepPreviousData,
  });
  const listed = useListed(q, { state, filtered: !!(term || label || milestone || group), group });
  const { shown, around } = useHeld<Issue>({ ...q, data: q.data?.turns }, JSON.stringify(asked));
  useTurnsLive(pid, "issues");
  const counts = q.data?.counts;
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed(t("title"));
  // asked for as the pointer comes to the button: its page arrives with them
  const askTemplates = () => void qc.prefetchQuery(templatesOf(pid, "issue"));
  const newIssue = user && (
    <Link className="btn primary" to={`${ctx.web}/-/issues/new`} onMouseEnter={askTemplates} onFocus={askTemplates}>
      <Plus size={14} /> {t("new")}
    </Link>
  );
  const row = (i: Issue) => (
    <IssueRow
      key={i.id}
      ctx={ctx}
      i={i}
      me={user?.id}
      canTake={!!q.data?.can_take}
      around={around(i, () => ({ ...i, state: "closed", closed_at: new Date().toISOString(), merge_request: null }))}
    />
  );
  return (
    <div className="stack list-page">
      <ListHead title={t("title")}>{!named && newIssue}</ListHead>
      <div className="list-toolbar">
        <FilterTabs
          label={t("state")}
          value={state}
          onChange={(v) => set("state", v === "opened" ? "" : v)}
          options={[
            { value: "opened", label: t("tabs.open"), count: counts?.opened },
            { value: "closed", label: t("tabs.closed"), count: counts?.closed },
            { value: "all", label: t("tabs.all"), count: counts && counts.opened + counts.closed },
          ]}
        />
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
              // not words: the server's name for issues on none
              options={[{ value: "", label: t("filter.any_milestone") }, { value: "None", label: t("filter.no_milestone") }, ...(milestones.data ?? []).map((m) => ({ value: m.title, label: m.title }))]}
              style={{ width: 170 }}
            />
          )}
          <SearchField value={typed} onChange={setTyped} placeholder={t("filter.search")} />
          <div className="toolbar-acts">
            <Segmented
              label={t("turns:view.label")}
              value={view}
              onChange={(v) => {
                keepView(v);
                set("view", v);
                // the open ones alone are on it, all of them
                if (v === "board") for (const k of ["state", "show"]) set(k, "");
              }}
              options={[
                { value: "list", label: t("turns:view.list") },
                { value: "board", label: t("turns:view.board") },
              ]}
            />
            {named && newIssue}
          </div>
        </div>
      </div>
      <Q q={q}>
        {(d) => {
          if (d.board) return <IssueBoard ctx={ctx} d={d.board} filters={filters} />;
          const rows = shown ? rowsOf(shown, listed.group) : (d.rows ?? []);
          if (!rows.length)
            return (
              <Empty>
                {listed.filtered ? (
                  t("none.match")
                ) : listed.state === "opened" ? (
                  user ? (
                    <Trans t={t} i18nKey="none.open_link" components={{ new: <Link to={`${ctx.web}/-/issues/new`} className="strong-link" /> }} />
                  ) : (
                    t("none.open")
                  )
                ) : (
                  t(listed.state === "all" ? "none.all" : "none.closed")
                )}
              </Empty>
            );
          if (shown) return <TurnGroups shown={shown} only={listed.group} visitor={!user} all={t("turns:group.all_issues")} row={row} />;
          return <div className="list rows turn-rows">{rows.map(row)}</div>;
        }}
      </Q>
      {state !== "opened" && <Pager q={q} page={page} count={q.data?.rows?.length} perPage={PER_PAGE} onPage={setPage} labels={[t("common:pager.newer"), t("common:pager.older")]} />}
      {group && <Pager q={q} page={page} count={q.data?.turns?.[group]?.rows.length} perPage={GROUP_PAGE} onPage={setPage} />}
    </div>
  );
}

function IssueRow({ ctx, i, me, canTake, around }: { ctx: Ctx; i: Issue; me?: number; canTake: boolean; around: Around }) {
  const { t } = useTranslation("turns");
  const labelTo = (l: S["Label"]) => `${ctx.web}/-/issues?label=${encodeURIComponent(l.name)}`;
  const open = i.state === "opened" && i.merge_request !== undefined;
  const when = i.closed_at ?? i.updated_at;
  return (
    <div className="item issue-row">
      <OnIt who={onIt(i)} />
      <div className="grow">
        <div className="row-title wrap">
          <Link to={`${ctx.web}/-/issues/${i.iid}`} className="ellipsis">
            {i.title}
          </Link>
          {i.confidential && <ConfidentialMark />}
          <LabelLine labels={i.labels} to={labelTo} />
        </div>
        <div className="row-meta">
          <span>#{i.iid}</span>
          <DueFact i={i} />
          <span>{me !== undefined && i.author_id === me ? t("row.opened_by_you") : <Trans t={t} i18nKey="row.opened_by" components={{ who: <AuthorLink x={i} /> }} />}</span>
          {i.assignees.length > 1 && <span>{assignedTo(i.assignees, me)}</span>}
          {i.notes_count > 0 && <RowComments count={i.notes_count} />}
          {i.milestone_title && <MilestoneChip web={ctx.web} id={i.milestone_id} title={i.milestone_title} />}
          <span className="row-when">{ago(when)}</span>
        </div>
      </div>
      <div className="turn-next">{open ? <IssueNext ctx={ctx} i={i} me={me} canTake={canTake} around={around} /> : <StateOf look={issueLook(i.state)} />}</div>
      <span className="row-time" title={t(i.closed_at ? "row.closed" : "row.updated", { when: moment(when) })}>
        {ago(when)}
      </span>
    </div>
  );
}
