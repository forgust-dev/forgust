import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { keepPreviousData, queryOptions, useAhead, useMutation, useQuery, useQueryClient } from "../../api/query";
import { CalendarDays, Cpu, FolderOpen, Hash, KeyRound, Network, Package, Plus, Tag, Terminal, UserRound, Weight, type LucideIcon } from "lucide-react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { api, enc, qs, type S } from "../../api/client";
import { ago, moment, size } from "../../words";
import { AS_TYPED, Commands, CopyCommand, CopyIcon, Empty, ErrorBox, Field, FilterTabs, ListHead, NotFound, Pager, Q, SearchField, useCopy, useDebounced, useListed, UserLink } from "../../components/ui";
import { DetailHead } from "../../components/DetailHead";
import { FormActions, FormDialog } from "../../components/FormDialog";
import { KindIcon, partOf, platformsText, registryLink, TagChip, TagChips, TagIcon, takeCommand, type ImagePart } from "../../components/registry";
import type { Ctx } from "./Project";
import { useListAddress } from "../../components/listAddress";
import { giveAccessLink } from "../../machineAccessLink";
import { imageName, imageQuery } from "../../prefetch";
import { useConfirm } from "../../shell/dialog";
import { useToast } from "../../shell/toast";
import { usePageTitle } from "../../shell/title";
import { Segmented, Select, Switch } from "../../components/controls";

type Repo = S["ImageRepository"];
type Image = S["TaggedImage"];
/** What an image's page lists by: names, or commits' shas. */
type By = S["ListedBy"];
type Policy = S["CleanupPolicy"];

/** Everything read of a project's registry is under this key: a push or a deletion reads it again
 *  (`useRegistryLive`). */
const images = (ctx: Ctx) => ["registry", ctx.p.id];

/** The commands that take it, whole: only what a public project holds is taken without signing in. */
const takeLines = (ctx: Ctx, part: ImagePart, location: string, command: string) =>
  // not words: commands
  (ctx.p.visibility === "public" ? "" : `${part === "helm" ? "helm registry" : "docker"} login ${location.split("/")[0]}\n`) + command;

/** One of a project's registries (`container_registry`, `helm_charts`): what it holds, how to push to it
 *  (`/new`, over the list), an image or a chart (`/<image>`), one of its tags (`/<image>/<tag>`). */
export function RegistryRoute({ ctx, part, more }: { ctx: Ctx; part: ImagePart; more: string[] }) {
  const push = more.length === 1 && more[0] === "new";
  if (more.length === 0 || push) return <Images key={part} ctx={ctx} part={part} push={push} />;
  if (!/^\d+$/.test(more[0]) || more.length > 2) return <NotFound />;
  const id = Number(more[0]);
  const at = { ctx, part, id };
  return more[1] ? <TagPage key={`${part}:${id}:${more[1]}`} {...at} name={more[1]} /> : <ImagePage key={`${part}:${id}`} {...at} />;
}

const listOf = (ctx: Ctx, part: ImagePart) =>
  queryOptions({ queryKey: [...images(ctx), part], queryFn: () => api.get<S["RegistryInfo"]>(`/projects/${ctx.p.id}/registry${qs({ charts: part === "helm" })}`) });

/** The history entry of the window opened from the list itself: closing it goes back to that one. */
const OVER_LIST = "over-list";

/** The project's container images (ADR-0022), or its Helm charts: each and its newest tag, how to push
 *  one, the cleanup. */
function Images({ ctx, part, push }: { ctx: Ctx; part: ImagePart; push: boolean }) {
  const { t } = useTranslation(["project", "nav", "common"]);
  const q = useQuery(listOf(ctx, part));
  const can = ctx.p.can_push && !ctx.p.archived;
  useAhead(can && cleanupOf(ctx));
  const nav = useNavigate();
  const overList = useLocation().state === OVER_LIST;
  const list = registryLink(ctx.web, part);
  // closed, the list is as it was: its own address again, not once more in the history
  const close = () => (overList ? nav(-1) : nav(list, { replace: true }));
  const holds = q.data && q.data.repositories.length > 0;
  // while there is none, the page itself says how to push one: no window over it, then or once one comes;
  // nor for who may not push
  const instead = push && holds !== undefined && !(can && holds);
  useEffect(() => {
    if (instead) nav(list, { replace: true });
  }, [instead, list, nav]);
  return (
    <div className="stack list-page">
      <ListHead title={t(`nav:menu.${part}`)} sub={t(`registry.${part}.sub`)}>
        {can && holds && (
          <>
            {ctx.p.can_admin && part === "containers" && (
              <Link className="btn" to={giveAccessLink(ctx.web, "pull_images")}>
                <KeyRound size={14} /> {t("registry.from_server")}
              </Link>
            )}
            <Link className="btn primary" to={`${list}/new`} state={OVER_LIST}>
              <Plus size={14} /> {t(`registry.${part}.push`)}
            </Link>
          </>
        )}
      </ListHead>
      <Q q={q}>
        {(info) =>
          !info.enabled ? (
            <Empty>{t("registry.off")}</Empty>
          ) : (
            <>
              {info.repositories.length > 0 ? (
                <div className="list rows">
                  {info.repositories.map((r) => (
                    <ImageRow key={r.id} ctx={ctx} part={part} repo={r} />
                  ))}
                </div>
              ) : (
                <Empty>
                  <KindIcon kind={part === "helm" ? "chart" : "image"} size={28} />
                  <p>{can ? t(`registry.${part}.empty`, { image: `${part === "helm" ? "oci://" : ""}$CI_REGISTRY_IMAGE` }) : t(`registry.${part}.none`)}</p>
                </Empty>
              )}
              {can && !holds && (
                <section className="registry-push" aria-label={t(`registry.${part}.push`)}>
                  <HowToPush part={part} info={info} />
                </section>
              )}
              {can && <Cleanup ctx={ctx} part={part} />}
              <FormDialog open={push && can && !!holds} onClose={close} title={t(`registry.${part}.push`)}>
                <div className="registry-push">
                  <HowToPush part={part} info={info} />
                  <div className="modal-actions">
                    <button type="button" className="btn primary" onClick={close}>
                      {t("common:form_dialog.done")}
                    </button>
                  </div>
                </div>
              </FormDialog>
            </>
          )
        }
      </Q>
    </div>
  );
}

/** The commands that push one, and who they sign in as. */
function HowToPush({ part, info }: { part: ImagePart; info: S["RegistryInfo"] }) {
  const { t } = useTranslation("project");
  const lines =
    part === "helm"
      ? [`helm registry login ${info.host}`, "helm package .", `helm push *.tgz oci://${info.image}`] // not words: commands
      : [`docker login ${info.host}`, `docker build -t ${info.image} .`, `docker push ${info.image}`]; // not words: commands
  return (
    <>
      <Commands text={lines.join("\n")} />
      <p className="small muted">{t("registry.sign_in", { scope: "write_registry", user: "$CI_REGISTRY_USER", password: "$CI_REGISTRY_PASSWORD" })}</p>
    </>
  );
}

/** What was pushed last, and when: the date at the row's end, or among its facts on a phone. */
const RowTime = ({ at }: { at: string }) => (
  <span className="row-time" title={moment(at)}>
    {ago(at)}
  </span>
);

function ImageRow({ ctx, part, repo }: { ctx: Ctx; part: ImagePart; repo: Repo }) {
  const { t } = useTranslation("project");
  const name = imageName(repo);
  const cut = name.lastIndexOf("/") + 1;
  const tag = repo.newest_tags.at(0);
  return (
    <section className="item" aria-label={t(`registry.${part}.one`, { name })}>
      <span className="row-icon faint">
        <KindIcon kind={repo.newest_kind} size={16} />
      </span>
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title">
          <Link to={registryLink(ctx.web, part, repo.id)} className="registry-path">
            <span className="registry-place">{name.slice(0, cut)}</span>
            {name.slice(cut)}
          </Link>
        </div>
        <div className="row-meta">
          {tag && <TagChip to={registryLink(ctx.web, part, repo.id, tag)} name={tag} sha={repo.newest_is_sha} small />}
          <Counts part={part} repo={repo} />
          {repo.updated_at && <span className="row-when">{ago(repo.updated_at)}</span>}
        </div>
      </div>
      {repo.updated_at && <RowTime at={repo.updated_at} />}
      {tag && isTaken(repo.newest_kind) && <CopyCommand text={takeCommand(part, repo.location, tag)} of={`${name}:${tag}`} />}
    </section>
  );
}

/** How many names it has, and how many shas: facts of a line, each its own. */
function Counts({ part, repo }: { part: ImagePart; repo: Repo }) {
  const { t } = useTranslation("project");
  const names = repo.tags_count - repo.shas_count;
  return (
    <>
      {(names > 0 || repo.shas_count === 0) && <span>{t(`registry.${part}.count`, { count: names })}</span>}
      {repo.shas_count > 0 && <span>{t("registry.shas", { count: repo.shas_count })}</span>}
    </>
  );
}

/** Whether one pulls it, or installs it: not a build cache, nor a signature. */
const isTaken = (kind: S["ManifestKind"]) => kind === "image" || kind === "chart";

/** Deletes what a page shows, once asked, then leaves. From then on (`going`) the page asks no more for
 *  what is gone. */
function useRemove(ctx: Ctx) {
  const nav = useNavigate();
  const confirm = useConfirm();
  const toast = useToast();
  const qc = useQueryClient();
  const [going, setGoing] = useState(false);
  /** `to`: where it leaves for. */
  const remove = async (what: string, to: string, asks: Parameters<typeof confirm>[0], done: string) => {
    if (!(await confirm({ ...asks, danger: true }))) return;
    setGoing(true);
    try {
      await api.del(`/projects/${ctx.p.id}/registry/repositories/${what}`);
      toast.ok(done);
      nav(to);
      qc.invalidateQueries({ queryKey: images(ctx) });
    } catch (e) {
      setGoing(false);
      toast.error(e);
    }
  };
  return { going, remove };
}

const PER_PAGE = 50;

/** An image, or a chart: how to take it, and all that was pushed under its name, the last first, each with
 *  all its names (`1.3.0`, `latest`). An image pushed at each commit would bury them: those are a list of
 *  their own, by the sha. */
function ImagePage({ ctx, part, id }: { ctx: Ctx; part: ImagePart; id: number }) {
  const { t } = useTranslation(["project", "common"]);
  const { going, remove } = useRemove(ctx);
  const q = useQuery({ ...imageQuery(ctx.p.id, id, part), enabled: !going });
  usePageTitle(q.data && t(`registry.${part}.one`, { name: imageName(q.data) }));
  // asked with the image, not after it
  const { params, set, search, typed, setTyped, page: n, setPage } = useListAddress();
  // each its tab then, which counts it
  const both = !!q.data && q.data.shas_count > 0 && q.data.shas_count < q.data.tags_count;
  // unless one was chosen, the server's choice: the names, or the shas where no image has a name (a
  // chart's versions are all names); nothing to choose where one kind alone is left
  const chosen = part === "containers" && (both || !q.data) ? (["name", "sha"] as const).find((by) => by === params.get("by")) : undefined;
  const builds = useQuery({
    queryKey: [...images(ctx), id, part, "images", chosen, search, n],
    queryFn: () => api.get<S["ImagesPage"]>(`/projects/${ctx.p.id}/registry/repositories/${id}/images${qs({ charts: part === "helm", by: chosen, search, page: n, per_page: PER_PAGE })}`),
    placeholderData: keepPreviousData,
    enabled: !going,
  });
  const listed = useListed(builds, search);
  const by: By = chosen ?? builds.data?.by ?? "name";
  return (
    <Q q={q}>
      {(repo) => {
        const newest = repo.newest_tags.at(0);
        return (
          <div className="stack list-page">
            <DetailHead
              state={
                <>
                  {!both && <Counts part={part} repo={repo} />}
                  <span>{size(repo.size)}</span>
                  {repo.updated_at && <span title={moment(repo.updated_at)}>{t("registry.pushed", { when: ago(repo.updated_at) })}</span>}
                </>
              }
              title={imageName(repo)}
              remove={
                ctx.p.can_admin &&
                !ctx.p.archived && {
                  label: t(`registry.${part}.delete_name`, { name: repo.location }),
                  title: t(`registry.${part}.delete`),
                  onClick: () =>
                    remove(
                      `${id}${qs({ charts: part === "helm" })}`,
                      registryLink(ctx.web, part),
                      {
                        title: t(`registry.${part}.delete_title`, { name: repo.location }),
                        body:
                          repo.tags_count === 0
                            ? t(`registry.${part}.delete_empty`)
                            : both
                              ? t("registry.delete_both")
                              : t(repo.shas_count > 0 ? "registry.delete_shas" : `registry.${part}.delete_body`, { count: repo.tags_count }),
                        action: t(`registry.${part}.delete`),
                      },
                      t(`registry.${part}.deleted`, { name: imageName(repo) }),
                    ),
                }
              }
            />
            {repo.tags_count === 0 ? (
              <Empty>
                <Tag size={28} />
                <p>{t(`registry.${part}.no_tags`)}</p>
              </Empty>
            ) : (
              <>
                {newest && isTaken(repo.newest_kind) && <Commands text={takeLines(ctx, part, repo.location, takeCommand(part, repo.location, newest))} />}
                <div className={both ? "list-toolbar" : "list-toolbar plain"}>
                  {both && (
                    <FilterTabs
                      label={t("registry.listed_by")}
                      value={by}
                      onChange={(v) => set("by", v)}
                      options={[
                        { value: "name", label: t("registry.names"), count: builds.data?.names_count },
                        { value: "sha", label: t("registry.sha"), count: builds.data?.shas_count },
                      ]}
                    />
                  )}
                  <SearchField value={typed} onChange={setTyped} placeholder={t(by === "sha" ? "registry.find_sha" : `registry.${part}.find`)} />
                </div>
                <Q q={builds}>
                  {(list) =>
                    list.images.length === 0 ? (
                      <Empty>{t(list.by === "sha" ? "registry.no_sha_matches" : `registry.${part}.none_match`, { search: listed })}</Empty>
                    ) : (
                      <div className="list rows">
                        {list.images.map((image) => (
                          <BuildRow key={image.digest} ctx={ctx} part={part} repo={repo} image={image} by={list.by} />
                        ))}
                      </div>
                    )
                  }
                </Q>
                <Pager q={builds} page={n} count={builds.data?.images.length} perPage={PER_PAGE} onPage={setPage} labels={[t("common:pager.newer"), t("common:pager.older")]} />
              </>
            )}
          </div>
        );
      }}
    </Q>
  );
}

/** One image, by its names or by its sha: what it runs on, its size, where it comes from. A tag is deleted
 *  from its own page. */
function BuildRow({ ctx, part, repo, image, by }: { ctx: Ctx; part: ImagePart; repo: Repo; image: Image; by: By }) {
  const { t } = useTranslation("project");
  const tags = by === "sha" ? image.shas : image.names;
  const [tag] = tags;
  const to = (name: string) => registryLink(ctx.web, part, repo.id, name);
  // a signature says the digest it signs, no commit
  const commit = by === "sha" && isTaken(image.kind) ? image.commit_title : null;
  return (
    <section className="item" aria-label={tag}>
      <span className="row-icon faint">
        <KindIcon kind={image.kind} size={16} />
      </span>
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title wrap">
          <TagChips to={to} tags={tags} count={by === "sha" ? image.shas_count : image.names_count} sha={by === "sha"} />
          {commit && (
            <Link className="ellipsis" to={`${ctx.web}/-/commit/${image.sha}`}>
              {commit}
            </Link>
          )}
        </div>
        <div className="row-meta">
          <Platforms of={image} />
          {/* its page gives each platform's own */}
          <span>{(image.platforms?.length ?? 0) > 1 ? t("registry.size_all", { size: size(image.total_size) }) : size(image.total_size)}</span>
          <PushedBy ctx={ctx} image={image} />
          {by === "name" || !isTaken(image.kind) ? (
            <OfCommit ctx={ctx} image={image} />
          ) : (
            image.names.length > 0 && (
              <span className="registry-named">
                <TagChip to={to(image.names[0])} name={image.names[0]} small />
                {image.names_count > 1 && <span className="more-count">+{image.names_count - 1}</span>}
              </span>
            )
          )}
          <span className="row-when">{ago(image.updated_at)}</span>
        </div>
      </div>
      <RowTime at={image.updated_at} />
      {isTaken(image.kind) && <CopyCommand text={takeCommand(partOf(image.kind), repo.location, tag)} of={`${imageName(repo)}:${tag}`} />}
    </section>
  );
}

/** What an image runs on, or what it is when it is none. */
function Platforms({ of }: { of: Image }) {
  const { t } = useTranslation("project");
  if (of.kind === "cache") return <span>{t("registry.build_cache")}</span>;
  if (of.kind === "other") return <span>{t("registry.not_image")}</span>;
  if (!of.platforms?.length) return null;
  return <span title={of.platforms.join(", ")}>{platformsText(of.platforms)}</span>;
}

/** Who pushed it, or the job that did. */
export function PushedBy({ ctx, image }: { ctx: Ctx; image: Pick<Image, "job_id" | "job_name" | "pushed_by"> }) {
  const { t } = useTranslation("project");
  if (image.job_id != null)
    return (
      <span>
        <Trans t={t} i18nKey="registry.by_job" values={{ job: image.job_name }} components={{ to: <Link to={`${ctx.web}/-/jobs/${image.job_id}`} /> }} />
      </span>
    );
  if (!image.pushed_by) return null;
  return (
    <span>
      <Trans t={t} i18nKey="registry.by" values={{ name: image.pushed_by }} components={{ to: <UserLink username={image.pushed_by} /> }} />
    </span>
  );
}

/** The commit it is of, by its sha; by its title beside a tag that says the sha already. */
export function OfCommit({ ctx, image, said }: { ctx: Ctx; image: Pick<Image, "sha" | "commit_title">; said?: boolean }) {
  if (!image.sha) return null;
  const to = `${ctx.web}/-/commit/${image.sha}`;
  if (said && image.commit_title)
    return (
      <span>
        <Link to={to}>{image.commit_title}</Link>
      </span>
    );
  return (
    <Link className="sha" to={to} title={image.commit_title ?? undefined}>
      {image.sha.slice(0, 8)}
    </Link>
  );
}

/** A tag: how to take it, what is in it for each platform, where it comes from. */
function TagPage({ ctx, part, id, name }: { ctx: Ctx; part: ImagePart; id: number; name: string }) {
  const { t } = useTranslation("project");
  const { going, remove } = useRemove(ctx);
  // its name, for the head and the crumbs
  const repo = useQuery(imageQuery(ctx.p.id, id, part));
  const q = useQuery({
    queryKey: [...images(ctx), id, "tag", name],
    queryFn: () => api.get<S["ImageTagDetail"]>(`/projects/${ctx.p.id}/registry/repositories/${id}/tags/${enc(name)}`),
    enabled: !going,
  });
  usePageTitle(repo.data && t(`registry.${part}.one`, { name: `${imageName(repo.data)}:${name}` }));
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
                    <PushedBy ctx={ctx} image={tag} />
                    <OfCommit ctx={ctx} image={tag} said={tag.is_sha && isTaken(tag.kind)} />
                  </>
                }
                title={
                  <>
                    <Link className="registry-of" to={registryLink(ctx.web, part, id)}>
                      {imageName(repo)}
                    </Link>
                    :{name}
                  </>
                }
                remove={
                  ctx.p.can_push &&
                  !ctx.p.archived && {
                    label: t(`registry.${part}.delete_tag_name`, { name }),
                    title: t(`registry.${part}.delete_tag`),
                    onClick: () =>
                      remove(
                        `${id}/tags/${enc(name)}`,
                        // to the list it was in, if others are left there
                        `${registryLink(ctx.web, part, id)}${qs({ by: tag.is_sha && repo.shas_count > 1 ? "sha" : undefined })}`,
                        {
                          title: t(`registry.${part}.delete_tag_title`, { name }),
                          body: t(`registry.${part}.delete_tag_body`, { image: tag.location }),
                          action: t(`registry.${part}.delete_tag`),
                        },
                        t(`registry.${part}.tag_deleted`, { name }),
                      ),
                  }
                }
              />
              {tag.kind === "chart" ? <ChartView ctx={ctx} repo={repo} tag={tag} /> : <TagView ctx={ctx} repo={repo} tag={tag} />}
            </div>
          )}
        </Q>
      )}
    </Q>
  );
}

/** A chart's version: how to install it, and what it weighs. */
function ChartView({ ctx, repo, tag }: { ctx: Ctx; repo: Repo; tag: S["ImageTagDetail"] }) {
  const { t } = useTranslation("project");
  return (
    <div className="repo-layout chart-layout">
      <section className="repo-main stack registry-pull" aria-label={t("registry.install")}>
        <h2 className="section-title">{t("registry.install")}</h2>
        <Commands text={takeLines(ctx, "helm", repo.location, takeCommand("helm", repo.location, tag.name))} />
        <p className="small muted">
          <Trans t={t} i18nKey="registry.install_says" components={{ code: <code /> }} />
        </p>
      </section>
      <aside className="repo-about" aria-label={t("registry.about")}>
        <About tag={tag} />
        <SameAs ctx={ctx} part="helm" repo={repo} tag={tag} />
      </aside>
    </div>
  );
}

/** The other tags on the same image: its names, then its shas. */
function SameAs({ ctx, part, repo, tag }: { ctx: Ctx; part: ImagePart; repo: Repo; tag: S["ImageTagDetail"] }) {
  const { t } = useTranslation("project");
  const lines = [
    { tags: tag.same_as, sha: false },
    { tags: tag.same_shas, sha: true },
  ].filter((l) => l.tags.length > 0);
  if (lines.length === 0) return null;
  return (
    <section className="side-card">
      <h2>{t(part === "helm" ? "registry.same_chart" : "registry.same")}</h2>
      {lines.map(({ tags, sha }) => (
        <div key={String(sha)} className="row wrap registry-same">
          {tags.map((n) => (
            <TagChip key={n} to={registryLink(ctx.web, part, repo.id, n)} name={n} sha={sha} />
          ))}
        </div>
      ))}
    </section>
  );
}

function TagView({ ctx, repo, tag }: { ctx: Ctx; repo: Repo; tag: S["ImageTagDetail"] }) {
  const { t } = useTranslation("project");
  const [by, setBy] = useState<"tag" | "digest">("tag");
  const [platform, setPlatform] = useState(tag.images[0]?.digest);
  const image = tag.images.find((i) => i.digest === platform) ?? tag.images[0];
  const options = tag.images.map((i) => ({ value: i.digest, label: i.platform ?? i.digest.slice(7, 19) }));
  const isImage = tag.kind === "image";
  const reference = by === "tag" ? tag.location : `${repo.location}@${tag.digest}`;
  const pull = `docker pull ${reference}`; // not words: a command
  return (
    <>
      <section className="stack registry-pull" aria-label={t("registry.pull")}>
        <div className="row wrap">
          <h2 className="section-title">{t(isImage ? "registry.pull" : "registry.address")}</h2>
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
        <Commands text={isImage ? takeLines(ctx, "containers", repo.location, pull) : reference} />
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
              <p>{t(isImage ? "registry.images_gone" : "registry.not_image_says")}</p>
              {tag.artifact_type && <code>{tag.artifact_type}</code>}
            </Empty>
          )}
        </section>
        <aside className="repo-about" aria-label={t("registry.about")}>
          <About tag={tag} image={image} />
          <SameAs ctx={ctx} part="containers" repo={repo} tag={tag} />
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

export function Fact({ icon: Icon, name, children }: { icon: LucideIcon; name: string; children: ReactNode }) {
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

const cleanupOf = (ctx: Ctx) => queryOptions({ queryKey: ["registry-cleanup", ctx.p.id], queryFn: () => api.get<Policy>(`/projects/${ctx.p.id}/registry/cleanup_policy`) });

/** What a policy would remove if it ran now: read again as images come and go. */
const previewOf = (ctx: Ctx, policy: Policy) =>
  queryOptions({
    queryKey: [...images(ctx), "preview", policy],
    queryFn: () => api.post<S["CleanupPreview"]>(`/projects/${ctx.p.id}/registry/cleanup/preview`, policy),
    enabled: policy.enabled,
    retry: false,
    meta: { later: true },
  });

/** What the cleanup does each day, in words, for whoever pushes here; a Maintainer changes it in a window. */
function Cleanup({ ctx, part }: { ctx: Ctx; part: ImagePart }) {
  const { t } = useTranslation("project");
  const q = useQuery(cleanupOf(ctx));
  return (
    <Q q={q}>
      {(policy) => (
        <section className="card registry-cleanup" aria-label={t("cleanup.title_off")}>
          <div className="grow">
            <h2 className="section-title">{t(policy.enabled ? "cleanup.title_on" : "cleanup.title_off")}</h2>
            <p>
              {policy.enabled ? <PolicySays ctx={ctx} part={part} policy={policy} /> : t("cleanup.off")}
              {policy.enabled && ctx.p.can_admin && <Today ctx={ctx} policy={policy} />}
            </p>
          </div>
          {ctx.p.can_admin && <CleanupActions ctx={ctx} policy={policy} />}
        </section>
      )}
    </Q>
  );
}

/** Tags that may go, when all may: the policy's own words for it. */
const ANY = ".*";

/** What a policy keeps and removes, a sentence each; its patterns only when it has some. */
function PolicySays({ ctx, part, policy: p }: { ctx: Ctx; part: ImagePart; policy: Policy }) {
  const { t } = useTranslation("project");
  if (!p.name_regex) return <>{t("cleanup.no_names")}</>;
  // one policy for both: what the project has, or is about to
  const parts = ctx.p.registry_parts.filter((p) => p !== "python");
  const of = parts.length > 1 ? "both" : (parts.at(0) ?? part);
  const [keep, days] = [p.keep_n ?? 0, p.older_than_days ?? 0];
  return (
    <>
      {keep > 0
        ? `${t(`cleanup.keeps.${of}`, { count: keep })} ${days > 0 ? t("cleanup.others_after", { count: days }) : t("cleanup.others")}`
        : days > 0
          ? t("cleanup.after", { count: days })
          : t("cleanup.all")}
      {p.name_regex !== ANY && (
        <>
          {" "}
          <Trans t={t} i18nKey="cleanup.only" values={{ pattern: p.name_regex }} components={{ code: <code /> }} />
        </>
      )}
      {p.name_regex_keep && (
        <>
          {" "}
          <Trans t={t} i18nKey="cleanup.never" values={{ pattern: p.name_regex_keep }} components={{ code: <code /> }} />
        </>
      )}
    </>
  );
}

/** What it would remove if it ran now. */
function Today({ ctx, policy }: { ctx: Ctx; policy: Policy }) {
  const { t } = useTranslation("project");
  const { data } = useQuery(previewOf(ctx, policy));
  if (!data) return null;
  return <> {data.removed === 0 ? t("cleanup.today_nothing") : t("cleanup.today", { count: data.removed })}</>;
}

/** Tags a confirmation names, before how many more. */
const TOLD = 6;

function CleanupActions({ ctx, policy }: { ctx: Ctx; policy: Policy }) {
  const { t } = useTranslation("project");
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const [changing, setChanging] = useState(false);
  const { data: today } = useQuery(previewOf(ctx, policy));
  const run = useMutation({
    mutationFn: () => api.post<{ removed: number }>(`/projects/${ctx.p.id}/registry/cleanup`),
    onSuccess: (r) => {
      toast.ok(t("cleanup.removed", { count: r.removed }));
      qc.invalidateQueries({ queryKey: images(ctx) });
    },
    onError: toast.error,
  });
  const ask = async ({ removed, tags }: S["CleanupPreview"]) => {
    const names = tags.slice(0, TOLD).map((tag) => taggedName(ctx, tag)).join(", ");
    const more = removed - Math.min(tags.length, TOLD);
    const ok = await confirm({
      title: t("cleanup.run_title", { count: removed }),
      body: more > 0 ? t("cleanup.run_names_more", { names, count: more }) : t("cleanup.run_names", { names, count: removed }),
      action: t("cleanup.run_action"),
      danger: true,
    });
    if (ok) run.mutate();
  };
  return (
    <div className="row">
      {!!today?.removed && (
        <button type="button" className="btn" aria-busy={run.isPending} disabled={run.isPending} onClick={() => ask(today)}>
          {t("cleanup.run")}
        </button>
      )}
      <button type="button" className="btn" onClick={() => setChanging(true)}>
        {t("cleanup.change")}
      </button>
      <FormDialog open={changing} onClose={() => setChanging(false)} title={t("cleanup.change_title")}>
        <CleanupForm ctx={ctx} initial={policy} onClose={() => setChanging(false)} />
      </FormDialog>
    </div>
  );
}

/** A tag of a preview, with the image it is on. */
const taggedName = (ctx: Ctx, tag: S["CleanupPreviewTag"]) => `${tag.repository || ctx.p.full_path.split("/").at(-1)}:${tag.name}`;

function CleanupForm({ ctx, initial, onClose }: { ctx: Ctx; initial: Policy; onClose: () => void }) {
  const { t } = useTranslation(["project", "common"]);
  const qc = useQueryClient();
  const [p, setP] = useState(initial);
  // what it would remove now, as it is typed: before it is saved
  const asked = useDebounced(p, 400);
  const preview = useQuery({ ...previewOf(ctx, asked), placeholderData: keepPreviousData });
  const save = useMutation({
    mutationFn: () => api.put<Policy>(`/projects/${ctx.p.id}/registry/cleanup_policy`, p),
    onSuccess: (now) => {
      qc.setQueryData(cleanupOf(ctx).queryKey, now);
      onClose();
    },
  });
  const num = (v: string) => (v === "" ? null : Math.max(0, Number(v) || 0));
  return (
    <form
      className="stack registry-form"
      onSubmit={(e: FormEvent) => {
        e.preventDefault();
        save.mutate();
      }}
    >
      <ErrorBox error={save.error} />
      <Switch checked={p.enabled} onChange={(on) => setP({ ...p, enabled: on })}>
        {t("cleanup.enable")}
      </Switch>
      {/* its options once it is on */}
      {p.enabled && (
        <>
          <div className="grid2">
            <Field label={t("cleanup.keep")} hint={t("cleanup.keep_images")}>
              <input type="number" min={0} value={p.keep_n ?? ""} onChange={(e) => setP({ ...p, keep_n: num(e.target.value) })} />
            </Field>
            <Field label={t("cleanup.older")} hint={t("cleanup.older_hint")}>
              <input type="number" min={0} value={p.older_than_days ?? ""} onChange={(e) => setP({ ...p, older_than_days: num(e.target.value) })} />
            </Field>
          </div>
          {/* folded until needed; open when it already chooses by names */}
          <details className="more-rules" open={initial.name_regex !== ANY || !!initial.name_regex_keep}>
            <summary>{t("cleanup.by_name")}</summary>
            <div className="grid2">
              <Field label={t("cleanup.names")} hint={t("cleanup.names_hint")}>
                <input className="mono" value={p.name_regex} {...AS_TYPED} onChange={(e) => setP({ ...p, name_regex: e.target.value })} />
              </Field>
              <Field label={t("cleanup.kept")} hint={t("cleanup.kept_hint")}>
                <input className="mono" value={p.name_regex_keep} {...AS_TYPED} onChange={(e) => setP({ ...p, name_regex_keep: e.target.value })} />
              </Field>
            </div>
          </details>
          <p className="small muted">{t("cleanup.latest")}</p>
          {preview.error ? <ErrorBox error={preview.error} /> : preview.data && <WouldRemove ctx={ctx} preview={preview.data} />}
        </>
      )}
      <FormActions label={t("common:actions.save")} busy={save.isPending} onCancel={onClose} />
    </form>
  );
}

/** Tags named by a preview, before how many more. */
const NAMED = 12;

function WouldRemove({ ctx, preview }: { ctx: Ctx; preview: S["CleanupPreview"] }) {
  const { t } = useTranslation("project");
  if (preview.removed === 0) return <p className="small">{t("cleanup.nothing")}</p>;
  const more = preview.removed - Math.min(preview.tags.length, NAMED);
  return (
    <div role="group" aria-label={t("cleanup.preview")}>
      <p className="small">{t("cleanup.would", { count: preview.removed, total: preview.tags_count })}</p>
      <div className="row wrap registry-same">
        {preview.tags.slice(0, NAMED).map((tag) => (
          <span key={`${tag.repository_id}:${tag.name}`} className="ref-chip small registry-tag" title={moment(tag.updated_at)}>
            <TagIcon sha={tag.is_sha} size={11} />
            <span className="ellipsis">{taggedName(ctx, tag)}</span>
          </span>
        ))}
        {more > 0 && <span className="more-count">+{more}</span>}
      </div>
    </div>
  );
}
