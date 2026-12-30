/* The releases: the last one whole, with its files and where it runs; under it the others, each saying what it brought. */
import { useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, queryOptions, useQuery, useQueryClient } from "../../api/query";
import { ArrowLeftRight, BookOpen, ChevronDown, ChevronLeft, ChevronRight, Clock, Download, ExternalLink, File, FileArchive, Image, Link2, Package, Paperclip, Pencil, Plus, Tag, Trash2 } from "lucide-react";
import { api, compareLink, enc, qs, refLink, type S } from "../../api/client";
import { ago, dayTime, moment, size } from "../../words";
import { AS_TYPED, AuthorLink, Empty, ErrorBox, Field, FieldGroup, ListHead, Pager, Q, ShowMore, StateBadge, useListed, useWaiting } from "../../components/ui";
import { DateTimeField } from "../../components/DateField";
import { RefField, useTagPage, useTags } from "./Code";
import { ChangeList, FirstChanges, tagAt, useCommits } from "./changes";
import { DecisionCard, latestOf, useUnreleasedDecision } from "./decisions";
import { Combobox, Select } from "../../components/controls";
import { Choice, CreatePage, MarkdownField } from "../../components/Create";
import { LongText } from "../../components/LongText";
import { composing } from "../../shell/platform";
import { useCiLive } from "../../shell/live";
import { useOneColumn } from "../../shell/media";
import { useToast } from "../../shell/toast";
import { useConfirm } from "../../shell/dialog";
import type { Ctx } from "./Project";
import { immutableReleasesQuery } from "./immutableReleases";
import { Markdown } from "../../components/Markdown";
import { DetailHead } from "../../components/DetailHead";
import { usePageTitle } from "../../shell/title";
import { Environments, NEXT, placesOf, reachQuery } from "./reach";

type Release = S["ReleaseDto"];

/** What a release's link leads to: its icon there (LinkIcon). */
const LINK_TYPES = ["other", "package", "image", "runbook"] as const;

type To = { name: string; url: string; link_type: string };
/** A file to download, rather than a page to read: one kept here, a package, or what its address names. */
const isFile = (l: To) => l.url.startsWith("/") || l.link_type === "package" || l.url.split(/[?#]/)[0].endsWith(`/${encodeURIComponent(l.name)}`);

function LinkIcon({ l }: { l: To }) {
  const { t } = useTranslation("code");
  const type = l.link_type;
  const Icon = type === "package" ? Package : type === "image" ? Image : type === "runbook" ? BookOpen : isFile(l) ? File : Link2;
  const word = type === "other" ? undefined : t(`link_type.${type as "package"}`, { defaultValue: type });
  return (
    <span className="downloads-kind" title={word} role={word && "img"} aria-label={word}>
      <Icon size={14} aria-hidden />
    </span>
  );
}

const pageOf = (ctx: Ctx, tag: string) => `${ctx.web}/-/releases/${enc(tag)}`;
/** What a release's commit is asked by: its tag, whatever branch has that name too. */
const farOf = (ctx: Ctx, tag: string) => reachQuery(ctx, { commit: `refs/tags/${tag}` });

const PER_PAGE = 50;
const listOf = (ctx: Ctx, page: number) =>
  queryOptions({
    queryKey: ["releases", ctx.p.id, "list", page],
    queryFn: () => api.get<Release[]>(`/projects/${ctx.p.id}/releases${qs({ details: true, per_page: PER_PAGE, page })}`),
  });
const releaseOf = (ctx: Ctx, tag: string) =>
  queryOptions({ queryKey: ["releases", ctx.p.id, "one", tag], queryFn: () => api.get<S["ReleaseDetail"]>(`/projects/${ctx.p.id}/releases/${enc(tag)}${qs({ details: true })}`) });

/** Delete a release, once asked: true when it is gone. */
function useDelete(ctx: Ctx) {
  const { t } = useTranslation("code");
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  return async (r: Release) => {
    const body = t(r.immutable ? "releases.delete_body_immutable" : "releases.delete_body", { tag: r.tag_name });
    if (!(await confirm({ title: t("releases.delete_title", { name: r.name }), body, action: t("releases.delete_action"), danger: true }))) return false;
    try {
      await api.del(`/projects/${ctx.p.id}/releases/${enc(r.tag_name)}`);
    } catch (e) {
      toast.error(e);
      return false;
    }
    toast.ok(t("releases.deleted", { name: r.name }));
    qc.invalidateQueries({ queryKey: ["releases", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["tags", ctx.p.id] });
    return true;
  };
}

/** Whether it is the last one, or not out yet. */
function State({ r }: { r: Release }) {
  const { t } = useTranslation("code");
  if (r.upcoming_release)
    return (
      <StateBadge tone="warn" icon={Clock}>
        {t("releases.upcoming")}
      </StateBadge>
    );
  return r.latest ? (
    <StateBadge tone="ok" icon={Tag}>
      {t("releases.latest")}
    </StateBadge>
  ) : null;
}

const TagLink = ({ ctx, tag }: { ctx: Ctx; tag: string }) => {
  const { t } = useTranslation("code");
  return (
    <Link className="ref-chip small" to={refLink(ctx.web, "tree", tag)} title={t("releases.tag")}>
      <Tag size={11} /> {tag}
    </Link>
  );
};

/** What it is made from, and who released it, when. */
function Facts({ ctx, r }: { ctx: Ctx; r: Release }) {
  const { t } = useTranslation("code");
  return (
    <>
      <TagLink ctx={ctx} tag={r.tag_name} />
      {r.commit && (
        <Link className="sha" to={`${ctx.web}/-/commit/${r.commit.id}`} title={r.commit.title}>
          {r.commit.short_id}
        </Link>
      )}
      {r.immutable && (
        <span className="badge" title={t("releases.immutable_hint")}>
          {t("releases.immutable")}
        </span>
      )}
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
    </>
  );
}

/** Its notes, without a first heading that only says its name again. */
function Notes({ r }: { r: Release }) {
  const html = useMemo(() => withoutHeading(r.description_html ?? "", r.name), [r.description_html, r.name]);
  return <Markdown className="markdown" html={html} />;
}

/** Rendered notes without their first heading when it says `name` again (the page or card heads them). */
function withoutHeading(html: string, name: string) {
  const doc = new DOMParser().parseFromString(html, "text/html");
  const first = doc.body.firstElementChild;
  if (!first || !/^H[1-3]$/.test(first.tagName) || first.textContent?.trim() !== name.trim()) return html;
  first.remove();
  return doc.body.innerHTML;
}

/** What one comes to download: its files and links, `most` of them at first, then the code at its tag. */
function Downloads({ r, most = Infinity }: { r: Release; most?: number }) {
  const { t } = useTranslation(["code", "common"]);
  const [all, setAll] = useState(false);
  // never a button for a single one
  const shown = all || r.links.length <= most + 1 ? r.links : r.links.slice(0, most);
  return (
    <section className="downloads" aria-label={t("releases.files")}>
      {r.links.length > 0 && (
        <>
          <h3>
            {t("releases.files")} <span className="section-count">{r.links.length}</span>
          </h3>
          <ul>
            {shown.map((l) => (
              <li key={l.id}>
                <a href={l.direct_asset_url ?? l.href} rel="noopener noreferrer" title={l.name}>
                  <LinkIcon l={l} />
                  <span className="ellipsis">{l.name}</span>
                  {isFile(l) ? <Download size={14} aria-hidden /> : <ExternalLink size={14} aria-hidden />}
                </a>
              </li>
            ))}
          </ul>
          {shown.length < r.links.length && <ShowMore says={t("common:more_files", { count: r.links.length - shown.length })} onClick={() => setAll(true)} />}
        </>
      )}
      {r.sources.length > 0 && (
        <p className="downloads-source">
          <FileArchive size={14} aria-hidden />
          <span className="grow">{t("releases.source_code")}</span>
          {r.sources.map((s) => (
            <a key={s.format} href={s.url} aria-label={t("releases.source", { format: s.format })}>
              {s.format}
            </a>
          ))}
        </p>
      )}
    </section>
  );
}
const hasDownloads = (r: Release) => r.links.length > 0 || r.sources.length > 0;

/** The environments a release got to, and when, or since when for one that runs it now; then those it has still to get to,
 *  with what became of the deployment that would bring it, production last. */
function Reached({ ctx, r }: { ctx: Ctx; r: Release }) {
  const { t } = useTranslation(["code", "common"]);
  const [all, setAll] = useState(false);
  const far = useQuery(farOf(ctx, r.tag_name)).data;
  if (!far?.environments.length) return null;
  const runs = new Set(r.environments.map((e) => e.id));
  const [main, others] = placesOf(far);
  const shown = all ? [...main, ...others] : main;
  const there = shown.filter((e) => e.here).sort((a, b) => (a.since ?? "").localeCompare(b.since ?? ""));
  // the server's order starts with production
  const left = shown.filter((e) => !e.here).reverse();
  return (
    <section className="reached" aria-label={t("releases.environments")}>
      <h3>{t("releases.environments")}</h3>
      <ul>
        {[...there, ...left].map((e) => {
          const next = e.next && NEXT[e.next];
          const since = e.since && dayTime(Date.parse(e.since));
          const live = e.here && since && runs.has(e.id);
          // there, and what runs there now is newer
          const replaced = e.here && since && t("releases.replaced", { when: since });
          const says = live ? t("releases.live_since", { when: since }) : e.here ? replaced : next ? t(`common:${next.says}`) : e.until ? t("common:reach.rolled_back", { when: dayTime(Date.parse(e.until)) }) : t("common:reach.not_yet");
          const tone = live ? "ok" : e.here ? undefined : (next?.tone ?? (!next && e.until ? "warn" : undefined));
          return (
            <li key={e.id} className={e.here ? undefined : "not"}>
              <Link to={`${ctx.web}/-/environments/${e.id}`}>
                <span className="ellipsis">{e.name}</span>
                {says && <span className={tone && `tone-${tone}`}>{says}</span>}
              </Link>
            </li>
          );
        })}
      </ul>
      {!all && others.length > 0 && <ShowMore says={t("common:reach.more", { count: others.length })} onClick={() => setAll(true)} />}
    </section>
  );
}

/** What it brought since the release before it, into their comparison. */
function Since({ ctx, r }: { ctx: Ctx; r: Release }) {
  const commits = useCommits();
  const b = r.brought;
  return b?.since && b.commits ? <Link to={compareLink(ctx.web, b.since, r.tag_name)}>{commits(b.commits, b.breaking, b.since)}</Link> : null;
}

/** The last release: its notes, and beside them its files and where it runs. */
function LatestCard({ ctx, r }: { ctx: Ctx; r: Release }) {
  const { t } = useTranslation("code");
  const remove = useDelete(ctx);
  const far = useQuery({ ...farOf(ctx, r.tag_name), enabled: !!r.commit && ctx.p.can_read_code }).data;
  const runs = !!far?.environments.length;
  return (
    <article className={`card release-latest${hasDownloads(r) || runs ? "" : " alone"}`} aria-label={t("releases.named", { name: r.name })}>
      <div className="release-latest-main">
        <header className="release-head">
          <div className="grow">
            <h2 className="release-title">
              <Link to={pageOf(ctx, r.tag_name)}>{r.name}</Link>
              <State r={r} />
            </h2>
            <div className="row-meta">
              <Facts ctx={ctx} r={r} />
              <Since ctx={ctx} r={r} />
            </div>
          </div>
          {r.can_change && (
            <div className="row" style={{ gap: 4 }}>
              <Link className="icon-btn" to={`${pageOf(ctx, r.tag_name)}/edit`} title={t("releases.edit")} aria-label={t("releases.edit_named", { name: r.name })}>
                <Pencil size={15} />
              </Link>
              <button className="icon-btn" title={t("releases.delete")} aria-label={t("releases.delete_named", { name: r.name })} onClick={() => remove(r)}>
                <Trash2 size={15} />
              </button>
            </div>
          )}
        </header>
        {r.description && (
          <LongText more={t("releases.all_notes")} less={t("releases.fewer_notes")}>
            <Notes r={r} />
          </LongText>
        )}
      </div>
      {(hasDownloads(r) || runs) && (
        <div className="release-latest-side">
          {hasDownloads(r) && <Downloads r={r} most={4} />}
          {runs && <Reached ctx={ctx} r={r} />}
        </div>
      )}
    </article>
  );
}

/** Whether a release's name says its tag already: "Forgust 0.16.0" for v0.16.0. */
const named = (r: Release) => r.name.toLowerCase().includes(r.tag_name.replace(/^v(?=\d)/i, "").toLowerCase());

/** Another release, in a line: what it brought, unfolded under it, and where it runs. */
function ReleaseRow({ ctx, r }: { ctx: Ctx; r: Release }) {
  const { t } = useTranslation(["code", "common"]);
  const [open, setOpen] = useState(false);
  const b = r.brought;
  const when = ago(r.released_at);
  return (
    <div className="item release-row">
      <div className="grow">
        <div className="row-title">
          <Link to={pageOf(ctx, r.tag_name)} className="ellipsis">
            {r.name}
          </Link>
          {!named(r) && <TagLink ctx={ctx} tag={r.tag_name} />}
          <State r={r} />
          {!!b?.breaking && (
            <span className="pill" title={t("common:changes.breaking_tip")}>
              {t("common:changes.breaking_n", { count: b.breaking })}
            </span>
          )}
          <Environments web={ctx.web} of={r.environments} />
        </div>
        <div className="release-says">
          {b?.changes.length ? <FirstChanges of={b.changes} /> : b && !b.since ? t("releases.first") : r.author_username && t("releases.by", { name: r.author_name || r.author_username })}
        </div>
      </div>
      {r.links.length > 0 && <span className="release-count">{t("releases.files_count", { count: r.links.length })}</span>}
      {b?.since && b.commits > 0 ? (
        <button type="button" className="btn small flow-fold" aria-expanded={open} onClick={() => setOpen(!open)}>
          {t("common:changes.commits", { count: b.commits })} <ChevronDown size={13} aria-hidden />
        </button>
      ) : (
        <span className="release-no-fold" />
      )}
      <span className="row-when" title={moment(r.released_at)}>
        {when}
      </span>
      <span className="row-time" title={moment(r.released_at)}>
        {when}
      </span>
      {open && b?.since && <ChangeList ctx={ctx} from={tagAt(b.since)} to={tagAt(r.tag_name)} />}
    </div>
  );
}

export function Releases({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["code", "common"]);
  // a deployment done, the environments of each are read again
  useCiLive(ctx.p.id);
  const [page, setPage] = useState(1);
  const newest = useQuery(listOf(ctx, 1));
  const q = useQuery({ ...listOf(ctx, page), placeholderData: keepPreviousData });
  const listed = useListed(q, page);
  const latest = latestOf(newest.data);
  // nothing is out yet: the one that comes last
  const top = latest ?? newest.data?.[0];
  const far = useWaiting(useQuery({ ...farOf(ctx, top?.tag_name ?? ""), enabled: !!top?.commit && ctx.p.can_read_code }));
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
      <Q q={q} hold={unreleased.pending || far}>
        {(list) => {
          const first = listed === 1;
          const rest = first ? list.filter((r) => r.id !== top?.id) : list;
          return (
            <>
              {first && unreleased.decision && <DecisionCard d={unreleased.decision} />}
              {list.length === 0 ? (
                <Empty>{t(ctx.p.can_push ? "releases.none_create" : "releases.none")}</Empty>
              ) : (
                <>
                  {first && top && <LatestCard key={top.id} ctx={ctx} r={top} />}
                  {rest.length > 0 && (
                    <section className="stack" style={{ gap: 8, marginTop: 10 }} aria-label={t("releases.others")}>
                      <h2 className="section-title">
                        {t("releases.others")}
                        {first && list.length < PER_PAGE && <span className="section-count"> {rest.length}</span>}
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

/** A release's page: its notes whole; beside them its files, where it got to and what it brought. */
export function ReleasePage({ ctx, tag }: { ctx: Ctx; tag: string }) {
  const { t } = useTranslation("code");
  useCiLive(ctx.p.id);
  const q = useQuery(releaseOf(ctx, tag));
  const far = useWaiting(useQuery(farOf(ctx, tag)));
  usePageTitle(q.data && t("releases.page_title", { name: q.data.name }));
  return (
    <div className="stack list-page">
      <Q q={q} hold={far}>
        {(r) => <ReleaseView ctx={ctx} r={r} />}
      </Q>
    </div>
  );
}

function ReleaseView({ ctx, r }: { ctx: Ctx; r: S["ReleaseDetail"] }) {
  const { t } = useTranslation("code");
  const nav = useNavigate();
  const remove = useDelete(ctx);
  const commits = useCommits();
  const one = useOneColumn();
  const reached = useQuery(farOf(ctx, r.tag_name)).data?.environments.length;
  const b = r.brought;
  const [files, came] = [hasDownloads(r), !!b?.since && b.commits > 0];
  // a guest may have nothing of these: the notes take the page
  const side = files || !!reached || came;
  const beside = (of: S["ReleaseName"] | null | undefined, name: "older" | "newer", icon: ReactNode) =>
    of && (
      <Link className={`btn ${name}`} to={pageOf(ctx, of.tag_name)} title={of.name} aria-label={t(`releases.${name}`, { tag: of.tag_name })}>
        {name === "older" && icon}
        <span className="ellipsis">{of.tag_name}</span>
        {name === "newer" && icon}
      </Link>
    );
  const others = (r.older || r.newer) && (
    <nav className="release-beside" aria-label={t("releases.others")}>
      {beside(r.older, "older", <ChevronLeft size={14} aria-hidden />)}
      {beside(r.newer, "newer", <ChevronRight size={14} aria-hidden />)}
    </nav>
  );
  return (
    <>
      <DetailHead
        state={
          <>
            <State r={r} />
            <Facts ctx={ctx} r={r} />
          </>
        }
        title={r.name}
        edit={r.can_change && { label: t("releases.edit_named", { name: r.name }), title: t("releases.edit"), to: `${pageOf(ctx, r.tag_name)}/edit` }}
        remove={
          r.can_change && {
            label: t("releases.delete_named", { name: r.name }),
            title: t("releases.delete"),
            onClick: async () => {
              if (await remove(r)) nav(`${ctx.web}/-/releases`);
            },
          }
        }
      />
      <div className={one || !side ? "stack" : "mr-layout with-panel"}>
        <div className="mr-main">
          {r.description ? (
            <article className="card release" aria-label={t("releases.named", { name: r.name })}>
              <Notes r={r} />
            </article>
          ) : (
            <Empty>{t("releases.no_notes")}</Empty>
          )}
          {!one && others}
        </div>
        {side && (
          <aside className="mr-aside">
            {files && (
              <div className="side-card">
                <Downloads r={r} />
              </div>
            )}
            {!!reached && (
              <div className="side-card">
                <Reached ctx={ctx} r={r} />
              </div>
            )}
            {came && b?.since && (
              <section className="side-card release-since">
                <h3>{t("releases.since", { tag: b.since })}</h3>
                <p>{commits(b.commits, b.breaking)}</p>
                <Link className="btn small" to={compareLink(ctx.web, b.since, r.tag_name)}>
                  <ArrowLeftRight size={13} aria-hidden /> {t("releases.see_changes")}
                </Link>
              </section>
            )}
          </aside>
        )}
        {one && others}
      </div>
    </>
  );
}

type PendingLink = { key: string; id?: number; name: string; url: string; direct_asset_path?: string | null; link_type: string; size?: number };

/** New release, or `tag`'s release edited. */
export function ReleaseForm({ ctx, tag }: { ctx: Ctx; tag?: string }) {
  const existing = useQuery({ ...releaseOf(ctx, tag ?? ""), enabled: !!tag });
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
                <LinkIcon l={l} />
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
