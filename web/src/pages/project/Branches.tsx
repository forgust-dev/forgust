/* The branches, by what they are to whoever looks: theirs, those in progress, those whose work the default branch has
 * already, and how many nobody touched for months. The server sorts them all, however many there are: the page opens on
 * the first ten of each group, `?show=` lists a whole one, and a search goes through all of them. */
import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import i18next from "i18next";
import { useTranslation } from "react-i18next";
import { ArrowLeftRight, ChevronLeft, ChevronRight, GitPullRequest, Plus, Shield, Star, Trash2 } from "lucide-react";
import { api, compareLink, encPath, filesLink, qs, type S } from "../../api/client";
import { keepPreviousData, useQuery, useQueryClient } from "../../api/query";
import { RowActions, type MenuItem } from "../../components/controls";
import { FormActions, FormDialog, useJustAdded } from "../../components/FormDialog";
import { useListAddress } from "../../components/listAddress";
import { mrLook, type StateLook } from "../../components/states";
import { AS_TYPED, Avatar, Empty, ErrorBox, Field, ListHead, Pager, Q, SearchField, useListed, useNamed } from "../../components/ui";
import { useConfirm } from "../../shell/dialog";
import { useRefsLive, useUserEvents } from "../../shell/live";
import { useToast } from "../../shell/toast";
import { ago, moment } from "../../words";
import { StatusIcon, statusWord } from "./ci/Status";
import { RefField } from "./Code";
import type { Ctx } from "./Project";

type Branch = S["BranchDto"];
type Group = S["BranchGroup"];
/** Those whose first rows the page opens on, in their order. */
const OPEN = ["mine", "active", "merged"] as const;
const GROUPS: readonly Group[] = [...OPEN, "quiet"];
const PER_PAGE = 40;

const iso = (secs: number) => new Date(secs * 1000).toISOString();
const figure = (n: number) => n.toLocaleString(i18next.language);

/** The groups, or, once one is opened or something is searched, a page of a list. */
type Shown = { groups: S["BranchGroups"] } | { rows: Branch[]; total: number };
const useShown = (ctx: Ctx, asked: { group?: Group; search: string; page: number }) =>
  useQuery({
    queryKey: ["branches", ctx.p.id, "page", asked],
    queryFn: async (): Promise<Shown> => {
      const { group, search, page } = asked;
      if (!group && !search) return { groups: await api.get<S["BranchGroups"]>(`${ctx.base}/branch_groups`) };
      return api.list<Branch>(`${ctx.base}/branches${qs({ group, search, page, per_page: PER_PAGE, details: true })}`);
    },
    placeholderData: keepPreviousData,
  });

/** Create a branch from a branch, tag or commit; `named`, the name it is offered, and `hint`, what that one brings. */
export function NewBranch({ ctx, named = "", hint, onCreated, onCancel }: { ctx: Ctx; named?: string; hint?: string; onCreated: (name: string) => void; onCancel: () => void }) {
  const { t } = useTranslation("code");
  const [name, setName] = useState(named);
  const [from, setFrom] = useState(ctx.p.default_branch ?? "main");
  const [error, setError] = useState<unknown>(null);
  const qc = useQueryClient();
  return (
    <form
      className="stack"
      onSubmit={async (e) => {
        e.preventDefault();
        setError(null);
        try {
          await api.post(`${ctx.base}/branches`, { branch: name.trim(), ref: from.trim() });
          qc.invalidateQueries({ queryKey: ["branches", ctx.p.id] });
          onCreated(name.trim());
        } catch (err) {
          setError(err);
        }
      }}
    >
      <ErrorBox error={error} />
      <Field label={t("branches.name")} hint={hint}>
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder="feature/my-change" {...AS_TYPED} />
      </Field>
      <Field label={t("refs.from")} hint={t("refs.from_hint")}>
        <RefField ctx={ctx} label={t("refs.from")} value={from} onChange={setFrom} />
      </Field>
      <FormActions label={t("branches.create")} disabled={!name.trim() || !from.trim()} onCancel={onCancel} />
    </form>
  );
}

/** How far it is from the default branch, on both sides of a line: what that one has more on the left, what it has more
 *  on the right. Ten times as many is not ten times as long: one is seen as well as two hundred, up to five hundred. */
function Distance({ ctx, b }: { ctx: Ctx; b: Branch }) {
  const { t } = useTranslation("code");
  if (b.default || b.behind == null || b.ahead == null) return <span className="ref-gap" />;
  const { behind, ahead } = b;
  const long = (n: number) => ({ width: 11 + 37 * Math.min(1, Math.log(n) / Math.log(500)) });
  const says = behind > 0 && !ahead ? t("branches.behind_of", { n: figure(behind), branch: ctx.p.default_branch }) : t("branches.gap", { behind: figure(behind), ahead: figure(ahead), branch: ctx.p.default_branch });
  return (
    <span className="ref-gap" role="img" title={says} aria-label={says}>
      <span>
        {behind > 0 && (
          <>
            {figure(behind)} <i style={long(behind)} />
          </>
        )}
      </span>
      <span>
        {ahead > 0 && (
          <>
            <i style={long(ahead)} /> {figure(ahead)}
          </>
        )}
      </span>
    </span>
  );
}

/** A merge request of a branch, by its number, as its state. */
function Request({ ctx, m, look }: { ctx: Ctx; m: S["BranchMergeRequest"]; look: StateLook }) {
  const { t } = useTranslation();
  const says = `${t(`${look.of}.${look.cls}`)}: ${m.title}`; // not words: a state and a title
  return (
    <Link className={`state tone-${look.tone}`} to={`${ctx.web}/-/merge_requests/${m.iid}`} title={says}>
      <look.icon size={13} aria-hidden /> !{m.iid}
    </Link>
  );
}

/** A branch: whose last commit it is and what it says, how far it is from the default one, and what it waits for. */
function BranchRow({ ctx, b, fresh, onDelete }: { ctx: Ctx; b: Branch; fresh: string; onDelete: (name: string) => void }) {
  const { t } = useTranslation("code");
  const { web, p } = ctx;
  const { commit: c, merge_request: open, merged } = b;
  const says = b.pipeline && t("branches.pipeline", { iid: b.pipeline.iid, status: statusWord(b.pipeline.status) });
  // into another branch than the default one: a fact of it, which still has that one to get to
  const elsewhere = merged && merged.into !== p.default_branch;
  const items: MenuItem[] = [];
  if (p.default_branch) items.push({ label: t("branches.compare_with", { branch: p.default_branch }), icon: <ArrowLeftRight size={14} />, to: compareLink(web, p.default_branch, b.name) });
  if (p.can_write_repository) {
    if (items.length) items.push("separator");
    items.push({ label: t("branches.delete"), icon: <Trash2 size={14} />, danger: true, onSelect: () => onDelete(b.name) });
  }
  return (
    <div className={`item branch-row${b.default ? " ref-default" : ""}${fresh}`}>
      <Avatar name={c?.author_name || b.name} username={c?.author_username} title={c?.author_name} />
      <div className="branch-says">
        <div className="ref-main">
          <Link to={filesLink(web, b.name)} className="ref-name">
            {b.name}
          </Link>
          {b.default && (
            <span className="pill ref-mark">
              <Star size={11} aria-hidden /> {t("branches.default")}
            </span>
          )}
          {b.protected && (
            <span className="pill ref-mark">
              <Shield size={11} aria-hidden /> {t("branches.protected")}
            </span>
          )}
        </div>
        {c && (
          <div className="row-meta">
            <Link to={`${web}/-/commit/${c.id}`} className="ellipsis">
              {c.subject || c.id.slice(0, 8)}
            </Link>
            <span className="ref-when" title={moment(iso(c.committed_at))}>
              {ago(iso(c.committed_at))}
            </span>
            {elsewhere && (
              <Link to={`${web}/-/merge_requests/${merged.iid}`} title={merged.title} className="ref-into">
                {t("branches.merged_into", { iid: merged.iid, branch: merged.into })}
              </Link>
            )}
          </div>
        )}
      </div>
      <Distance ctx={ctx} b={b} />
      <div className="branch-next">
        <span className="ref-ci">
          {b.pipeline && (
            <Link to={`${web}/-/pipelines/${b.pipeline.iid}`} title={says ?? undefined} aria-label={says ?? undefined}>
              <StatusIcon status={b.pipeline.status} />
            </Link>
          )}
        </span>
        <span className="ref-request">
          {open ? (
            <Request ctx={ctx} m={open} look={mrLook("opened", open.draft)} />
          ) : merged && !elsewhere ? (
            <Request ctx={ctx} m={merged} look={mrLook("merged")} />
          ) : b.default ? null : b.ahead === 0 ? (
            <span className="ref-nothing">{t("branches.nothing")}</span>
          ) : (
            p.can_push && (
              <Link className="btn small" to={`${web}/-/merge_requests/new?source=${encodeURIComponent(b.name)}`}>
                <GitPullRequest size={13} /> {t("compare.open_mr")}
              </Link>
            )
          )}
        </span>
        {c && <span className="ref-since">{ago(iso(c.committed_at))}</span>}
      </div>
      <span className="ref-slot">{!b.default && items.length > 0 && <RowActions name={b.name} items={items} />}</span>
    </div>
  );
}

/** Deletes the branches whose work the default one has, all of them, once their names were read. What each one is, the
 *  server works out again then: one that was pushed to meanwhile stays. */
function DeleteMerged({ ctx, count }: { ctx: Ctx; count: number }) {
  const { t } = useTranslation("code");
  const [busy, setBusy] = useState(false);
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const run = async () => {
    const seen: S["SeenBranch"][] = [];
    for (let page = 1; ; page++) {
      const { rows, total } = await api.list<Branch>(`${ctx.base}/branches${qs({ group: "merged", page, per_page: 1000 })}`);
      seen.push(...rows.flatMap((b) => (b.commit ? [{ name: b.name, commit: b.commit.id }] : [])));
      if (!rows.length || seen.length >= total) break;
    }
    // somebody else did it since
    if (!seen.length) return;
    const ok = await confirm({
      title: t("branches.delete_merged_title", { count: seen.length }),
      body: (
        <>
          <p>{t("branches.delete_merged_body", { count: seen.length, branch: ctx.p.default_branch })}</p>
          <ul className="ref-names">
            {seen.map((b) => (
              <li key={b.name}>{b.name}</li>
            ))}
          </ul>
        </>
      ),
      action: t("branches.delete_merged_action", { count: seen.length }),
      danger: true,
    });
    if (!ok) return;
    const { deleted, kept } = await api.post<S["DeletedBranches"]>(`${ctx.base}/merged_branches/delete`, { branches: seen });
    toast.ok(kept.length ? t("branches.kept_merged", { deleted: deleted.length, kept: kept.length }) : t("branches.deleted_merged", { count: deleted.length }));
  };
  return (
    <button
      type="button"
      className="btn small danger"
      disabled={busy}
      aria-busy={busy}
      onClick={async () => {
        setBusy(true);
        await run().catch(toast.error);
        // those that went, and what the others have become
        await qc.invalidateQueries({ queryKey: ["branches", ctx.p.id] });
        setBusy(false);
      }}
    >
      <Trash2 size={13} /> {t("branches.delete_merged", { count })}
    </button>
  );
}

/** Over a list of branches: what they are, how many, and the names of the columns under it (`columns`). */
function GroupHead({ ctx, title, count, says, columns, children }: { ctx: Ctx; title: ReactNode; count?: number; says?: string; columns: boolean; children?: ReactNode }) {
  const { t } = useTranslation("code");
  return (
    <div className="branch-head">
      <div className="branch-title">
        <h2>
          {title} {count !== undefined && <span className="section-count">{figure(count)}</span>}
        </h2>
        {says && <span className="muted small">{says}</span>}
      </div>
      {columns && (
        <span className="ref-gap" aria-hidden>
          <span>{t("branches.behind_column", { branch: ctx.p.default_branch })}</span>
          <span>{t("branches.ahead_column")}</span>
        </span>
      )}
      {children && <span className="branch-act">{children}</span>}
    </div>
  );
}

export function Branches({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("code");
  const { params, set, search, typed, setTyped, page, setPage } = useListAddress();
  const show = params.get("show") as Group;
  const group = GROUPS.includes(show) ? show : undefined;
  const [creating, setCreating] = useState(false);
  const fresh = useJustAdded();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const q = useShown(ctx, { group, search, page });
  // what is on screen, until what was asked for since comes
  const listed = useListed(q, { group, search });
  useRefsLive(ctx.p.id, "branches");
  // a push of theirs was kept: the branch is one of theirs now
  useUserEvents((ev) => {
    if (ev.type === "pushed" && ev.project_id === ctx.p.id) qc.invalidateQueries({ queryKey: ["branches", ctx.p.id, "page"] });
  });
  const remove = async (name: string) => {
    const ok = await confirm({ title: t("branches.delete_title", { name }), body: t("branches.delete_body"), action: t("branches.delete"), danger: true });
    if (!ok) return;
    try {
      await api.del(`${ctx.base}/branches/${encPath(name)}`);
      toast.ok(t("branches.deleted", { name }));
      qc.invalidateQueries({ queryKey: ["branches", ctx.p.id] });
    } catch (e) {
      toast.error(e);
    }
  };
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed(t("branches.title"));
  const create = ctx.p.can_write_repository && (
    <button className="btn primary" onClick={() => setCreating(true)}>
      <Plus size={14} /> {t("branches.new")}
    </button>
  );
  const row = (b: Branch) => <BranchRow key={b.name} ctx={ctx} b={b} fresh={fresh.fresh(b.name)} onDelete={remove} />;
  const branch = ctx.p.default_branch;
  const says = (g: Group | undefined, count: number) => (g === "merged" ? t("branches.merged_says", { count }) : undefined);
  const sweep = (g: Group | undefined, count: number) => g === "merged" && count > 0 && ctx.p.can_write_repository && <DeleteMerged ctx={ctx} count={count} />;
  return (
    <div className="stack list-page">
      <ListHead title={t("branches.title")}>{!named && create}</ListHead>
      <FormDialog open={creating} onClose={() => setCreating(false)} title={t("branches.new")}>
        {creating && (
          <NewBranch
            ctx={ctx}
            onCancel={() => setCreating(false)}
            onCreated={(name) => {
              toast.ok(t("branches.created", { name }));
              fresh.mark(name);
              setCreating(false);
              // among theirs, where the page opens
              setTyped("");
              if (group) set("show", "");
            }}
          />
        )}
      </FormDialog>
      <div className="list-toolbar plain">
        <SearchField value={typed} onChange={setTyped} placeholder={t("branches.filter")} />
        {named && create}
      </div>
      <div className="branches">
        <Q q={q}>
          {(d) => {
            if ("groups" in d) {
              const { default: main, quiet, ...groups } = d.groups;
              const some = OPEN.filter((g) => groups[g].total > 0);
              if (!main && !some.length && !quiet) return <Empty>{t("branches.none")}</Empty>;
              return (
                <div className="branch-grid">
                  {main && <div className="list rows">{row(main)}</div>}
                  {some.map((g, i) => (
                    <section key={g}>
                      <GroupHead
                        ctx={ctx}
                        title={t(`branches.group.${g === "active" && groups.mine.total ? "others" : g}`, { branch })}
                        count={groups[g].total}
                        says={says(g, groups[g].total)}
                        columns={i === 0}
                      >
                        {sweep(g, groups[g].total)}
                      </GroupHead>
                      <div className="list rows">
                        {groups[g].branches.map(row)}
                        {groups[g].total > groups[g].branches.length && (
                          <Link className="item branch-all" to={qs({ show: g })}>
                            {t("branches.see_all", { count: groups[g].total })} <ChevronRight size={14} aria-hidden />
                          </Link>
                        )}
                      </div>
                    </section>
                  ))}
                  {quiet > 0 && (
                    <Link className="branch-quiet" to={qs({ show: "quiet" })}>
                      <h2>
                        {t("branches.group.quiet")} <span className="section-count">{figure(quiet)}</span>
                      </h2>
                      <ChevronRight size={16} aria-hidden />
                    </Link>
                  )}
                </div>
              );
            }
            const { rows, total } = d;
            return (
              <div className="branch-grid">
                {listed.group && (
                  <Link className="branch-back" to="?">
                    <ChevronLeft size={14} aria-hidden /> {t("branches.all")}
                  </Link>
                )}
                {rows.length === 0 ? (
                  <Empty>{listed.search ? t("branches.no_match", { search: listed.search }) : t("branches.none_there")}</Empty>
                ) : (
                  <section>
                    <GroupHead
                      ctx={ctx}
                      title={listed.group ? t(`branches.group.${listed.group}`, { branch }) : t("branches.found", { count: total })}
                      count={listed.group && total}
                      says={says(listed.group, total)}
                      columns
                    >
                      {!listed.search && sweep(listed.group, total)}
                    </GroupHead>
                    <div className="list rows">{rows.map(row)}</div>
                  </section>
                )}
              </div>
            );
          }}
        </Q>
      </div>
      {(group || search) && <Pager q={q} page={page} count={q.data && "rows" in q.data ? q.data.rows.length : undefined} perPage={PER_PAGE} onPage={setPage} />}
    </div>
  );
}
