import { useMemo, useRef, useState, type KeyboardEvent } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { BookOpen, ExternalLink, FileArchive, Image, Link2, Package, Paperclip, Pencil, Plus, Tag, Trash2, Clock } from "lucide-react";
import { api, bytes, enc, plural, refLink, timeAgo, type S } from "../../api/client";
import { AS_TYPED, AuthorLink, Badge, Empty, ErrorBox, Field, FieldGroup, ListHead, Q, StateBadge } from "../../components/ui";
import { DateTimeField } from "../../components/DateField";
import { DecisionCard, useUnreleasedDecision } from "./decisions";
import { Select, Suggest } from "../../components/controls";
import { Choice, CreatePage, MarkdownField } from "../../components/Create";
import { composing } from "../../shell/platform";
import { useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import type { Ctx } from "./Project";
import { useTags } from "./Code";
import { Markdown } from "../../components/Markdown";
import { DetailHead } from "../../components/DetailHead";
import { usePageTitle } from "../../shell/title";

/** What a release's link leads to: its icon there (LinkIcon). */
const LINK_TYPES = [
  { value: "other", label: "Other" },
  { value: "package", label: "Package" },
  { value: "image", label: "Image" },
  { value: "runbook", label: "Runbook" },
];

function LinkIcon({ type }: { type: string }) {
  const Icon = type === "package" ? Package : type === "image" ? Image : type === "runbook" ? BookOpen : ExternalLink;
  return <Icon size={14} className="faint" />;
}

/** Notes, assets and sources of one release. */
function ReleaseCard({ ctx, r, single }: { ctx: Ctx; r: S["ReleaseDto"]; single?: boolean }) {
  const nav = useNavigate();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const page = `${ctx.web}/-/releases/${enc(r.tag_name)}`;
  const remove = async () => {
    if (!(await confirm({ title: `Delete the release “${r.name}”?`, body: `The tag ${r.tag_name} stays.`, action: "Delete release", danger: true }))) return;
    try {
      await api.del(`/projects/${ctx.p.id}/releases/${enc(r.tag_name)}`);
      toast.ok(`Release ${r.name} deleted`);
      qc.invalidateQueries({ queryKey: ["releases", ctx.p.id] });
      qc.invalidateQueries({ queryKey: ["tags", ctx.p.id] });
      if (single) nav(`${ctx.web}/-/releases`);
    } catch (e) {
      toast.error(e);
    }
  };
  const date = new Date(r.released_at);
  // its notes, without a first heading that only says its name again
  const notes = useMemo(() => withoutHeading(r.description_html ?? "", r.name), [r.description_html, r.name]);
  const refs = (
    <>
      <Link className="ref-chip small" to={refLink(ctx.web, "tree", r.tag_name)} title="The tag">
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
      Upcoming
    </StateBadge>
  ) : null;
  const when = (
    <span title={date.toLocaleString()}>
      {r.upcoming_release ? "Releases" : "Released"} {timeAgo(r.released_at)}
      {r.author_username && (
        <>
          {" "}
          by <AuthorLink x={{ author_username: r.author_username, author_name: r.author_name }} name />
        </>
      )}
    </span>
  );
  const facts = (
    <div className="row wrap small muted" style={{ gap: 10 }}>
      {refs}
      {upcoming}
      {when}
    </div>
  );
  const iconBtn = single ? "icon-btn bordered" : "icon-btn";
  const actions = ctx.p.can_push && (
    <div className="row" style={{ gap: 4 }}>
      <Link className={iconBtn} to={`${page}/edit`} title="Edit this release" aria-label={`Edit release ${r.name}`}>
        <Pencil size={15} />
      </Link>
      <button className={iconBtn} title="Delete this release" aria-label={`Delete release ${r.name}`} onClick={remove}>
        <Trash2 size={15} />
      </button>
    </div>
  );
  const body = (
    <>
      {r.description ? <Markdown className="markdown" html={notes} /> : null}
      <section className="release-assets" aria-label="Assets">
        <h3 className="small muted">
          Assets <span className="section-count">{r.links.length + r.sources.length}</span>
        </h3>
        <ul>
          {r.links.map((l) => (
            <li key={l.id}>
              <LinkIcon type={l.link_type} />
              <a href={l.direct_asset_url ?? l.href} rel="noopener noreferrer">
                {l.name}
              </a>
              {l.link_type !== "other" && <Badge>{l.link_type}</Badge>}
            </li>
          ))}
          {r.sources.map((s) => (
            <li key={s.format}>
              <FileArchive size={14} className="faint" />
              <a href={s.url}>Source code ({s.format})</a>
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
              <span aria-hidden="true">·</span>
              {when}
            </>
          }
          title={r.name}
          edit={ctx.p.can_push && { label: `Edit release ${r.name}`, title: "Edit this release", to: `${page}/edit` }}
          remove={ctx.p.can_push && { label: `Delete release ${r.name}`, title: "Delete this release", onClick: remove }}
        />
        <article className="card release" aria-label={`Release ${r.name}`}>
          {body}
        </article>
      </>
    );
  return (
    <article className="card release" aria-label={`Release ${r.name}`}>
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
              Upcoming
            </StateBadge>
          )}
        </div>
        <div className="row-meta">
          <span>{r.tag_name}</span>
          {r.commit && <span>{r.commit.short_id}</span>}
          {r.author_username && <span>by {r.author_username}</span>}
          <span className="row-when" title={new Date(r.released_at).toLocaleString()}>
            {timeAgo(r.released_at)}
          </span>
          <span>
            {assets} asset{assets === 1 ? "" : "s"}
          </span>
        </div>
      </div>
      <span className="row-time" title={new Date(r.released_at).toLocaleString()}>
        {timeAgo(r.released_at)}
      </span>
    </div>
  );
}

export function Releases({ ctx }: { ctx: Ctx }) {
  const q = useQuery({ queryKey: ["releases", ctx.p.id], queryFn: () => api.get<S["ReleaseDto"][]>(`/projects/${ctx.p.id}/releases?per_page=50`) });
  // newest first; an upcoming release is not the latest one out
  const latest = q.data ? (q.data.find((r) => !r.upcoming_release) ?? q.data[0]) : undefined;
  // what waits to be released comes first: the list waits for it, rather than move down when it comes
  const unreleased = useUnreleasedDecision(ctx, latest);
  return (
    <div className="stack list-page">
      <ListHead title="Releases" sub="Versions of this project: notes, files and the source at each tag.">
        {ctx.p.can_push && (
          <Link className="btn primary" to={`${ctx.web}/-/releases/new`}>
            <Plus size={14} /> New release
          </Link>
        )}
      </ListHead>
      <Q q={q} hold={unreleased.pending}>
        {(list) => {
          const rest = list.filter((r) => r !== latest);
          return (
            <>
              {unreleased.decision && <DecisionCard d={unreleased.decision} />}
              {list.length === 0 || !latest ? (
                <Empty>No releases yet.{ctx.p.can_push && " Create one from a tag, or let a pipeline make it."}</Empty>
              ) : (
                <>
                  <ReleaseCard ctx={ctx} r={latest} />
                  {rest.length > 0 && (
                    <section className="stack" style={{ gap: 8, marginTop: 10 }} aria-label="Other releases">
                      <h2 className="section-title">
                        Other releases<span className="section-count"> {rest.length}</span>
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
    </div>
  );
}

export function ReleasePage({ ctx, tag }: { ctx: Ctx; tag: string }) {
  const q = useQuery({ queryKey: ["releases", ctx.p.id, tag], queryFn: () => api.get<S["ReleaseDto"]>(`/projects/${ctx.p.id}/releases/${enc(tag)}`) });
  usePageTitle(q.data && `${q.data.name} · Release`);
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
  const enter = (e: KeyboardEvent) => {
    if (e.key !== "Enter" || composing(e)) return;
    e.preventDefault();
    if (typedLink(link)) onAdd();
  };
  return (
    <div className="release-link">
      <Field label="Link name">
        <input autoFocus value={link.name} onChange={(e) => onChange({ ...link, name: e.target.value })} onKeyDown={enter} />
      </Field>
      <Field label="URL">
        <input inputMode="url" {...AS_TYPED} value={link.url} onChange={(e) => onChange({ ...link, url: e.target.value })} onKeyDown={enter} placeholder="https://" />
      </Field>
      <FieldGroup label="Type">
        <Select label="Type" value={link.link_type} onChange={(v) => onChange({ ...link, link_type: v })} options={LINK_TYPES} />
      </FieldGroup>
      <div className="row">
        <button type="button" className="btn small" disabled={!typedLink(link)} onClick={onAdd}>
          Add link
        </button>
        <button type="button" className="btn small ghost" onClick={onCancel}>
          Cancel
        </button>
      </div>
    </div>
  );
}

function Form({ ctx, r }: { ctx: Ctx; r?: S["ReleaseDto"] }) {
  const nav = useNavigate();
  const qc = useQueryClient();
  const toast = useToast();
  const [params] = useSearchParams();
  // editing a release keeps its tag: no picker
  const tags = useTags(ctx, !r);
  const [tag, setTag] = useState(r?.tag_name ?? params.get("tag") ?? "");
  const [from, setFrom] = useState(ctx.p.default_branch ?? "main");
  const [tagMessage, setTagMessage] = useState("");
  const [name, setName] = useState(r?.name ?? "");
  const [notes, setNotes] = useState(r?.description ?? "");
  const [date, setDate] = useState(r ? toLocal(r.released_at) : "");
  const [links, setLinks] = useState<PendingLink[]>(() => (r?.links ?? []).map((l) => ({ key: `l${l.id}`, id: l.id, name: l.name, url: l.url, direct_asset_path: l.direct_asset_path, link_type: l.link_type })));
  const [adding, setAdding] = useState<NewLink | null>(null);
  const [uploading, setUploading] = useState(0);
  const [uploadError, setUploadError] = useState<unknown>(null);
  const fileInput = useRef<HTMLInputElement>(null);

  const t = tag.trim();
  const known = tags.data ?? [];
  // said once the tags are there: one that exists is not called new meanwhile
  const isNew = !r && !!t && !tags.isLoading && !known.some((x) => x.name === t);
  const taken = r ? undefined : known.find((x) => x.name === t)?.release;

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
    const all = last ? [...links, last] : links;
    if (!r) {
      await api.post(base, {
        tag_name: t,
        name: name.trim() || undefined,
        description: notes,
        ref: isNew ? from.trim() : undefined,
        tag_message: isNew ? tagMessage.trim() || undefined : undefined,
        released_at,
        links: all.map(linkBody),
      });
    } else {
      const path = `${base}/${enc(t)}`;
      // the field shows minutes: a date left as it was keeps its seconds; emptied, it is now
      const dateChanged = date !== toLocal(r.released_at);
      await api.put(path, { name: name.trim() || undefined, description: notes, released_at: dateChanged ? (released_at ?? new Date().toISOString()) : undefined });
      for (const old of r.links) if (!links.some((l) => l.id === old.id)) await api.del(`${path}/links/${old.id}`);
      for (const l of all) if (l.id == null) await api.post(`${path}/links`, linkBody(l));
    }
    qc.invalidateQueries({ queryKey: ["releases", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["tags", ctx.p.id] });
    toast.ok(r ? "Release updated" : `Release ${name.trim() || t} created`);
    nav(`${ctx.web}/-/releases/${enc(t)}`);
  };

  return (
    <CreatePage
      title={r ? `Edit ${r.name}` : "New release"}
      sub={r ? <>on tag <code>{r.tag_name}</code></> : "Name a version and attach what people need to use it."}
      action={r ? "Save changes" : "Create release"}
      ready={uploading === 0 && !tags.isLoading && !!t && !taken && (!isNew || !!from.trim())}
      submit={save}
      back={r ? `${ctx.web}/-/releases/${enc(r.tag_name)}` : `${ctx.web}/-/releases`}
      lead={
        !r && (
          <>
            <span className="create-lead-part">
              <span>Tag</span>
              {/* one of the project's tags without a release, or a new one: the site's menu, not the browser's */}
              <Suggest
                label="Tag"
                autoFocus
                value={tag}
                onChange={setTag}
                items={known.filter((x) => !x.release && x.name.toLowerCase().includes(t.toLowerCase()))}
                itemValue={(x) => x.name}
                render={(x) => x.name}
                placeholder="v1.0.0"
                empty={known.length ? "No tag without a release has it: a new one is made" : "A new tag is made"}
                loading={tags.isLoading}
              />
            </span>
            {isNew ? (
              <span className="create-lead-part">
                <span>new, made from</span>
                <input aria-label="Create the tag from" value={from} onChange={(e) => setFrom(e.target.value)} placeholder="a branch, tag or commit" {...AS_TYPED} />
              </span>
            ) : taken ? (
              <span className="error-text small">This tag already has a release: {taken}.</span>
            ) : (
              <span className="small">{t ? "a tag of the project" : "one of the project's, or a new one"}</span>
            )}
          </>
        )
      }
      side={
        <>
          {isNew && (
            <Choice label="Tag message">
              <input aria-label="Tag message" value={tagMessage} onChange={(e) => setTagMessage(e.target.value)} placeholder="Optional" />
            </Choice>
          )}
          <Choice label="Release date" hint="Now when empty; later, it shows as upcoming.">
            <DateTimeField value={date} onChange={setDate} defaultTime="00:00" />
          </Choice>
        </>
      }
    >
      <Field label="Title">
        <input className="create-name" value={name} onChange={(e) => setName(e.target.value)} placeholder={t || "v1.0.0"} />
      </Field>
      <MarkdownField projectId={ctx.p.id} label="Release notes" rows={11} value={notes} onChange={setNotes} />
      <FieldGroup label="Files and links">
        {links.length > 0 && (
          <div className="list release-files">
            {links.map((l) => (
              <div className="item" key={l.key}>
                <LinkIcon type={l.link_type} />
                <span className="grow ellipsis">
                  {l.name} {l.size != null && <span className="faint small">{bytes(l.size)}</span>}
                  {!l.url.startsWith("/-/") && <span className="faint small"> · {l.url}</span>}
                </span>
                <button type="button" className="icon-btn" aria-label={`Remove ${l.name}`} title="Remove" onClick={() => setLinks((ls) => ls.filter((x) => x.key !== l.key))}>
                  <Trash2 size={14} />
                </button>
              </div>
            ))}
          </div>
        )}
        {adding ? (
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
              <Paperclip size={13} /> Upload files
            </button>
            <button type="button" className="btn small" onClick={() => setAdding({ name: "", url: "", link_type: "other" })}>
              <Link2 size={13} /> Add a link
            </button>
            {uploading > 0 && (
              <span className="muted small" role="status">
                Uploading {plural(uploading, "file")}…
              </span>
            )}
          </div>
        )}
        <ErrorBox error={uploadError} />
        <input
          ref={fileInput}
          type="file"
          multiple
          hidden
          aria-label="Release files"
          onChange={(e) => {
            files(Array.from(e.target.files ?? []));
            e.target.value = "";
          }}
        />
      </FieldGroup>
    </CreatePage>
  );
}
