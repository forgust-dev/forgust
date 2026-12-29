import { useMemo, useRef, useState, type KeyboardEvent } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, useQuery, useQueryClient } from "../../api/query";
import { BookOpen, ExternalLink, FileArchive, Image, Link2, Package, Paperclip, Pencil, Plus, Tag, Trash2, Clock } from "lucide-react";
import { api, enc, qs, refLink, type S } from "../../api/client";
import { ago, moment, size } from "../../words";
import { AS_TYPED, AuthorLink, Badge, Empty, ErrorBox, Field, FieldGroup, ListHead, Pager, Q, StateBadge, useListed } from "../../components/ui";
import { DateTimeField } from "../../components/DateField";
import { RefField, useTagPage, useTags } from "./Code";
import { DecisionCard, useUnreleasedDecision } from "./decisions";
import { Combobox, Select } from "../../components/controls";
import { Choice, CreatePage, MarkdownField } from "../../components/Create";
import { composing } from "../../shell/platform";
import { useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import type { Ctx } from "./Project";
import { immutableReleasesQuery } from "./immutableReleases";
import { Markdown } from "../../components/Markdown";
import { DetailHead } from "../../components/DetailHead";
import { usePageTitle } from "../../shell/title";

/** What a release's link leads to: its icon there (LinkIcon). */
const LINK_TYPES = ["other", "package", "image", "runbook"] as const;

function LinkIcon({ type }: { type: string }) {
  const Icon = type === "package" ? Package : type === "image" ? Image : type === "runbook" ? BookOpen : ExternalLink;
  return <Icon size={14} className="faint" />;
}

/** Notes, assets and sources of one release. */
function ReleaseCard({ ctx, r, single }: { ctx: Ctx; r: S["ReleaseDto"]; single?: boolean }) {
  const { t } = useTranslation("code");
  const nav = useNavigate();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const page = `${ctx.web}/-/releases/${enc(r.tag_name)}`;
  const remove = async () => {
    if (!(await confirm({ title: t("releases.delete_title", { name: r.name }), body: t(r.immutable ? "releases.delete_body_immutable" : "releases.delete_body", { tag: r.tag_name }), action: t("releases.delete_action"), danger: true }))) return;
    try {
      await api.del(`/projects/${ctx.p.id}/releases/${enc(r.tag_name)}`);
      toast.ok(t("releases.deleted", { name: r.name }));
      qc.invalidateQueries({ queryKey: ["releases", ctx.p.id] });
      qc.invalidateQueries({ queryKey: ["tags", ctx.p.id] });
      if (single) nav(`${ctx.web}/-/releases`);
    } catch (e) {
      toast.error(e);
    }
  };
  // its notes, without a first heading that only says its name again
  const notes = useMemo(() => withoutHeading(r.description_html ?? "", r.name), [r.description_html, r.name]);
  const refs = (
    <>
      <Link className="ref-chip small" to={refLink(ctx.web, "tree", r.tag_name)} title={t("releases.tag")}>
        <Tag size={11} /> {r.tag_name}
      </Link>
      {r.commit && (
        <Link className="sha" to={`${ctx.web}/-/commit/${r.commit.id}`} title={r.commit.title}>
          {r.commit.short_id}
        </Link>
      )}
    </>
  );
  const upcoming = r.upcoming_release ? (
    <StateBadge tone="warn" icon={Clock}>
      {t("releases.upcoming")}
    </StateBadge>
  ) : null;
  const immutable = r.immutable ? (
    <span title={t("releases.immutable_hint")}>
      <Badge>{t("releases.immutable")}</Badge>
    </span>
  ) : null;
  const when = (
    <span title={moment(r.released_at)}>
      {r.author_username ? (
        <Trans
          t={t}
          i18nKey={r.upcoming_release ? "releases.releases_by" : "releases.released_by"}
          values={{ when: ago(r.released_at) }}
          components={{ who: <AuthorLink x={{ author_username: r.author_username, author_name: r.author_name }} name /> }}
        />
      ) : (
        t(r.upcoming_release ? "releases.releases" : "releases.released", { when: ago(r.released_at) })
      )}
    </span>
  );
  const facts = (
    <div className="row wrap small muted" style={{ gap: 10 }}>
      {refs}
      {upcoming}
      {immutable}
      {when}
    </div>
  );
  const iconBtn = single ? "icon-btn bordered" : "icon-btn";
  const actions = r.can_change && (
    <div className="row" style={{ gap: 4 }}>
      <Link className={iconBtn} to={`${page}/edit`} title={t("releases.edit")} aria-label={t("releases.edit_named", { name: r.name })}>
        <Pencil size={15} />
      </Link>
      <button className={iconBtn} title={t("releases.delete")} aria-label={t("releases.delete_named", { name: r.name })} onClick={remove}>
        <Trash2 size={15} />
      </button>
    </div>
  );
  const body = (
    <>
      {r.description ? <Markdown className="markdown" html={notes} /> : null}
      <section className="release-assets" aria-label={t("releases.assets")}>
        <h3 className="small muted">
          {t("releases.assets")} <span className="section-count">{r.links.length + r.sources.length}</span>
        </h3>
        <ul>
          {r.links.map((l) => (
            <li key={l.id}>
              <LinkIcon type={l.link_type} />
              <a href={l.direct_asset_url ?? l.href} rel="noopener noreferrer">
                {l.name}
              </a>
              {l.link_type !== "other" && <Badge>{t(`link_badge.${l.link_type as "package"}`, { defaultValue: l.link_type })}</Badge>}
            </li>
          ))}
          {r.sources.map((s) => (
            <li key={s.format}>
              <FileArchive size={14} className="faint" />
              <a href={s.url}>{t("releases.source", { format: s.format })}</a>
            </li>
          ))}
        </ul>
      </section>
    </>
  );
  // its own page: its name heads the page, the card holds its notes and assets
  if (single)
    return (
      <>
        <DetailHead
          state={
            <>
              {upcoming}
              {refs}
              {immutable}
              {when}
            </>
          }
          title={r.name}
          edit={r.can_change && { label: t("releases.edit_named", { name: r.name }), title: t("releases.edit"), to: `${page}/edit` }}
          remove={r.can_change && { label: t("releases.delete_named", { name: r.name }), title: t("releases.delete"), onClick: remove }}
        />
        <article className="card release" aria-label={t("releases.named", { name: r.name })}>
          {body}
        </article>
      </>
    );
  return (
    <article className="card release" aria-label={t("releases.named", { name: r.name })}>
      <header className="release-head">
        <div className="grow" style={{ minWidth: 0 }}>
          <h2 className="release-title">
            <Link to={page}>{r.name}</Link>
          </h2>
          {facts}
        </div>
        {actions}
      </header>
      {body}
    </article>
  );
}

/** Rendered notes without their first heading when it says `name` again (the page or card heads them). */
function withoutHeading(html: string, name: string) {
  const doc = new DOMParser().parseFromString(html, "text/html");
  const first = doc.body.firstElementChild;
  if (!first || !/^H[1-3]$/.test(first.tagName) || first.textContent?.trim() !== name.trim()) return html;
  first.remove();
  return doc.body.innerHTML;
}

/** The page's emphasized card, for those who release: what is not released yet (useUnreleasedDecision). */
/** An older release, in one line: the latest one gets the full card. */
function ReleaseRow({ ctx, r }: { ctx: Ctx; r: S["ReleaseDto"] }) {
  const { t } = useTranslation("code");
  const assets = r.links.length + r.sources.length;
  return (
    <div className="item">
      <span className="row-icon faint">
        <Package size={16} />
      </span>
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title">
          <Link to={`${ctx.web}/-/releases/${enc(r.tag_name)}`} className="ellipsis">
            {r.name}
          </Link>
          {r.upcoming_release && (
            <StateBadge tone="warn" icon={Clock}>
              {t("releases.upcoming")}
            </StateBadge>
          )}
        </div>
        <div className="row-meta">
          <span>{r.tag_name}</span>
          {r.immutable && <span>{t("releases.immutable")}</span>}
          {r.commit && <span>{r.commit.short_id}</span>}
          {r.author_username && <span>{t("releases.by", { name: r.author_username })}</span>}
          <span className="row-when" title={moment(r.released_at)}>
            {ago(r.released_at)}
          </span>
          <span>{t("releases.assets_count", { count: assets })}</span>
        </div>
      </div>
      <span className="row-time" title={moment(r.released_at)}>
        {ago(r.released_at)}
      </span>
    </div>
  );
}

const PER_PAGE = 50;

export function Releases({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["code", "common"]);
  const [page, setPage] = useState(1);
  const read = (n: number) => ({
    // the first page is the Overview's too
    queryKey: n === 1 ? ["releases", ctx.p.id] : ["releases", ctx.p.id, "page", n],
    queryFn: () => api.get<S["ReleaseDto"][]>(`/projects/${ctx.p.id}/releases${qs({ per_page: PER_PAGE, page: n })}`),
  });
  const newest = useQuery(read(1));
  const q = useQuery({ ...read(page), placeholderData: keepPreviousData });
  const listed = useListed(q, page);
  // newest first; an upcoming release is not the latest one out
  const latest = newest.data?.find((r) => !r.upcoming_release) ?? newest.data?.[0];
  // what waits to be released comes first: the list waits for it, rather than move down when it comes
  const unreleased = useUnreleasedDecision(ctx, latest);
  return (
    <div className="stack list-page">
      <ListHead title={t("releases.title")} sub={t("releases.sub")}>
        {ctx.p.can_push && (
          <Link className="btn primary" to={`${ctx.web}/-/releases/new`}>
            <Plus size={14} /> {t("releases.new")}
          </Link>
        )}
      </ListHead>
      <Q q={q} hold={unreleased.pending}>
        {(list) => {
          const rest = list.filter((r) => r.id !== latest?.id);
          return (
            <>
              {listed === 1 && unreleased.decision && <DecisionCard d={unreleased.decision} />}
              {list.length === 0 ? (
                <Empty>{t(ctx.p.can_push ? "releases.none_create" : "releases.none")}</Empty>
              ) : (
                <>
                  {listed === 1 && latest && <ReleaseCard ctx={ctx} r={latest} />}
                  {rest.length > 0 && (
                    <section className="stack" style={{ gap: 8, marginTop: 10 }} aria-label={t("releases.others")}>
                      <h2 className="section-title">
                        {t("releases.others")}{listed === 1 && list.length < PER_PAGE && <span className="section-count"> {rest.length}</span>}
                      </h2>
                      <div className="list rows">
                        {rest.map((r) => (
                          <ReleaseRow key={r.id} ctx={ctx} r={r} />
                        ))}
                      </div>
                    </section>
                  )}
                </>
              )}
            </>
          );
        }}
      </Q>
      <Pager q={q} page={page} count={q.data?.length} perPage={PER_PAGE} onPage={setPage} labels={[t("common:pager.newer"), t("common:pager.older")]} />
      {!unreleased.pending && unreleased.showAgain && (
        <p className="small muted" style={{ margin: 0 }}>
          {t("releases.reminder_off")}{" "}
          <button type="button" className="link-btn" onClick={unreleased.showAgain}>
            {t("releases.reminder_on")}
          </button>
        </p>
      )}
    </div>
  );
}

export function ReleasePage({ ctx, tag }: { ctx: Ctx; tag: string }) {
  const { t } = useTranslation("code");
  const q = useQuery({ queryKey: ["releases", ctx.p.id, tag], queryFn: () => api.get<S["ReleaseDto"]>(`/projects/${ctx.p.id}/releases/${enc(tag)}`) });
  usePageTitle(q.data && t("releases.page_title", { name: q.data.name }));
  return (
    <div className="stack list-page">
      <Q q={q}>{(r) => <ReleaseCard ctx={ctx} r={r} single />}</Q>
    </div>
  );
}

type PendingLink = { key: string; id?: number; name: string; url: string; direct_asset_path?: string | null; link_type: string; size?: number };

/** New release, or `tag`'s release edited. */
export function ReleaseForm({ ctx, tag }: { ctx: Ctx; tag?: string }) {
  const existing = useQuery({
    queryKey: ["releases", ctx.p.id, tag],
    queryFn: () => api.get<S["ReleaseDto"]>(`/projects/${ctx.p.id}/releases/${enc(tag!)}`),
    enabled: !!tag,
  });
  if (tag) return <Q q={existing}>{(r) => <Form ctx={ctx} r={r} />}</Q>;
  return <Form ctx={ctx} />;
}

function toLocal(iso: string) {
  const d = new Date(iso);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

type NewLink = { name: string; url: string; link_type: string };
/** A link typed whole, as it goes among the others; null while it is not. */
const typedLink = (l: NewLink | null): PendingLink | null => (l && l.name.trim() && l.url.trim() ? { ...l, key: `n${Date.now()}`, name: l.name.trim(), url: l.url.trim() } : null);

/** A link to add among a release's files, in its form: Enter adds it, and does not send the release. */
function AddLink({ link, onChange, onAdd, onCancel }: { link: NewLink; onChange: (l: NewLink) => void; onAdd: () => void; onCancel: () => void }) {
  const { t } = useTranslation(["code", "common"]);
  const enter = (e: KeyboardEvent) => {
    if (e.key !== "Enter" || composing(e)) return;
    e.preventDefault();
    if (typedLink(link)) onAdd();
  };
  return (
    <div className="release-link">
      <Field label={t("link_form.name")}>
        <input autoFocus value={link.name} onChange={(e) => onChange({ ...link, name: e.target.value })} onKeyDown={enter} />
      </Field>
      <Field label={t("link_form.url")}>
        <input inputMode="url" {...AS_TYPED} value={link.url} onChange={(e) => onChange({ ...link, url: e.target.value })} onKeyDown={enter} placeholder="https://" />
      </Field>
      <FieldGroup label={t("link_form.type")}>
        <Select label={t("link_form.type")} value={link.link_type} onChange={(v) => onChange({ ...link, link_type: v })} options={LINK_TYPES.map((value) => ({ value, label: t(`link_type.${value}`) }))} />
      </FieldGroup>
      <div className="row">
        <button type="button" className="btn small" disabled={!typedLink(link)} onClick={onAdd}>
          {t("link_form.add")}
        </button>
        <button type="button" className="btn small ghost" onClick={onCancel}>
          {t("common:actions.cancel")}
        </button>
      </div>
    </div>
  );
}

function Form({ ctx, r }: { ctx: Ctx; r?: S["ReleaseDto"] }) {
  const { t } = useTranslation("code");
  const nav = useNavigate();
  const qc = useQueryClient();
  const toast = useToast();
  const [params] = useSearchParams();
  const [tag, setTag] = useState(r?.tag_name ?? params.get("tag") ?? "");
  // the list to choose from, and the tag of that very name: a project may have more of them than its
  // list holds (editing a release keeps its tag: no picker)
  const all = useTags(ctx, { enabled: !r, later: true });
  const named = tag.trim();
  const tags = useTagPage(ctx, named, 1, !r && !!named);
  const [from, setFrom] = useState(ctx.p.default_branch ?? "main");
  const [tagMessage, setTagMessage] = useState("");
  const [name, setName] = useState(r?.name ?? "");
  const [notes, setNotes] = useState(r?.description ?? "");
  const [date, setDate] = useState(r ? toLocal(r.released_at) : "");
  const [links, setLinks] = useState<PendingLink[]>(() => (r?.links ?? []).map((l) => ({ key: `l${l.id}`, id: l.id, name: l.name, url: l.url, direct_asset_path: l.direct_asset_path, link_type: l.link_type })));
  // what it had as the form opened: a link that came since (the SBOM's) is not one taken out here
  const [had] = useState(r?.links ?? []);
  const [adding, setAdding] = useState<NewLink | null>(null);
  const [uploading, setUploading] = useState(0);
  const [uploadError, setUploadError] = useState<unknown>(null);
  const fileInput = useRef<HTMLInputElement>(null);

  // it keeps the files it has; a new one will, where the project says so
  const locked = !!r?.immutable;
  const willLock = useQuery({ ...immutableReleasesQuery(ctx.p.id), enabled: !r }).data?.enabled;

  const known = tags.data ?? [];
  // said once the tags of that name are there: one that exists is not called new meanwhile
  const looking = !r && (tags.isPlaceholderData || tags.isLoading);
  const isNew = !r && !!named && !looking && !known.some((x) => x.name === named);
  const taken = r ? undefined : known.find((x) => x.name === named)?.release;

  const files = async (list: File[]) => {
    setUploadError(null);
    for (const f of list) {
      setUploading((n) => n + 1);
      try {
        const u = await api.upload(ctx.p.id, f);
        setLinks((ls) => [...ls, { key: `u${u.id}`, name: u.alt, url: u.full_path, direct_asset_path: `/${u.alt}`, link_type: "other", size: u.size }]);
      } catch (e) {
        setUploadError(e);
      } finally {
        setUploading((n) => n - 1);
      }
    }
  };

  const linkBody = (l: PendingLink) => ({ name: l.name, url: l.url, direct_asset_path: l.direct_asset_path || undefined, link_type: l.link_type });
  const released_at = useMemo(() => (date ? new Date(date).toISOString() : undefined), [date]);

  const save = async () => {
    const base = `/projects/${ctx.p.id}/releases`;
    // a link typed whole goes with it, "Add link" clicked or not
    const last = typedLink(adding);
    const every = last ? [...links, last] : links;
    if (!r) {
      await api.post(base, {
        tag_name: named,
        name: name.trim() || undefined,
        description: notes,
        ref: isNew ? from.trim() : undefined,
        tag_message: isNew ? tagMessage.trim() || undefined : undefined,
        released_at,
        links: every.map(linkBody),
      });
    } else {
      const path = `${base}/${enc(named)}`;
      // the field shows minutes: a date left as it was keeps its seconds; emptied, it is now
      const dateChanged = date !== toLocal(r.released_at);
      await api.put(path, { name: name.trim() || undefined, description: notes, released_at: dateChanged ? (released_at ?? new Date().toISOString()) : undefined });
      for (const old of had) if (!links.some((l) => l.id === old.id)) await api.del(`${path}/links/${old.id}`);
      for (const l of every) if (l.id == null) await api.post(`${path}/links`, linkBody(l));
    }
    qc.invalidateQueries({ queryKey: ["releases", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["tags", ctx.p.id] });
    toast.ok(r ? t("release_form.updated") : t("release_form.created", { name: name.trim() || named }));
    nav(`${ctx.web}/-/releases/${enc(named)}`);
  };

  return (
    <CreatePage
      title={r ? t("edit.edit", { name: r.name }) : t("releases.new")}
      sub={r ? <Trans t={t} i18nKey="release_form.on_tag" values={{ tag: r.tag_name }} components={{ code: <code /> }} /> : t("release_form.sub")}
      action={t(r ? "release_form.save" : "release_form.create")}
      ready={uploading === 0 && !looking && !!named && !taken && (!isNew || !!from.trim())}
      submit={save}
      back={r ? `${ctx.web}/-/releases/${enc(r.tag_name)}` : `${ctx.web}/-/releases`}
      lead={
        !r && (
          <>
            <span className="create-lead-part">
              <span>{t("release_form.tag")}</span>
              {/* one of the project's tags without a release, or a new one, by what is typed there */}
              <Combobox
                className="ref-picker"
                label={t("release_form.tag")}
                autoFocus
                value={tag}
                onChange={setTag}
                options={(all.data ?? []).filter((x) => !x.release && x.can_release).map((x) => ({ value: x.name, label: x.name, group: t("release_form.unreleased") }))}
                typed={(q) => {
                  const there = all.data?.find((x) => x.name === q);
                  return { value: q, label: q, group: t(!there ? "release_form.new_tag" : there.release ? "release_form.released" : "release_form.existing") };
                }}
                placeholder={t("release_form.choose_tag")}
                filter={t("release_form.find_tag")}
                none={t("release_form.type_tag")}
              />
            </span>
            {isNew ? (
              <span className="create-lead-part">
                <span>{t("release_form.new_from")}</span>
                <RefField ctx={ctx} label={t("release_form.from")} value={from} onChange={setFrom} />
              </span>
            ) : taken ? (
              <span className="error-text small">{t("release_form.taken", { name: taken })}</span>
            ) : (
              <span className="small">{!looking && t(named ? "release_form.tag_known" : "release_form.tag_any")}</span>
            )}
          </>
        )
      }
      side={
        <>
          {isNew && (
            <Choice label={t("release_form.tag_message")}>
              <input aria-label={t("release_form.tag_message")} value={tagMessage} onChange={(e) => setTagMessage(e.target.value)} placeholder={t("release_form.optional")} />
            </Choice>
          )}
          <Choice label={t("release_form.date")} hint={t("release_form.date_hint")}>
            <DateTimeField value={date} onChange={setDate} defaultTime="00:00" />
          </Choice>
        </>
      }
    >
      <Field label={t("release_form.title")}>
        <input className="create-name" value={name} onChange={(e) => setName(e.target.value)} placeholder={named || "v1.0.0"} />
      </Field>
      <MarkdownField projectId={ctx.p.id} label={t("release_form.notes")} rows={11} value={notes} onChange={setNotes} />
      <FieldGroup label={t("release_form.files")}>
        {links.length > 0 && (
          <div className="list release-files">
            {links.map((l) => (
              <div className="item" key={l.key}>
                <LinkIcon type={l.link_type} />
                <span className="grow ellipsis">
                  {l.name} {l.size != null && <span className="faint small">{size(l.size)}</span>}
                  {!l.url.startsWith("/-/") && <span className="faint small"> · {l.url}</span>}
                </span>
                {!locked && (
                  <button type="button" className="icon-btn" aria-label={t("release_form.remove_named", { name: l.name })} title={t("release_form.remove")} onClick={() => setLinks((ls) => ls.filter((x) => x.key !== l.key))}>
                    <Trash2 size={14} />
                  </button>
                )}
              </div>
            ))}
          </div>
        )}
        {(locked || willLock) && (
          <p className="small muted" style={{ margin: 0 }}>
            {t(locked ? "release_form.locked" : "release_form.will_lock")}
          </p>
        )}
        {!locked &&
          (adding ? (
            <AddLink
              link={adding}
              onChange={setAdding}
              onAdd={() => {
                const l = typedLink(adding);
                if (l) setLinks((ls) => [...ls, l]);
                setAdding(null);
              }}
              onCancel={() => setAdding(null)}
            />
          ) : (
            <div className="row">
              <button type="button" className="btn small" onClick={() => fileInput.current?.click()}>
                <Paperclip size={13} /> {t("release_form.upload")}
              </button>
              <button type="button" className="btn small" onClick={() => setAdding({ name: "", url: "", link_type: "other" })}>
                <Link2 size={13} /> {t("release_form.add_link")}
              </button>
              {uploading > 0 && (
                <span className="muted small" role="status">
                  {t("release_form.uploading", { count: uploading })}
                </span>
              )}
            </div>
          ))}
        <ErrorBox error={uploadError} />
        <input
          ref={fileInput}
          type="file"
          multiple
          hidden
          aria-label={t("release_form.file_input")}
          onChange={(e) => {
            files(Array.from(e.target.files ?? []));
            e.target.value = "";
          }}
        />
      </FieldGroup>
    </CreatePage>
  );
}
