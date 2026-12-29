import { useState, type FormEvent } from "react";
import { Ban, BookOpen, CalendarDays, Code2, KeyRound, Plus, Scale, UserRound, Weight } from "lucide-react";
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { queryOptions, useMutation, useQuery, useQueryClient } from "../../api/query";
import { api, enc, type S } from "../../api/client";
import { ago, moment, size } from "../../words";
import { Badge, Commands, CopyCommand, CopyIcon, Empty, ErrorBox, Field, FilterTabs, ListHead, NotFound, Q, StateBadge, useCopy } from "../../components/ui";
import { Segmented } from "../../components/controls";
import { DetailHead } from "../../components/DetailHead";
import { FormActions, FormDialog } from "../../components/FormDialog";
import { Markdown } from "../../components/Markdown";
import { PythonIcon } from "../../components/brands";
import { registryLink } from "../../components/registry";
import { pipInstall, twineUpload, uvAdd, uvPublish, uvSignIn, type PythonIndex } from "../../components/packages";
import { giveAccessLink } from "../../machineAccessLink";
import { packageQuery } from "../../prefetch";
import { useToast } from "../../shell/toast";
import { usePageTitle } from "../../shell/title";
import { Fact, OfCommit, OVER_LIST, PushedBy, PushWindow, RowTime, usePushWindow, useRemove } from "../../components/pushed";
import type { Ctx } from "./Project";

type Version = S["PackageVersion"];
type Detail = S["PackageVersionDetail"];

/** Under the registries' own key: a file published, yanked or deleted reads it again (`useRegistryLive`). */
const packages = (ctx: Ctx) => ["registry", ctx.p.id, "packages"];
const link = (ctx: Ctx, id?: number, version?: string) => registryLink(ctx.web, "python", id, version);

/** The project's Python packages (`python_packages`): what it holds, how to publish (`/new`, over the list),
 *  a package (`/<package>`), one of its versions (`/<package>/<version>`). */
export function PackagesRoute({ ctx, more }: { ctx: Ctx; more: string[] }) {
  const publish = more.length === 1 && more[0] === "new";
  if (more.length === 0 || publish) return <Packages ctx={ctx} publish={publish} />;
  if (!/^\d+$/.test(more[0]) || more.length > 2) return <NotFound />;
  return <PackagePage key={more.join("/")} ctx={ctx} id={Number(more[0])} version={more[1]} />;
}

const listOf = (ctx: Ctx) => queryOptions({ queryKey: packages(ctx), queryFn: () => api.get<S["PackageSummary"][]>(`/projects/${ctx.p.id}/packages`) });

function Packages({ ctx, publish }: { ctx: Ctx; publish: boolean }) {
  const { t } = useTranslation(["project", "nav", "common"]);
  const q = useQuery(listOf(ctx));
  const list = link(ctx);
  const at = ctx.p.packages?.python;
  const can = ctx.p.can_push && !ctx.p.archived;
  const holds = q.data && q.data.length > 0;
  const window = usePushWindow(list, publish, can, holds);
  return (
    <div className="stack list-page">
      <ListHead title={t("nav:menu.python")} sub={t("packages.sub")}>
        {can && holds && (
          <>
            {ctx.p.can_admin && (
              <Link className="btn" to={giveAccessLink(ctx.web, "pull_packages")}>
                <KeyRound size={14} /> {t("packages.from_server")}
              </Link>
            )}
            <Link className="btn primary" to={`${list}/new`} state={OVER_LIST}>
              <Plus size={14} /> {t("packages.publish")}
            </Link>
          </>
        )}
      </ListHead>
      <Q q={q}>
        {(held) =>
          !at ? (
            <Empty>{t("packages.off")}</Empty>
          ) : (
            <>
              {held.length > 0 ? (
                <div className="list rows">
                  {held.map((k) => (
                    <PackageRow key={k.id} ctx={ctx} at={at} k={k} />
                  ))}
                </div>
              ) : (
                <Empty>
                  <PythonIcon size={28} />
                  <p>{t(can ? "packages.empty" : "packages.none")}</p>
                </Empty>
              )}
              {can && !holds && (
                <section className="registry-push" aria-label={t("packages.publish")}>
                  <HowToPublish at={at} />
                </section>
              )}
              <PushWindow {...window} title={t("packages.publish")}>
                <HowToPublish at={at} />
              </PushWindow>
            </>
          )
        }
      </Q>
    </div>
  );
}

/** The commands that publish one, and who they sign in as. */
function HowToPublish({ at }: { at: PythonIndex }) {
  const { t } = useTranslation("project");
  const [by, setBy] = useState<"uv" | "twine">("uv");
  const text = by === "uv" ? `uv build\n${uvPublish(at)}` : `python -m build\n${twineUpload(at)}`; // not words: commands
  return (
    <>
      <div className="row">
        <Segmented
          value={by}
          onChange={setBy}
          label={t("packages.with")}
          options={[
            { value: "uv", label: "uv" }, // not words: a tool
            { value: "twine", label: "twine" }, // not words: a tool
          ]}
        />
      </div>
      <Commands text={text} />
      <p className="small muted">{t("packages.sign_in", { scope: "write_package_registry", user: "gitlab-ci-token", password: "$CI_JOB_TOKEN" })}</p>
      <p className="small muted">{t("packages.once")}</p>
    </>
  );
}

function PackageRow({ ctx, at, k }: { ctx: Ctx; at: PythonIndex; k: S["PackageSummary"] }) {
  const { t } = useTranslation("project");
  return (
    <section className="item" aria-label={t("packages.one", { name: k.display_name })}>
      <span className="row-icon faint">
        <PythonIcon size={16} />
      </span>
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title">
          <Link to={link(ctx, k.id)} className="registry-path">
            {k.display_name}
          </Link>
        </div>
        <div className="row-meta">
          <Link to={link(ctx, k.id, k.latest.version)}>{k.latest.version}</Link>
          {k.latest.yanked_at && <Yanked />}
          {k.latest.summary && <span className="ellipsis">{k.latest.summary}</span>}
          <span>{t("packages.versions_count", { count: k.versions_count })}</span>
          <span className="row-when">{ago(k.latest.created_at)}</span>
        </div>
      </div>
      <RowTime at={k.latest.created_at} />
      <CopyCommand text={uvAdd(at, k.name)} of={k.display_name} />
    </section>
  );
}

function Yanked() {
  const { t } = useTranslation("project");
  return (
    <StateBadge tone="warn" icon={Ban}>
      {t("packages.yanked")}
    </StateBadge>
  );
}

/** A package, by its latest version; or one version of it. */
function PackagePage({ ctx, id, version }: { ctx: Ctx; id: number; version?: string }) {
  const { t } = useTranslation("project");
  const { going, remove } = useRemove(ctx.p.id);
  const at = ctx.p.packages?.python;
  const q = useQuery({ ...packageQuery(ctx.p.id, id), enabled: !going });
  const shown = version ?? q.data?.latest;
  const v = useQuery({
    queryKey: [...packages(ctx), id, "version", shown],
    queryFn: () => api.get<Detail>(`/projects/${ctx.p.id}/packages/${id}/versions/${enc(shown!)}`),
    enabled: !going && !!shown,
  });
  usePageTitle(q.data && t("packages.one", { name: version ? `${q.data.display_name} ${version}` : q.data.display_name }));
  return (
    <Q q={q}>
      {(k) => (
        <Q q={v}>
          {(d) => (
            <div className="stack">
              <Head ctx={ctx} k={k} d={d} whole={!version} remove={remove} />
              {d.version.yanked_at && (
                <div className="alert warn">
                  {d.version.yanked_reason ? t("packages.yanked_why", { reason: d.version.yanked_reason.replace(/\.$/, "") }) : t("packages.yanked_says")}
                </div>
              )}
              <div className="repo-layout chart-layout">
                <div className="repo-main stack">
                  {at && <Install ctx={ctx} at={at} name={k.name} version={version} />}
                  <Contents ctx={ctx} k={k} d={d} />
                </div>
                <aside className="repo-about" aria-label={t("registry.about")}>
                  <About d={d} />
                  <Requires about={d.about} />
                </aside>
              </div>
            </div>
          )}
        </Q>
      )}
    </Q>
  );
}

/** What it is, who published it; a Developer yanks a version, a Maintainer deletes it, or the package. */
function Head({ ctx, k, d, whole, remove }: { ctx: Ctx; k: S["PackageDetail"]; d: Detail; whole: boolean; remove: ReturnType<typeof useRemove>["remove"] }) {
  const { t } = useTranslation("project");
  const toast = useToast();
  const qc = useQueryClient();
  const [yanking, setYanking] = useState(false);
  const v = d.version;
  const name = whole ? k.display_name : `${k.display_name} ${v.version}`;
  const at = `packages/${k.id}`;
  const versionAt = `${at}/versions/${enc(v.version)}`;
  const refresh = () => qc.invalidateQueries({ queryKey: packages(ctx) });
  const unyank = useMutation({ mutationFn: () => api.post(`/projects/${ctx.p.id}/${versionAt}/unyank`, {}), onSuccess: refresh, onError: (e) => toast.error(e) });
  const asks = whole
    ? { title: t("packages.delete_title", { name }), body: t("packages.delete_body", { count: k.versions.length }), action: t("packages.delete") }
    : { title: t("packages.delete_version_title", { name }), body: t("packages.delete_version_body"), action: t("packages.delete_version") };
  // its last version gone, the package is too
  const left = whole || k.versions.length === 1 ? link(ctx) : link(ctx, k.id);
  const can = ctx.p.can_push && !ctx.p.archived;
  return (
    <>
      <DetailHead
        state={
          <>
            {v.yanked_at && <Yanked />}
            {whole && <Link to={link(ctx, k.id, v.version)}>{v.version}</Link>}
            {!whole && v.version === k.latest && <Badge>{t("packages.latest")}</Badge>}
            <span title={moment(v.created_at)}>{t("packages.published", { when: ago(v.created_at) })}</span>
            <PushedBy ctx={ctx} of={{ job_id: v.job_id, job_name: v.job_name, pushed_by: v.published_by }} />
            <OfCommit ctx={ctx} of={{ sha: v.sha, commit_title: null }} />
          </>
        }
        title={
          whole ? (
            k.display_name
          ) : (
            <>
              <Link className="registry-of" to={link(ctx, k.id)}>
                {k.display_name}
              </Link>{" "}
              {v.version}
            </>
          )
        }
        words={
          can &&
          !whole &&
          (v.yanked_at ? (
            <button type="button" className="btn small" disabled={unyank.isPending} aria-busy={unyank.isPending || undefined} onClick={() => unyank.mutate()}>
              {t("packages.unyank")}
            </button>
          ) : (
            <button type="button" className="btn small" onClick={() => setYanking(true)}>
              {t("packages.yank")}
            </button>
          ))
        }
        remove={
          ctx.p.can_admin &&
          !ctx.p.archived && {
            label: t("packages.delete_name", { name }),
            title: t(whole ? "packages.delete" : "packages.delete_version"),
            onClick: () => remove(whole ? at : versionAt, left, asks, t("packages.deleted", { name })),
          }
        }
      />
      <FormDialog open={yanking} onClose={() => setYanking(false)} title={t("packages.yank_title", { name })}>
        {yanking && (
          <YankForm
            url={`/projects/${ctx.p.id}/${versionAt}/yank`}
            onDone={() => {
              setYanking(false);
              refresh();
            }}
            onCancel={() => setYanking(false)}
          />
        )}
      </FormDialog>
    </>
  );
}

function YankForm({ url, onDone, onCancel }: { url: string; onDone: () => void; onCancel: () => void }) {
  const { t } = useTranslation("project");
  const [reason, setReason] = useState("");
  const yank = useMutation({ mutationFn: () => api.post(url, { reason }), onSuccess: onDone });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    yank.mutate();
  };
  return (
    <form className="stack" onSubmit={submit}>
      <p className="muted" style={{ margin: 0 }}>
        {t("packages.yank_about")}
      </p>
      <Field label={t("packages.reason")} hint={t("packages.reason_hint")}>
        <input value={reason} maxLength={500} onChange={(e) => setReason(e.target.value)} />
      </Field>
      <ErrorBox error={yank.error} />
      <FormActions label={t("packages.yank")} busy={yank.isPending} onCancel={onCancel} />
    </form>
  );
}

/** The commands that install it: a public project's by anyone, another's once signed in. */
function Install({ ctx, at, name, version }: { ctx: Ctx; at: PythonIndex; name: string; version?: string }) {
  const { t } = useTranslation("project");
  const [by, setBy] = useState<"uv" | "pip">("uv");
  const open = ctx.p.visibility === "public";
  const what = version ? `${name}==${version}` : name;
  // not words: what stands for one's own
  const [user, token] = ["USERNAME", "TOKEN"];
  const uv = `${open ? "" : `${uvSignIn(at, user, token)}\n`}${uvAdd(at, what)}`;
  return (
    <section className="stack registry-pull" aria-label={t("packages.install")}>
      <div className="row wrap">
        <h2 className="section-title">{t("packages.install")}</h2>
        <span className="grow" />
        <Segmented
          value={by}
          onChange={setBy}
          label={t("packages.with")}
          options={[
            { value: "uv", label: "uv" }, // not words: a tool
            { value: "pip", label: "pip" }, // not words: a tool
          ]}
        />
      </div>
      <Commands text={by === "uv" ? uv : pipInstall(at, what, open ? undefined : `${user}:${token}`)} />
      <p className="small muted">
        <Trans t={t} i18nKey={by === "uv" ? "packages.uv_says" : "packages.pip_says"} components={{ code: <code /> }} />
        {!open && <> {t("packages.token_says", { scope: "read_package_registry" })}</>}
      </p>
    </section>
  );
}

type Tab = "readme" | "versions" | "files";

function Contents({ ctx, k, d }: { ctx: Ctx; k: S["PackageDetail"]; d: Detail }) {
  const { t } = useTranslation("project");
  const [tab, setTab] = useState<Tab>("readme");
  return (
    <section className="stack">
      <div className="list-toolbar">
        <FilterTabs
          label={t("packages.contents")}
          value={tab}
          onChange={setTab}
          options={[
            { value: "readme", label: t("packages.readme") },
            { value: "versions", label: t("packages.versions"), count: k.versions.length },
            { value: "files", label: t("packages.files"), count: d.files.length },
          ]}
        />
      </div>
      {tab === "readme" && (d.readme_html ? <Markdown className="markdown" html={d.readme_html} /> : <Empty>{t("packages.no_readme")}</Empty>)}
      {tab === "versions" && (
        <div className="list rows">
          {k.versions.map((v) => (
            <VersionRow key={v.id} ctx={ctx} k={k} v={v} />
          ))}
        </div>
      )}
      {tab === "files" && (
        <div className="list rows">
          {d.files.map((f) => (
            <FileRow key={f.id} f={f} href={`/api/v1/projects/${ctx.p.id}/packages/${k.id}/files/${f.id}`} />
          ))}
        </div>
      )}
    </section>
  );
}

function VersionRow({ ctx, k, v }: { ctx: Ctx; k: S["PackageDetail"]; v: Version }) {
  const { t } = useTranslation("project");
  return (
    <section className="item" aria-label={v.version}>
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title wrap">
          <Link to={link(ctx, k.id, v.version)}>{v.version}</Link>
          {v.version === k.latest && <Badge>{t("packages.latest")}</Badge>}
          {v.yanked_at && <Yanked />}
        </div>
        <div className="row-meta">
          <span>{size(v.size)}</span>
          <PushedBy ctx={ctx} of={{ job_id: v.job_id, job_name: v.job_name, pushed_by: v.published_by }} />
          <OfCommit ctx={ctx} of={{ sha: v.sha, commit_title: null }} />
          <span className="row-when">{ago(v.created_at)}</span>
        </div>
      </div>
      <RowTime at={v.created_at} />
    </section>
  );
}

function FileRow({ f, href }: { f: S["PackageFile"]; href: string }) {
  const { t } = useTranslation("project");
  const [copied, copy] = useCopy();
  return (
    <section className="item" aria-label={f.name}>
      <div className="grow" style={{ minWidth: 0 }}>
        <div className="row-title">
          <a className="registry-path" href={href} download>
            {f.name}
          </a>
        </div>
        <div className="row-meta">
          <span>{size(f.size)}</span>
          <span className="sha-copy">
            <code title={f.sha256}>{f.sha256.slice(0, 12)}</code>
            <button type="button" className="icon-btn" title={t("packages.copy_sha")} aria-label={t("packages.copy_sha")} onClick={() => copy(f.sha256)}>
              <CopyIcon copied={copied} size={13} />
            </button>
          </span>
        </div>
      </div>
    </section>
  );
}

function About({ d }: { d: Detail }) {
  const { t } = useTranslation("project");
  const { about, version } = d;
  return (
    <section className="side-card">
      <h2>{t("registry.about")}</h2>
      {about.summary && <p className="package-summary">{about.summary}</p>}
      <dl className="registry-facts">
        {about.requires_python && (
          <Fact icon={Code2} name={t("packages.python")}>
            <code>{about.requires_python}</code>
          </Fact>
        )}
        {about.license && (
          <Fact icon={Scale} name={t("packages.license")}>
            {about.license}
          </Fact>
        )}
        {about.author && (
          <Fact icon={UserRound} name={t("packages.author")}>
            {about.author}
          </Fact>
        )}
        <Fact icon={Weight} name={t("registry.size")}>
          {size(version.size)}
        </Fact>
        <Fact icon={CalendarDays} name={t("packages.date")}>
          <span title={moment(version.created_at)}>{ago(version.created_at)}</span>
        </Fact>
        {about.urls.length > 0 && (
          <Fact icon={BookOpen} name={t("packages.links")}>
            <ul className="package-links">
              {about.urls.map((u) => (
                <li key={u.url}>
                  <a href={u.url} rel="noopener noreferrer nofollow" title={u.url}>
                    {u.label}
                  </a>
                </li>
              ))}
            </ul>
          </Fact>
        )}
      </dl>
    </section>
  );
}

function Requires({ about }: { about: S["PythonMetadata"] }) {
  const { t } = useTranslation("project");
  if (about.requires.length === 0) return null;
  return (
    <section className="side-card">
      <h2>
        {t("packages.requires")}
        <span className="section-count"> {about.requires.length}</span>
      </h2>
      <ul className="package-requires">
        {about.requires.map((r) => (
          <li key={r}>
            <code>{r}</code>
          </li>
        ))}
      </ul>
    </section>
  );
}
