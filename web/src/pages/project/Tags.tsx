/* The tags, version after version: what each one brought (how many commits, drawn as features, fixes and the rest),
 * which one is the last, where it runs, its release and its source. What a version brought is counted by the server from
 * the version before it, by number (`graph/versions`), and comes after the rows, in the room they keep for it. */
import { useState } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { ArrowLeftRight, ChevronDown, Download, GitCommitHorizontal, Package, Plus, Rocket, Shield, Trash2 } from "lucide-react";
import { api, compareLink, encPath, filesLink, qs, refLink, type S } from "../../api/client";
import { keepPreviousData, useQuery, useQueryClient } from "../../api/query";
import { Menu, RowActions, type MenuItem } from "../../components/controls";
import { FormActions, FormDialog, useJustAdded } from "../../components/FormDialog";
import { useListAddress } from "../../components/listAddress";
import { AS_TYPED, Empty, ErrorBox, Field, ListHead, Pager, Q, SearchField, useListed, useNamed } from "../../components/ui";
import { useConfirm } from "../../shell/dialog";
import { useRefsLive } from "../../shell/live";
import { useToast } from "../../shell/toast";
import { day, listed as inWords, moment } from "../../words";
import { RefField } from "./Code";
import type { Ctx } from "./Project";
import { Environments } from "./reach";

type Tagged = S["TagDto"];
type Version = S["GraphVersion"];
const PER_PAGE = 40;

/** Create a tag on a branch or a commit; a message makes an annotated tag. */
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

/** What a version is made of, in its order: a tone each, the same in every bar and in its key. */
const PARTS = ["features", "fixes", "others"] as const;

/** What it brought, as wide as it is many next to the page's biggest (`most`). */
function Brought({ v, most }: { v: Version; most: number }) {
  const { t } = useTranslation("code");
  const says = inWords(PARTS.filter((part) => v[part] > 0).map((part) => t(`tags.${part}`, { count: v[part] })));
  return (
    <span className="version-bar" role="img" aria-label={says} title={says} style={{ width: `${(v.commits / most) * 100}%` }}>
      {PARTS.map((part) => v[part] > 0 && <i key={part} className={part} style={{ flexGrow: v[part] }} />)}
    </span>
  );
}

/** What the tones of the bars say. */
function Key() {
  const { t } = useTranslation("code");
  return (
    <span className="version-key">
      {PARTS.map((part) => (
        <span key={part}>
          <i className={`dot ${part}`} /> {t(`tags.key.${part}`)}
        </span>
      ))}
    </span>
  );
}

/** How many commits it brought, into all of them, and how many of its changes break something. `since`: what they come
 *  after, where the version under it is another one. */
function Came({ ctx, v, since }: { ctx: Ctx; v: Version; since: boolean }) {
  const { t } = useTranslation(["code", "common"]);
  const commits = since && v.since ? t("tags.commits_since", { count: v.commits, version: v.since }) : t("tags.commits", { count: v.commits });
  return (
    <>
      <Link to={v.since ? compareLink(ctx.web, v.since, v.name) : refLink(ctx.web, "commits", v.name)}>{commits}</Link>
      {v.breaking > 0 && <span className="version-breaks">{t("common:changes.breaking_n", { count: v.breaking })}</span>}
    </>
  );
}

/** Where it runs: in production, a state; elsewhere, as on the commits page. */
function RunsIn({ web, of }: { web: string; of: S["GraphEnvironment"][] }) {
  const { t } = useTranslation("code");
  const main = of.filter((e) => e.tier === "production");
  return (
    <>
      {main.map((e) => (
        <Link key={e.id} className="state tone-ok" to={`${web}/-/environments/${e.id}`} title={moment(e.deployed_at)}>
          <Rocket size={13} aria-hidden /> {t("tags.runs_in", { name: e.name })}
        </Link>
      ))}
      <Environments web={web} of={of.filter((e) => e.tier !== "production")} most={2} />
    </>
  );
}

/** The source of a tag, as an archive. */
function Source({ ctx, name }: { ctx: Ctx; name: string }) {
  const { t } = useTranslation("code");
  const items: MenuItem[] = ["zip", "tar.gz"].map((format) => ({ label: format, href: `/api/v1${ctx.base}/archive${qs({ ref: name, format })}` })); // not words: formats
  return (
    <Menu
      items={items}
      trigger={
        <button type="button" className="btn small version-source" aria-label={t("tags.source_of", { name })} title={t("tags.source_hint")}>
          <Download size={13} /> <span>{t("tags.source")}</span> <ChevronDown size={13} />
        </button>
      }
    />
  );
}

type Row = { ctx: Ctx; tag: Tagged; /** What it brought, and whether that is still to come. */ v?: Version; waits: boolean; most: number; /** The tag of the next row. */ under?: string; fresh: string; onDelete: (tag: Tagged) => void };
/** A tag: its name and where it runs, what it brought, its release and its day. */
function TagRow({ ctx, tag, v, waits, most, under, fresh, onDelete }: Row) {
  const { t } = useTranslation("code");
  const { web, p } = ctx;
  const release = `${web}/-/releases/new?tag=${encodeURIComponent(tag.name)}`;
  const makes = !tag.release && tag.can_release;
  const items: MenuItem[] = [];
  if (makes && !tag.latest) items.push({ label: t("tags.release_new"), icon: <Package size={14} />, to: release });
  if (v?.since) items.push({ label: t("branches.compare_with", { branch: v.since }), icon: <ArrowLeftRight size={14} />, to: compareLink(web, v.since, tag.name) });
  if (tag.commit) items.push({ label: t("tags.commit"), icon: <GitCommitHorizontal size={14} />, to: `${web}/-/commit/${tag.commit.id}` });
  if (p.can_write_repository && !tag.immutable && (tag.protected ? p.can_admin : p.can_push)) {
    if (items.length) items.push("separator");
    items.push({ label: t("tags.delete"), icon: <Trash2 size={14} />, danger: true, onSelect: () => onDelete(tag) });
  }
  return (
    <li className={`version${tag.notable ? "" : " minor"}${tag.latest ? " latest" : ""}${fresh}`}>
      <span className="version-node" />
      <div className="version-says">
        <div className="ref-main">
          <Link to={filesLink(web, tag.name)} className="version-name">
            {tag.name}
          </Link>
          {tag.latest && <span className="pill ref-mark">{t("tags.latest")}</span>}
          {tag.protected && (
            <span className="pill ref-mark">
              <Shield size={11} aria-hidden /> {t("tags.protected")}
            </span>
          )}
          <RunsIn web={web} of={tag.environments ?? []} />
          {(v || waits) && <span className="version-came">{v && <Came ctx={ctx} v={v} since={v.since !== under} />}</span>}
        </div>
        <div className="row-meta">
          {tag.release && (
            <Link className="version-release" to={`${web}/-/releases/${encodeURIComponent(tag.name)}`} title={t("tags.release")}>
              <Package size={13} aria-hidden /> {tag.release}
            </Link>
          )}
          <span title={moment(tag.created_at)}>{day(tag.created_at)}</span>
        </div>
      </div>
      <span className="version-room">{v?.since && <Brought v={v} most={most} />}</span>
      <span className="version-acts">
        {makes && tag.latest && (
          <Link className="btn small" to={release} title={t("tags.release_hint")}>
            <Package size={13} /> {t("tags.release_new")}
          </Link>
        )}
        <Source ctx={ctx} name={tag.name} />
        {items.length > 0 && <RowActions name={tag.name} items={items} />}
      </span>
    </li>
  );
}

export function Tags({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("code");
  const { search, typed, setTyped, page, setPage } = useListAddress();
  const [creating, setCreating] = useState(false);
  const fresh = useJustAdded();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const asked = { search, page };
  const which = qs({ search, page, per_page: PER_PAGE, details: true });
  const q = useQuery({
    queryKey: ["tags", ctx.p.id, "page", "rows", asked],
    queryFn: () => api.get<Tagged[]>(`${ctx.base}/tags${which}`),
    placeholderData: keepPreviousData,
  });
  const versions = useQuery({
    queryKey: ["tags", ctx.p.id, "page", "versions", asked],
    queryFn: () => api.get<S["GraphVersions"]>(`${ctx.base}/graph/versions${which}`),
    placeholderData: keepPreviousData,
  });
  useRefsLive(ctx.p.id, "tags");
  const listed = useListed(q, search);
  const remove = async (tag: Tagged) => {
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
  const waits = versions.isLoading || versions.isPlaceholderData;
  const told = new Map(versions.data?.versions.map((v) => [v.name, v]));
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
        <SearchField value={typed} onChange={setTyped} placeholder={t("tags.filter")} />
        {named && create}
      </div>
      <Q q={q}>
        {(list) => {
          if (list.length === 0) return <Empty>{listed ? t("tags.no_match", { search: listed }) : t("tags.none")}</Empty>;
          const its = list.map((tag) => told.get(tag.name));
          const drawn = its.filter((v) => v?.since);
          const most = Math.max(1, ...drawn.map((v) => v!.commits));
          // all of one grey, the bars say how many and nothing of what
          const key = drawn.some((v) => v!.features + v!.fixes > 0) && <Key />;
          // what comes after the last version, over it
          const next = !listed && list.some((tag) => tag.latest) && (waits || versions.data?.next);
          return (
            <div className="list versions-box">
              <ol className="versions">
                {next && (
                  <li className="version next">
                    <span className="version-node" />
                    <div className="version-says">
                      <div className="ref-main">
                        <strong className="version-name">{t("tags.next")}</strong>
                        <span className="version-came">
                          {next !== true && (next.commits > 0 ? <Came ctx={ctx} v={next} since /> : t("tags.nothing_new", { version: next.since }))}
                        </span>
                      </div>
                    </div>
                    {key}
                  </li>
                )}
                {list.map((tag, i) => (
                  <TagRow key={tag.name} ctx={ctx} tag={tag} v={its[i]} waits={waits && /\d/.test(tag.name)} most={most} under={list[i + 1]?.name} fresh={fresh.fresh(tag.name)} onDelete={remove} />
                ))}
              </ol>
              {!next && key && <div className="version-foot">{key}</div>}
            </div>
          );
        }}
      </Q>
      <Pager q={q} page={page} count={q.data?.length} perPage={PER_PAGE} onPage={setPage} />
    </div>
  );
}
