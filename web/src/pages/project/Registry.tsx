import { useState, type ReactNode } from "react";
import { keepPreviousData, queryOptions, useAhead, useMutation, useQuery, useQueryClient } from "../../api/query";
import { CalendarDays, Container, Copy, Cpu, FolderOpen, Hash, KeyRound, Network, Package, Tag, Terminal, Trash2, UserRound, Weight, type LucideIcon } from "lucide-react";
import { Link, useNavigate } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { api, enc, qs, type S } from "../../api/client";
import { ago, moment, size } from "../../words";
import { AS_TYPED, Commands, CopyIcon, Empty, ErrorBox, Field, ListHead, NotFound, Pager, Q, SearchField, Section, useCopy, useDebounced, useListed, UserLink } from "../../components/ui";
import { DetailHead } from "../../components/DetailHead";
import type { Ctx } from "./Project";
import { useListAddress } from "../../components/listAddress";
import { giveAccessLink } from "../../machineAccessLink";
import { imageName, imageQuery } from "../../prefetch";
import { useConfirm } from "../../shell/dialog";
import { useToast } from "../../shell/toast";
import { useProjectEvents } from "../../shell/live";
import { usePageTitle } from "../../shell/title";
import { Segmented, Select, Switch } from "../../components/controls";
import { SaveRow, useSaved } from "../../components/settings";

type Repo = S["ImageRepository"];
type ImageTag = S["ImageTag"];

/** Everything read of a project's images is under this key: a push or a deletion reads it again. */
const images = (ctx: Ctx) => ["registry", ctx.p.id];
const at = (ctx: Ctx, repo?: number, tag?: string) => `${ctx.web}/-/container_registry${repo ? `/${repo}` : ""}${tag ? `/${enc(tag)}` : ""}`;

const pullOf = (reference: string) => `docker pull ${reference}`; // not words: a command
/** The commands that pull it, whole: only a public project's images are pulled without signing in. */
const pullLines = (ctx: Ctx, reference: string) => (ctx.p.visibility === "public" ? "" : `docker login ${reference.split("/")[0]}\n`) + pullOf(reference); // not words: commands

/** `container_registry`, `container_registry/<image>` and `container_registry/<image>/<tag>`. */
export function RegistryRoute({ ctx, more }: { ctx: Ctx; more: string[] }) {
  const qc = useQueryClient();
  useProjectEvents(ctx.p.id, (ev) => {
    if (ev.type === "registry") qc.invalidateQueries({ queryKey: images(ctx) });
  });
  if (more.length === 0) return <Images ctx={ctx} />;
  if (!/^\d+$/.test(more[0]) || more.length > 2) return <NotFound />;
  const id = Number(more[0]);
  return more[1] ? <TagPage key={more[1]} ctx={ctx} id={id} name={more[1]} /> : <ImagePage key={id} ctx={ctx} id={id} />;
}

/** The project's container images (ADR-0022): how to push one, the images, cleanup. */
function Images({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["project", "nav"]);
  const q = useQuery({ queryKey: images(ctx), queryFn: () => api.get<S["RegistryInfo"]>(`/projects/${ctx.p.id}/registry`) });
  useAhead(ctx.p.can_admin && cleanupOf(ctx));
  return (
    <div className="stack list-page">
      <ListHead title={t("nav:menu.container_registry")} sub={t("registry.sub")}>
        {ctx.p.can_admin && !ctx.p.archived && q.data?.enabled && (
          <Link className="btn" to={giveAccessLink(ctx.web, "pull_images")}>
            <KeyRound size={14} /> {t("registry.from_server")}
          </Link>
        )}
      </ListHead>
      <Q q={q}>
        {(info) =>
          !info.enabled ? (
            <Empty>{t("registry.off")}</Empty>
          ) : (
            <>
              {info.repositories.length === 0 ? (
                <Empty>
                  <Container size={28} />
                  <p>{ctx.p.archived ? t("registry.empty_archived") : t("registry.empty", { image: "$CI_REGISTRY_IMAGE" })}</p>
                </Empty>
              ) : (
                <div className="list rows">
                  {info.repositories.map((r) => (
                    <ImageRow key={r.id} ctx={ctx} repo={r} host={info.host} />
                  ))}
                </div>
              )}
              {!ctx.p.archived && <HowTo info={info} />}
              {ctx.p.can_admin && <CleanupPolicy ctx={ctx} />}
            </>
          )
        }
      </Q>
    </div>
  );
}

/** How to push an image: open while there is none, which the page then says to push. */
function HowTo({ info }: { info: S["RegistryInfo"] }) {
  const { t } = useTranslation("project");
  // not words: commands
  const lines = [`docker login ${info.host}`, `docker build -t ${info.image} .`, `docker push ${info.image}`];
  return (
    <details className="card registry-howto" open={info.repositories.length === 0}>
      <summary>{t("registry.push")}</summary>
      <p className="small muted">{t("registry.how", { user: "$CI_REGISTRY_USER", password: "$CI_REGISTRY_PASSWORD" })}</p>
      <Commands text={lines.join("\n")} />
    </details>
  );
}

/** A tag, leading to its page. */
function TagChip({ to, name, title, small }: { to: string; name: string; title?: string; small?: boolean }) {
  return (
    <Link className={small ? "ref-chip small registry-tag" : "ref-chip registry-tag"} to={to} title={title}>
      <Tag size={small ? 11 : 12} />
      <span className="ellipsis">{name}</span>
    </Link>
  );
}

/** Of the tags on the image pushed last, those a row names, before how many more. */
const CHIPS = 3;

function ImageRow({ ctx, repo, host }: { ctx: Ctx; repo: Repo; host: string }) {
  const { t } = useTranslation("project");
  const path = repo.location.slice(host.length + 1);
  const cut = path.lastIndexOf("/") + 1;
  return (
    <section className="item" aria-label={t("registry.image", { name: path })}>
      <span className="row-icon faint">{repo.newest_is_image ? <Container size={16} /> : <Package size={16} />}</span>
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title">
          <Link to={at(ctx, repo.id)} className="registry-path">
            <span className="registry-place">{path.slice(0, cut)}</span>
            {path.slice(cut)}
          </Link>
        </div>
        <div className="row-meta">
          {repo.newest_tags.slice(0, CHIPS).map((name) => (
            <TagChip key={name} to={at(ctx, repo.id, name)} name={name} small />
          ))}
          {repo.newest_tags.length > CHIPS && (
            <Link className="pill" to={at(ctx, repo.id)} title={repo.newest_tags.slice(CHIPS).join(", ")}>
              +{repo.newest_tags.length - CHIPS}
            </Link>
          )}
          <span>{t("registry.tags", { count: repo.tags_count })}</span>
          <span>{size(repo.size)}</span>
          {repo.updated_at && <span className="row-when">{t("registry.pushed", { when: ago(repo.updated_at) })}</span>}
        </div>
      </div>
      {repo.updated_at && (
        <span className="row-time" title={moment(repo.updated_at)}>
          {ago(repo.updated_at)}
        </span>
      )}
    </section>
  );
}

const TAGS_PER_PAGE = 50;

/** An image: how to pull it, and its tags, the last pushed first. */
function ImagePage({ ctx, id }: { ctx: Ctx; id: number }) {
  const { t } = useTranslation(["project", "common"]);
  const q = useQuery(imageQuery(ctx.p.id, id));
  usePageTitle(q.data && t("registry.image", { name: imageName(q.data) }));
  // asked with the image, not after it
  const { search, typed, setTyped, page: n, setPage } = useListAddress();
  const tags = useQuery({
    queryKey: [...images(ctx), id, "tags", search, n],
    queryFn: () => api.get<ImageTag[]>(`/projects/${ctx.p.id}/registry/repositories/${id}/tags${qs({ search, page: n, per_page: TAGS_PER_PAGE })}`),
    placeholderData: keepPreviousData,
  });
  const listed = useListed(tags, search);
  return (
    <Q q={q}>
      {(repo) => (
        <div className="stack list-page">
          <ImageHead ctx={ctx} repo={repo} />
          {repo.tags_count === 0 ? (
            <Empty>
              <Tag size={28} />
              <p>{t("registry.no_tags")}</p>
            </Empty>
          ) : (
            <>
              {repo.newest_tags.length > 0 && repo.newest_is_image && <Commands text={pullLines(ctx, `${repo.location}:${repo.newest_tags[0]}`)} />}
              <div className="list-toolbar plain">
                <SearchField value={typed} onChange={setTyped} placeholder={t("registry.find")} />
              </div>
              <Q q={tags}>
                {(list) =>
                  list.length === 0 ? (
                    <Empty>{t("registry.none_match", { search: listed })}</Empty>
                  ) : (
                    <div className="list rows">
                      {list.map((tag) => (
                        <TagRow key={tag.name} ctx={ctx} repo={repo} tag={tag} />
                      ))}
                    </div>
                  )
                }
              </Q>
              <Pager q={tags} page={n} count={tags.data?.length} perPage={TAGS_PER_PAGE} onPage={setPage} labels={[t("common:pager.newer"), t("common:pager.older")]} />
            </>
          )}
        </div>
      )}
    </Q>
  );
}

function ImageHead({ ctx, repo }: { ctx: Ctx; repo: Repo }) {
  const { t } = useTranslation("project");
  const nav = useNavigate();
  const confirm = useConfirm();
  const toast = useToast();
  const qc = useQueryClient();
  const remove = async () => {
    const ok = await confirm({
      title: t("registry.delete_image_title", { name: repo.location }),
      body: repo.tags_count === 0 ? t("registry.delete_image_empty") : t("registry.delete_image_body", { count: repo.tags_count }),
      action: t("registry.delete_image"),
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(`/projects/${ctx.p.id}/registry/repositories/${repo.id}`);
      toast.ok(t("registry.image_deleted", { name: imageName(repo) }));
      nav(at(ctx));
      qc.invalidateQueries({ queryKey: images(ctx), exact: true });
    } catch (e) {
      toast.error(e);
    }
  };
  return (
    <DetailHead
      state={
        <>
          <span>{t("registry.tags", { count: repo.tags_count })}</span>
          <span>{size(repo.size)}</span>
          {repo.updated_at && <span title={moment(repo.updated_at)}>{t("registry.pushed", { when: ago(repo.updated_at) })}</span>}
        </>
      }
      title={imageName(repo)}
      remove={ctx.p.can_admin && !ctx.p.archived && { label: t("registry.delete_image_name", { name: repo.location }), title: t("registry.delete_image"), onClick: remove }}
    />
  );
}

/** Deleting a tag, asked first; `then` once it is gone. */
function useDeleteTag(ctx: Ctx) {
  const { t } = useTranslation("project");
  const confirm = useConfirm();
  const toast = useToast();
  const qc = useQueryClient();
  return async (repoId: number, location: string, name: string, then?: () => void) => {
    const ok = await confirm({
      title: t("registry.delete_tag_title", { name }),
      body: t("registry.delete_tag_body", { image: location }),
      action: t("registry.delete_tag"),
      danger: true,
    });
    if (!ok) return;
    try {
      await api.del(`/projects/${ctx.p.id}/registry/repositories/${repoId}/tags/${enc(name)}`);
      toast.ok(t("registry.tag_deleted", { name }));
      then?.();
      qc.removeQueries({ queryKey: [...images(ctx), repoId, "tag", name] });
      qc.invalidateQueries({ queryKey: images(ctx) });
    } catch (e) {
      toast.error(e);
    }
  };
}

function TagRow({ ctx, repo, tag }: { ctx: Ctx; repo: Repo; tag: ImageTag }) {
  const { t } = useTranslation(["project", "common"]);
  const remove = useDeleteTag(ctx);
  const [copied, copy] = useCopy();
  const location = `${repo.location}:${tag.name}`;
  return (
    <section className="item" aria-label={t("registry.tag", { name: tag.name })}>
      <span className="row-icon faint">{tag.is_image ? <Tag size={16} /> : <Package size={16} />}</span>
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title">
          <Link to={at(ctx, repo.id, tag.name)} className="registry-path">
            {tag.name}
          </Link>
        </div>
        <div className="row-meta">
          <Platforms of={tag} />
          {/* its page gives each platform's own */}
          <span>{(tag.platforms?.length ?? 0) > 1 ? t("registry.size_all", { size: size(tag.total_size) }) : size(tag.total_size)}</span>
          <PushedFrom ctx={ctx} tag={tag} />
          <span className="row-when">{ago(tag.updated_at)}</span>
        </div>
      </div>
      <span className="row-time" title={moment(tag.updated_at)}>
        {ago(tag.updated_at)}
      </span>
      {tag.is_image && (
        <button type="button" className="icon-btn" title={t("registry.copy_pull")} aria-label={t("registry.copy_pull_name", { name: tag.name })} onClick={() => copy(pullOf(location))}>
          <CopyIcon copied={copied} size={15} icon={Copy} />
        </button>
      )}
      {ctx.p.can_push && !ctx.p.archived && (
        <button type="button" className="icon-btn" title={t("common:actions.delete")} aria-label={t("registry.delete_tag_name", { name: tag.name })} onClick={() => remove(repo.id, location, tag.name)}>
          <Trash2 size={15} />
        </button>
      )}
    </section>
  );
}

/** What an image runs on: two platforms at most, then how many more. */
function Platforms({ of }: { of: ImageTag }) {
  const { t } = useTranslation("project");
  if (!of.is_image) return <span>{t("registry.not_image")}</span>;
  if (!of.platforms) return null;
  const more = of.platforms.length - 2;
  return (
    <span title={of.platforms.join(", ")}>
      {of.platforms.slice(0, 2).join(", ")}
      {more > 0 && <span className="more-count"> +{more}</span>}
    </span>
  );
}

/** Who pushed a tag, or the job that did, and the commit it ran on. Facts of a line, each its own. */
function PushedFrom({ ctx, tag }: { ctx: Ctx; tag: ImageTag }) {
  const { t } = useTranslation("project");
  return (
    <>
      {tag.job_id != null ? (
        <span>
          <Trans t={t} i18nKey="registry.by_job" values={{ job: tag.job_name }} components={{ to: <Link to={`${ctx.web}/-/jobs/${tag.job_id}`} /> }} />
        </span>
      ) : (
        tag.pushed_by && (
          <span>
            <Trans t={t} i18nKey="registry.by" values={{ name: tag.pushed_by }} components={{ to: <UserLink username={tag.pushed_by} /> }} />
          </span>
        )
      )}
      {tag.sha && (
        <Link className="sha" to={`${ctx.web}/-/commit/${tag.sha}`}>
          {tag.sha.slice(0, 8)}
        </Link>
      )}
    </>
  );
}

/** A tag: how to pull it, what is in it for each platform, where it comes from. */
function TagPage({ ctx, id, name }: { ctx: Ctx; id: number; name: string }) {
  const { t } = useTranslation("project");
  const nav = useNavigate();
  const remove = useDeleteTag(ctx);
  // its name, for the head and the crumbs
  const repo = useQuery(imageQuery(ctx.p.id, id));
  const q = useQuery({
    queryKey: [...images(ctx), id, "tag", name],
    queryFn: () => api.get<S["ImageTagDetail"]>(`/projects/${ctx.p.id}/registry/repositories/${id}/tags/${enc(name)}`),
  });
  usePageTitle(repo.data && t("registry.image", { name: `${imageName(repo.data)}:${name}` }));
  return (
    <Q q={repo}>
      {(repo) => (
        <Q q={q}>
          {(tag) => (
            <div className="stack">
              <DetailHead
                state={
                  <>
                    <span title={moment(tag.updated_at)}>{t("registry.pushed", { when: ago(tag.updated_at) })}</span>
                    <PushedFrom ctx={ctx} tag={tag} />
                  </>
                }
                title={
                  <>
                    <Link className="registry-of" to={at(ctx, id)}>
                      {imageName(repo)}
                    </Link>
                    :{name}
                  </>
                }
                remove={
                  ctx.p.can_push &&
                  !ctx.p.archived && {
                    label: t("registry.delete_tag_name", { name }),
                    title: t("registry.delete_tag"),
                    onClick: () => remove(id, tag.location, name, () => nav(at(ctx, id))),
                  }
                }
              />
              <TagView ctx={ctx} repo={repo} tag={tag} />
            </div>
          )}
        </Q>
      )}
    </Q>
  );
}

function TagView({ ctx, repo, tag }: { ctx: Ctx; repo: Repo; tag: S["ImageTagDetail"] }) {
  const { t } = useTranslation("project");
  const [by, setBy] = useState<"tag" | "digest">("tag");
  const [platform, setPlatform] = useState(tag.images[0]?.digest);
  const image = tag.images.find((i) => i.digest === platform) ?? tag.images[0];
  const options = tag.images.map((i) => ({ value: i.digest, label: i.platform ?? i.digest.slice(7, 19) }));
  const reference = by === "tag" ? tag.location : `${repo.location}@${tag.digest}`;
  return (
    <>
      <section className="stack registry-pull" aria-label={t("registry.pull")}>
        <div className="row wrap">
          <h2 className="section-title">{t(tag.is_image ? "registry.pull" : "registry.address")}</h2>
          <span className="grow" />
          <Segmented
            value={by}
            onChange={setBy}
            label={t("registry.pull_by")}
            options={[
              { value: "tag", label: t("registry.by_tag") },
              { value: "digest", label: t("registry.by_digest") },
            ]}
          />
        </div>
        <Commands text={tag.is_image ? pullLines(ctx, reference) : reference} />
        <p className="small muted">{t(by === "tag" ? "registry.by_tag_says" : "registry.by_digest_says")}</p>
      </section>
      {/* over all it changes: the layers and the card, whichever comes first */}
      {image && options.length > 1 && (
        <div className="row wrap">
          <h2 className="section-title">{t("registry.platform")}</h2>
          {options.length <= 3 ? (
            <Segmented value={image.digest} onChange={setPlatform} options={options} label={t("registry.platform")} />
          ) : (
            <Select value={image.digest} onChange={setPlatform} options={options} label={t("registry.platform")} />
          )}
        </div>
      )}
      <div className="repo-layout">
        <section className="repo-main stack" aria-label={t("registry.layers")}>
          {image ? (
            <>
              <h2 className="section-title">
                {t("registry.layers")}
                <span className="section-count"> {image.layers_count}</span>
              </h2>
              <Layers image={image} />
            </>
          ) : (
            <Empty>
              <Package size={28} />
              <p>{t(tag.is_image ? "registry.images_gone" : "registry.not_image_says")}</p>
              {tag.artifact_type && <code>{tag.artifact_type}</code>}
            </Empty>
          )}
        </section>
        <aside className="repo-about" aria-label={t("registry.about")}>
          <About tag={tag} image={image} />
          {tag.same_as.length > 0 && (
            <section className="side-card">
              <h2>{t("registry.same")}</h2>
              <div className="row wrap registry-same">
                {tag.same_as.map((n) => (
                  <TagChip key={n} to={at(ctx, repo.id, n)} name={n} />
                ))}
              </div>
            </section>
          )}
        </aside>
      </div>
    </>
  );
}

/** An image's layers in the order they were made: the step behind each, its weight in the whole. */
function Layers({ image }: { image: S["ImageDetail"] }) {
  const { t } = useTranslation("project");
  if (image.layers.length === 0) return <Empty>{t("registry.no_layers")}</Empty>;
  const whole = Math.max(1, image.layers.reduce((n, l) => n + l.size, 0));
  const hidden = image.layers_count - image.layers.length;
  return (
    <>
      <ol className="list registry-layers">
        {image.layers.map((l, i) => (
          <li className="item" key={i}>
            <span className="registry-n">{i + 1}</span>
            <code className="grow" title={l.digest}>
              {l.created_by ?? l.digest.slice(0, 19)}
            </code>
            <span className="storage-bar" aria-hidden>
              <span style={{ width: `${(l.size / whole) * 100}%` }} />
            </span>
            <span className="storage-size small">{size(l.size)}</span>
          </li>
        ))}
      </ol>
      {hidden > 0 && <p className="small muted">{t("registry.more_layers", { count: hidden })}</p>}
    </>
  );
}

function Fact({ icon: Icon, name, children }: { icon: LucideIcon; name: string; children: ReactNode }) {
  return (
    <div>
      <dt>
        <Icon size={14} aria-hidden /> {name}
      </dt>
      <dd>{children}</dd>
    </div>
  );
}

/** A command as it is typed: a word holding a space or a quote is quoted. */
const typed = (words: string[]) => words.map((w) => (/^[\w@%+=:,./-]+$/.test(w) ? w : JSON.stringify(w))).join(" ");

function About({ tag, image }: { tag: S["ImageTagDetail"]; image?: S["ImageDetail"] }) {
  const { t } = useTranslation(["project", "common"]);
  const [copied, copy] = useCopy();
  const labels = Object.entries(image?.labels ?? {});
  // the platform's own, beside its name; the whole tag's is in "By digest"
  const digest = image?.digest ?? tag.digest;
  return (
    <section className="side-card">
      <h2>{t("registry.about")}</h2>
      <dl className="registry-facts">
        {image?.platform && (
          <Fact icon={Cpu} name={t("registry.platform")}>
            {image.platform}
          </Fact>
        )}
        <Fact icon={Weight} name={t("registry.size")}>
          {size(image?.total_size ?? tag.total_size)}
        </Fact>
        <Fact icon={Hash} name={t("registry.digest")}>
          <span className="sha-copy">
            <code title={digest}>{digest.slice(7, 19)}</code>
            <button type="button" className="icon-btn" title={t("registry.copy_digest")} aria-label={t("registry.copy_digest")} onClick={() => copy(digest)}>
              <CopyIcon copied={copied} size={13} />
            </button>
          </span>
        </Fact>
        {image?.created && (
          <Fact icon={CalendarDays} name={t("registry.built")}>
            <span title={moment(image.created)}>{ago(image.created)}</span>
          </Fact>
        )}
        {image && image.entrypoint.length + image.cmd.length > 0 && (
          <Fact icon={Terminal} name={t("registry.starts")}>
            <code>{typed([...image.entrypoint, ...image.cmd])}</code>
          </Fact>
        )}
        {image && image.ports.length > 0 && (
          <Fact icon={Network} name={t("registry.ports")}>
            <code>{image.ports.join(", ")}</code>
          </Fact>
        )}
        {image?.user && (
          <Fact icon={UserRound} name={t("registry.user")}>
            <code>{image.user}</code>
          </Fact>
        )}
        {image?.working_dir && (
          <Fact icon={FolderOpen} name={t("registry.folder")}>
            <code>{image.working_dir}</code>
          </Fact>
        )}
      </dl>
      {labels.length > 0 && (
        <details className="registry-labels">
          <summary>
            {t("registry.labels")}
            <span className="section-count"> {labels.length}</span>
          </summary>
          <dl>
            {labels.map(([k, v]) => (
              <div key={k}>
                <dt>{k}</dt>
                <dd>{v}</dd>
              </div>
            ))}
          </dl>
        </details>
      )}
    </section>
  );
}

const cleanupOf = (ctx: Ctx) =>
  queryOptions({ queryKey: ["registry-cleanup", ctx.p.id], queryFn: () => api.get<S["CleanupPolicy"]>(`/projects/${ctx.p.id}/registry/cleanup_policy`) });

function CleanupPolicy({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("project");
  const qc = useQueryClient();
  const key = cleanupOf(ctx).queryKey;
  const q = useQuery(cleanupOf(ctx));
  return (
    <Section title={t("cleanup.title")} description={t("cleanup.description")}>
      <Q q={q}>{(p) => <CleanupForm ctx={ctx} initial={p} onSaved={() => qc.invalidateQueries({ queryKey: key })} />}</Q>
    </Section>
  );
}

function CleanupForm({ ctx, initial, onSaved }: { ctx: Ctx; initial: S["CleanupPolicy"]; onSaved: () => void }) {
  const { t } = useTranslation("project");
  const qc = useQueryClient();
  // one Save for the switch and its options: once on it removes tags every day, so what it keeps
  // is seen before it is saved (not saved on the flip)
  const form = useSaved(initial);
  const p = form.value;
  const setP = form.set;
  const [error, setError] = useState<unknown>(null);
  const toast = useToast();
  const confirm = useConfirm();
  // what it would remove now, as it is typed: before it is saved
  const asked = useDebounced(p, 400);
  const preview = useQuery({
    queryKey: [...images(ctx), "preview", asked],
    queryFn: () => api.post<S["CleanupPreview"]>(`/projects/${ctx.p.id}/registry/cleanup/preview`, asked),
    enabled: p.enabled,
    placeholderData: keepPreviousData,
    retry: false,
    meta: { later: true },
  });
  // what the preview on screen counts is what the form says
  const counted = asked === p && !preview.isPlaceholderData && !preview.isFetching;
  const save = useMutation({
    mutationFn: () => api.put(`/projects/${ctx.p.id}/registry/cleanup_policy`, p),
    onSuccess: () => {
      setError(null);
      form.done();
      onSaved();
    },
    onError: setError,
  });
  const run = useMutation({
    mutationFn: () => api.post<{ removed: number }>(`/projects/${ctx.p.id}/registry/cleanup`),
    onSuccess: (r) => {
      toast.ok(t("cleanup.removed", { count: r.removed }));
      qc.invalidateQueries({ queryKey: images(ctx) });
    },
    onError: toast.error,
  });
  const num = (v: string) => (v === "" ? null : Math.max(0, Number(v) || 0));
  return (
    <form
      className="stack"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate();
      }}
    >
      <ErrorBox error={error} />
      <Switch checked={p.enabled} onChange={(on) => setP({ ...p, enabled: on })}>
        {t("cleanup.enable")}
      </Switch>
      {/* its options once it is on */}
      {p.enabled && (
        <div className="grid2">
          <Field label={t("cleanup.keep")} hint={t("cleanup.keep_hint")}>
            <input type="number" min={0} value={p.keep_n ?? ""} onChange={(e) => setP({ ...p, keep_n: num(e.target.value) })} />
          </Field>
          <Field label={t("cleanup.older")} hint={t("cleanup.older_hint")}>
            <input type="number" min={0} value={p.older_than_days ?? ""} onChange={(e) => setP({ ...p, older_than_days: num(e.target.value) })} />
          </Field>
          <Field label={t("cleanup.names")} hint={t("cleanup.names_hint")}>
            <input className="mono" value={p.name_regex} {...AS_TYPED} onChange={(e) => setP({ ...p, name_regex: e.target.value })} />
          </Field>
          <Field label={t("cleanup.kept")} hint={t("cleanup.kept_hint")}>
            <input className="mono" value={p.name_regex_keep} {...AS_TYPED} onChange={(e) => setP({ ...p, name_regex_keep: e.target.value })} />
          </Field>
        </div>
      )}
      {p.enabled && (preview.error ? <ErrorBox error={preview.error} /> : preview.data && <WouldRemove ctx={ctx} preview={preview.data} />)}
      <SaveRow dirty={form.dirty} busy={save.isPending} saved={form.saved}>
        {p.enabled && (
          // what is saved is what runs: not while the form says something else
          <button
            type="button"
            className="btn"
            aria-busy={run.isPending}
            disabled={run.isPending || form.dirty || !counted || !preview.data?.removed}
            onClick={async () => {
              const count = preview.data?.removed ?? 0;
              if (await confirm({ title: t("cleanup.run_title", { count }), body: t("cleanup.run_body"), action: t("cleanup.run_action"), danger: true })) run.mutate();
            }}
          >
            {t("cleanup.run")}
          </button>
        )}
      </SaveRow>
    </form>
  );
}

/** Tags named by a preview, before how many more. */
const NAMED = 12;

function WouldRemove({ ctx, preview }: { ctx: Ctx; preview: S["CleanupPreview"] }) {
  const { t } = useTranslation("project");
  if (preview.removed === 0)
    return (
      <div className="registry-preview">
        <p className="small muted">{t("cleanup.nothing")}</p>
      </div>
    );
  const more = preview.removed - NAMED;
  return (
    <div className="registry-preview" role="group" aria-label={t("cleanup.preview")}>
      <p className="small">{t("cleanup.would", { count: preview.removed, total: preview.tags_count })}</p>
      <div className="row wrap registry-same">
        {preview.tags.slice(0, NAMED).map((tag) => (
          <TagChip
            key={`${tag.repository_id}:${tag.name}`}
            to={at(ctx, tag.repository_id, tag.name)}
            name={tag.repository ? `${tag.repository}:${tag.name}` : tag.name}
            title={moment(tag.updated_at)}
            small
          />
        ))}
        {more > 0 && <span className="more-count">+{more}</span>}
      </div>
    </div>
  );
}
