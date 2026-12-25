import { Trans, useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { queryOptions, useQuery, useQueryClient } from "../../api/query";
import { GitBranch, Layers, X, ArrowDownToLine, GitMerge } from "lucide-react";
import { api, qs, type S } from "../../api/client";
import { ago } from "../../words";
import { usePref } from "../../shell/theme";
import { attentionQuery } from "../../prefetch";
import { useAct } from "../../shell/toast";
import type { Ctx } from "./Project";
import { StateMark, mrLook } from "../../components/states";
import { StateBadge } from "../../components/ui";

/** Open merge requests of the project. */
export const openMrsOf = (ctx: Ctx) =>
  queryOptions({
    queryKey: ["mrs", ctx.p.id, "opened", ""],
    queryFn: () => api.get<S["MrListItem"][]>(`/projects/${ctx.p.id}/merge_requests${qs({ state: "opened", per_page: 100 })}`),
  });
export const useOpenMrs = (ctx: Ctx, enabled = true) => useQuery({ ...openMrsOf(ctx), enabled });

/** "2/3" chip for list rows. */
export function StackChip({ stack }: { stack?: Pick<S["StackBadge"], "position" | "size"> | null }) {
  const { t } = useTranslation("mergeRequests");
  if (!stack) return null;
  return (
    <span className="badge stack-chip" title={t("stack.chip", { n: stack.position, total: stack.size })}>
      <Layers size={11} /> {stack.position}/{stack.size}
    </span>
  );
}

function useActions(ctx: Ctx) {
  const qc = useQueryClient();
  return useAct(
    () => {
      qc.invalidateQueries({ queryKey: ["mr", ctx.p.id] });
      qc.invalidateQueries({ queryKey: ["mrs", ctx.p.id] });
    },
    { always: true },
  );
}

/**
 * The stack an MR belongs to, top layer first (as it builds up), with the one
 * being viewed marked, what merges next, and layers needing a rebase.
 */
export function StackMap({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const { t } = useTranslation("mergeRequests");
  const act = useActions(ctx);
  const s = m.stack;
  if (!s) return null;
  const path = `/projects/${ctx.p.id}/merge_requests/${m.iid}`;
  const stale = s.entries.some((e) => e.needs_rebase);
  const layers = s.entries.map((e, i) => ({ ...e, n: i + 1 })).reverse();
  return (
    <section className="mr-card stack-map" aria-label={t("stack.title")}>
      <div className="stack-map-head">
        <Layers size={15} />
        <strong>{t("stack.title")}</strong>
        <span className="muted small">
          <Trans t={t} i18nKey="stack.layer" values={{ n: s.position, total: s.size, target: s.trunk }} components={{ code: <code /> }} />
        </span>
        <span className="grow" />
        {stale && ctx.p.can_write_repository && (
          <button className="btn small" onClick={() => act(() => api.post(`${path}/stack/rebase`), t("stack.rebased"))}>
            {t("stack.rebase")}
          </button>
        )}
        {m.can_edit && m.state === "opened" && (
          <button className="link-btn small" onClick={() => act(() => api.del(`${path}/stack`), t("stack.removed"))}>
            {t("stack.remove")}
          </button>
        )}
      </div>
      <ol className="stack-map-list">
        {layers.map((e) => (
          <li key={e.iid} className={e.iid === m.iid ? "current" : undefined} aria-current={e.iid === m.iid ? "true" : undefined}>
            <span className="stack-n faint">{e.n}</span>
            <StateMark look={mrLook(e.state, e.draft)} size={14} className="row-icon" />
            <Link to={`${ctx.web}/-/merge_requests/${e.iid}`} className="grow ellipsis">
              <span className="faint">!{e.iid}</span> {e.title}
            </Link>
            {e.needs_rebase && (
              <StateBadge tone="warn" icon={GitBranch}>
                {t("stack.needs_rebase")}
              </StateBadge>
            )}
            {e.iid === s.next_to_merge && (
              <StateBadge tone="ok" icon={ArrowDownToLine}>
                {t("stack.next")}
              </StateBadge>
            )}
            {e.state === "merged" && (
              <StateBadge tone="merged" icon={GitMerge}>
                {t("merged")}
              </StateBadge>
            )}
          </li>
        ))}
      </ol>
    </section>
  );
}

/** For an open MR outside a stack: stack it on the MR whose branch it targets. */
export function StackOnFact({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const { t } = useTranslation("mergeRequests");
  const show = !m.stack && m.state === "opened" && m.can_edit && ctx.p.can_push;
  const open = useOpenMrs(ctx, show);
  const act = useActions(ctx);
  if (!show) return null;
  const below = (open.data ?? []).filter((x) => x.source_branch === m.target_branch && x.iid !== m.iid);
  if (below.length === 0) return null;
  return (
    <div className="fact">
      <span className="fact-label">{t("stack.title")}</span>
      <div className="fact-value column">
        <span className="small muted">
          <Trans t={t} i18nKey="stack.branch_of" values={{ branch: m.target_branch, list: below.map((b) => `!${b.iid}`).join(", ") }} components={{ code: <code /> }} />
        </span>
        {below.map((b) => (
          <button key={b.iid} className="btn small" onClick={() => act(() => api.put(`/projects/${ctx.p.id}/merge_requests/${m.iid}/stack`, { on_iid: b.iid }), t("stack.on_done", { iid: b.iid }))}>
            <Layers size={13} /> {t("stack.on", { iid: b.iid })}
          </button>
        ))}
      </div>
    </div>
  );
}

/** Choices for "Stack on" in the new merge request form. */
export function useStackTargets(ctx: Ctx) {
  const open = useOpenMrs(ctx, ctx.p.can_push);
  return (open.data ?? []).map((x) => ({ iid: x.iid, title: x.title, branch: x.source_branch }));
}

/**
 * The branches you just pushed that no merge request follows yet, on one thin line: its merge
 * request to create from the last one, the one before under its name.
 */
export function PushedLine({ web, branches: [last, before], onDismiss }: { web: string; branches: S["PushedBranch"][]; onDismiss: () => void }) {
  const { t } = useTranslation(["mergeRequests", "common"]);
  const create = (b: S["PushedBranch"]) => `${web}/-/merge_requests/new?source=${encodeURIComponent(b.name)}`;
  return (
    <div className="pushed-line" role="note">
      <GitBranch size={15} aria-hidden />
      <span>
        {before ? (
          <Trans
            t={t}
            i18nKey="pushed.two"
            values={{ name: last.name, when: ago(last.pushed_at), before: before.name, before_when: ago(before.pushed_at) }}
            components={{ b: <b />, a: <Link className="strong-link" to={create(before)} title={t("pushed.from", { name: before.name })} /> }}
          />
        ) : (
          <Trans t={t} i18nKey="pushed.one" values={{ name: last.name, when: ago(last.pushed_at) }} components={{ b: <b /> }} />
        )}
      </span>
      <Link className="strong-link" to={create(last)}>
        {t("create.action")}
      </Link>
      <button type="button" className="icon-btn" aria-label={t("common:dismiss")} title={t("common:dismiss")} onClick={onDismiss}>
        <X size={14} />
      </button>
    </div>
  );
}

/** Them, at the top of the Overview, of Files and of the open merge requests (the server says
 *  which, `/attention`); dismissed, the line is back with your next push. */
export function RecentBranchBanner({ ctx }: { ctx: Ctx }) {
  const attention = useQuery(attentionQuery(ctx.p.id));
  const [hidden, setHidden] = usePref<string[]>(`dismissed-branches.${ctx.p.id}`, []);
  const push = (b: S["PushedBranch"]) => `${b.name}@${b.pushed_at}`;
  const pushed = (attention.data?.pushed_branches ?? []).filter((b) => !hidden.includes(push(b)));
  if (!pushed.length) return null;
  return <PushedLine web={ctx.web} branches={pushed} onDismiss={() => setHidden([...hidden.slice(-20), ...pushed.map(push)])} />;
}
