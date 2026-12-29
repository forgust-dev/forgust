import { useState } from "react";
import { Link } from "react-router-dom";
import i18next from "i18next";
import { useTranslation } from "react-i18next";
import { useQueryClient } from "../../api/query";
import { ArrowLeftRight, Download, GitBranch, GitMerge, Package, Plus, Tag, Trash2, Shield, Star } from "lucide-react";
import { api, qs, type S, compareLink, encPath, filesLink } from "../../api/client";
import { StatusIcon, statusWord } from "./ci/Status";
import { ago } from "../../words";
import { AS_TYPED, Empty, ErrorBox, Field, ListHead, Pager, Q, SearchField, useDebounced, useNamed, useListed } from "../../components/ui";
import { useToast } from "../../shell/toast";
import type { Ctx } from "./Project";
import { REFS_PER_PAGE, RefField, useBranchPage, useTagPage } from "./Code";
import { useConfirm } from "../../shell/dialog";
import { FormActions, FormDialog, useJustAdded } from "../../components/FormDialog";

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "code");

/** Subject and age of a ref's tip, for list rows. */
function Tip({ ctx, c }: { ctx: Ctx; c?: S["CommitSummary"] | null }) {
  const { t } = useTranslation("code");
  if (!c) return <span className="ref-updated" />;
  return (
    <>
      <span className="ref-updated ellipsis hide-narrow" title={c.subject}>
        {t("refs.updated", { when: ago(new Date(c.committed_at * 1000).toISOString()), name: c.author_name })}
      </span>
      <Link to={`${ctx.web}/-/commit/${c.id}`} className="sha hide-narrow" title={c.subject}>
        {c.id.slice(0, 8)}
      </Link>
    </>
  );
}

/** How far a branch is from the default one, in words: "2 ahead · 3 behind", "up to date". */
function distance(b: S["BranchDto"]) {
  if (b.ahead == null || b.behind == null) return "";
  if (b.ahead === 0 && b.behind === 0) return say("branches.up_to_date");
  return [b.ahead > 0 && say("branches.ahead", { n: b.ahead }), b.behind > 0 && say("branches.behind", { n: b.behind })].filter(Boolean).join(" · ");
}

/** Create a branch from a branch, tag or commit. */
function NewBranch({ ctx, onCreated, onCancel }: { ctx: Ctx; onCreated: (name: string) => void; onCancel: () => void }) {
  const { t } = useTranslation("code");
  const [name, setName] = useState("");
  const [from, setFrom] = useState(ctx.p.default_branch ?? "main");
  const [error, setError] = useState<unknown>(null);
  const qc = useQueryClient();
  const toast = useToast();
  return (
    <form
      className="stack"
      onSubmit={async (e) => {
        e.preventDefault();
        setError(null);
        try {
          await api.post(`${ctx.base}/branches`, { branch: name.trim(), ref: from.trim() });
          toast.ok(t("branches.created", { name: name.trim() }));
          qc.invalidateQueries({ queryKey: ["branches", ctx.p.id] });
          onCreated(name.trim());
        } catch (err) {
          setError(err);
        }
      }}
    >
      <ErrorBox error={error} />
      <Field label={t("branches.name")}>
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder="feature/my-change" {...AS_TYPED} />
      </Field>
      <Field label={t("refs.from")} hint={t("refs.from_hint")}>
        <RefField ctx={ctx} label={t("refs.from")} value={from} onChange={setFrom} />
      </Field>
      <FormActions label={t("branches.create")} disabled={!name.trim() || !from.trim()} onCancel={onCancel} />
    </form>
  );
}

export function Branches({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("code");
  const [search, setSearch] = useState("");
  const [creating, setCreating] = useState(false);
  const fresh = useJustAdded();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const term = useDebounced(search, 250);
  const [page, setPage] = useState(1);
  const q = useBranchPage(ctx, term, page);
  const listed = useListed(q, term);
  const remove = async (name: string) => {
    const ok = await confirm({
      title: t("branches.delete_title", { name }),
      body: t("branches.delete_body"),
      action: t("branches.delete"),
      danger: true,
    });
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
  return (
    <div className="stack list-page">
      <ListHead title={t("branches.title")}>{!named && create}</ListHead>
      <FormDialog open={creating} onClose={() => setCreating(false)} title={t("branches.new")}>
        {creating && (
          <NewBranch
            ctx={ctx}
            onCancel={() => setCreating(false)}
            onCreated={(name) => {
              fresh.mark(name);
              setCreating(false);
            }}
          />
        )}
      </FormDialog>
      <div className="list-toolbar plain">
        <SearchField value={search} onChange={(v) => (setSearch(v), setPage(1))} placeholder={t("branches.filter")} />
        {named && create}
      </div>
      <Q q={q}>
        {(list) =>
          list.length === 0 ? (
            <Empty>{listed ? t("branches.no_match", { search: listed }) : t("branches.none")}</Empty>
          ) : (
            <div className="list rows ref-list">
              {/* the default branch first, whatever the order */}
              {[...list].sort((a, b) => Number(b.default) - Number(a.default)).map((b) => (
                <div className={"item ref-row" + (b.default ? " ref-default" : "") + fresh.fresh(b.name)} key={b.name}>
                  <span className="row-icon faint">
                    <GitBranch size={16} />
                  </span>
                  <div className="ref-main">
                    <Link to={filesLink(ctx.web, b.name)} className="ref-name ellipsis">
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
                  <span className="ref-cells">
                  <Tip ctx={ctx} c={b.commit} />
                  <span className="ref-distance" title={b.default ? undefined : t("branches.compared", { branch: ctx.p.default_branch })}>
                    {distance(b)}
                  </span>
                  <span className="ref-ci">
                    {b.pipeline && (
                      <Link to={`${ctx.web}/-/pipelines/${b.pipeline.iid}`} title={t("branches.pipeline", { iid: b.pipeline.iid, status: statusWord(b.pipeline.status) })} aria-label={t("branches.pipeline", { iid: b.pipeline.iid, status: statusWord(b.pipeline.status) })}>
                        <StatusIcon status={b.pipeline.status} />
                      </Link>
                    )}
                  </span>
                  <span className="ref-acts">
                  <span className="ref-request">
                    {b.merge_request ? (
                      <Link className="ref-request-link" to={`${ctx.web}/-/merge_requests/${b.merge_request.iid}`} title={b.merge_request.title}>
                        <GitMerge size={13} aria-hidden /> !{b.merge_request.iid}
                      </Link>
                    ) : (
                      // nothing ahead of the default branch: nothing to merge
                      !b.default &&
                      b.ahead !== 0 &&
                      ctx.p.can_push && (
                        <Link className="btn small" to={`${ctx.web}/-/merge_requests/new?source=${encodeURIComponent(b.name)}`}>
                          <GitMerge size={13} /> {t("branches.merge_request")}
                        </Link>
                      )
                    )}
                  </span>
                  <span className="ref-slot hide-narrow">
                    {!b.default && ctx.p.default_branch && (
                      <Link className="icon-btn" to={compareLink(ctx.web, ctx.p.default_branch, b.name)} title={t("branches.compare_with", { branch: ctx.p.default_branch })} aria-label={t("commits.compare_with", { ref: b.name, base: ctx.p.default_branch })}>
                        <ArrowLeftRight size={15} />
                      </Link>
                    )}
                  </span>
                  <span className="ref-slot">
                    {!b.default && ctx.p.can_write_repository && (
                      <button className="icon-btn" title={t("edit.delete", { name: b.name })} aria-label={t("branches.delete_named", { name: b.name })} onClick={() => remove(b.name)}>
                        <Trash2 size={15} />
                      </button>
                    )}
                  </span>
                  </span>
                  </span>
                </div>
              ))}
            </div>
          )
        }
      </Q>
      <Pager q={q} page={page} count={q.data?.length} perPage={REFS_PER_PAGE} onPage={setPage} />
    </div>
  );
}

/** Create a tag, annotated when it has a message. */
function NewTag({ ctx, onCreated, onCancel }: { ctx: Ctx; onCreated: (name: string) => void; onCancel: () => void }) {
  const { t } = useTranslation("code");
  const [name, setName] = useState("");
  const [from, setFrom] = useState(ctx.p.default_branch ?? "main");
  const [message, setMessage] = useState("");
  const [error, setError] = useState<unknown>(null);
  const qc = useQueryClient();
  const toast = useToast();
  return (
    <form
      className="stack"
      onSubmit={async (e) => {
        e.preventDefault();
        setError(null);
        try {
          await api.post(`${ctx.base}/tags`, { tag_name: name.trim(), ref: from.trim(), message: message.trim() || undefined });
          toast.ok(t("tags.created", { name: name.trim() }));
          qc.invalidateQueries({ queryKey: ["tags", ctx.p.id] });
          onCreated(name.trim());
        } catch (err) {
          setError(err);
        }
      }}
    >
      <ErrorBox error={error} />
      <Field label={t("tags.name")}>
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder="v1.0.0" {...AS_TYPED} />
      </Field>
      <Field label={t("refs.from")} hint={t("refs.from_hint")}>
        <RefField ctx={ctx} label={t("refs.from")} value={from} onChange={setFrom} />
      </Field>
      <Field label={t("tags.message")} hint={t("tags.message_hint")}>
        <textarea rows={2} value={message} onChange={(e) => setMessage(e.target.value)} />
      </Field>
      <FormActions label={t("tags.create")} disabled={!name.trim() || !from.trim()} onCancel={onCancel} />
    </form>
  );
}

export function Tags({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("code");
  const [search, setSearch] = useState("");
  const [creating, setCreating] = useState(false);
  const fresh = useJustAdded();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const term = useDebounced(search, 250);
  const [page, setPage] = useState(1);
  const q = useTagPage(ctx, term, page);
  const listed = useListed(q, term);
  const remove = async (tag: S["TagDto"]) => {
    const ok = await confirm({
      title: t("tags.delete_title", { name: tag.name }),
      body: tag.release ? t("tags.delete_body_release", { release: tag.release }) : t("tags.delete_body"),
      action: t("tags.delete"),
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(`${ctx.base}/tags/${encPath(tag.name)}`);
      toast.ok(t("tags.deleted", { name: tag.name }));
      qc.invalidateQueries({ queryKey: ["tags", ctx.p.id] });
      qc.invalidateQueries({ queryKey: ["releases", ctx.p.id] });
    } catch (e) {
      toast.error(e);
    }
  };
  // the menu names the page: the button ends the filter row (useNamed)
  const named = useNamed(t("tags.title"));
  const create = ctx.p.can_write_repository && (
    <button className="btn primary" onClick={() => setCreating(true)}>
      <Plus size={14} /> {t("tags.new")}
    </button>
  );
  return (
    <div className="stack list-page">
      <ListHead title={t("tags.title")}>{!named && create}</ListHead>
      <FormDialog open={creating} onClose={() => setCreating(false)} title={t("tags.new")}>
        {creating && (
          <NewTag
            ctx={ctx}
            onCancel={() => setCreating(false)}
            onCreated={(name) => {
              fresh.mark(name);
              setCreating(false);
            }}
          />
        )}
      </FormDialog>
      <div className="list-toolbar plain">
        <SearchField value={search} onChange={(v) => (setSearch(v), setPage(1))} placeholder={t("tags.filter")} />
        {named && create}
      </div>
      <Q q={q}>
        {(list) =>
          list.length === 0 ? (
            <Empty>{listed ? t("tags.no_match", { search: listed }) : t("tags.none")}</Empty>
          ) : (
            <div className="list rows ref-list">
              {list.map((tag) => (
                <div className={"item ref-row" + fresh.fresh(tag.name)} key={tag.name}>
                  <span className="row-icon faint">
                    <Tag size={16} />
                  </span>
                  <div className="ref-main">
                    <Link to={filesLink(ctx.web, tag.name)} className="ref-name ellipsis">
                      {tag.name}
                    </Link>
                    {tag.annotated && <span className="pill">{t("tags.annotated")}</span>}
                    {tag.protected && (
                      <span className="pill ref-mark">
                        <Shield size={11} aria-hidden /> {t("tags.protected")}
                      </span>
                    )}
                    {tag.release && (
                      <Link className="pill" to={`${ctx.web}/-/releases/${encodeURIComponent(tag.name)}`} title={t("tags.release")}>
                        <Package size={11} /> <span className="ellipsis">{tag.release}</span>
                      </Link>
                    )}
                  </div>
                  <span className="ref-cells">
                  <Tip ctx={ctx} c={tag.commit} />
                  <span className="ref-acts">
                  <span className="ref-release">
                    {!tag.release && tag.can_release && (
                      <Link className="btn small" to={`${ctx.web}/-/releases/new?tag=${encodeURIComponent(tag.name)}`} aria-label={t("tags.release_new")} title={t("tags.release_hint")}>
                        <Package size={13} /> <span className="hide-narrow">{t("tags.release_new")}</span>
                      </Link>
                    )}
                  </span>
                  <div className="btn-group">
                    <a className="btn small" href={`/api/v1${ctx.base}/archive${qs({ ref: tag.name, format: "zip" })}`} title={t("refs.download", { format: "zip" })}>
                      {/* // not words: a format's name */}
                      <Download size={13} /> zip
                    </a>
                    <a className="btn small" href={`/api/v1${ctx.base}/archive${qs({ ref: tag.name, format: "tar.gz" })}`} title={t("refs.download", { format: "tar.gz" })}>
                      {/* // not words: a format's name */}
                      tar.gz
                    </a>
                  </div>
                  <span className="ref-slot">
                    {ctx.p.can_write_repository && !tag.immutable && (tag.protected ? ctx.p.can_admin : ctx.p.can_push) && (
                      <button className="icon-btn" title={t("edit.delete", { name: tag.name })} aria-label={t("tags.delete_named", { name: tag.name })} onClick={() => remove(tag)}>
                        <Trash2 size={15} />
                      </button>
                    )}
                  </span>
                  </span>
                  </span>
                </div>
              ))}
            </div>
          )
        }
      </Q>
      <Pager q={q} page={page} count={q.data?.length} perPage={REFS_PER_PAGE} onPage={setPage} />
    </div>
  );
}
