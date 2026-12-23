import { useState } from "react";
import { queryOptions, useAhead, useMutation, useQuery, useQueryClient } from "../../api/query";
import { Container, KeyRound, Trash2 } from "lucide-react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { api, type S } from "../../api/client";
import { ago, size } from "../../words";
import { AS_TYPED, Commands, Empty, ErrorBox, Field, ListHead, Q, Section } from "../../components/ui";
import type { Ctx } from "./Project";
import { giveAccessLink } from "../../machineAccessLink";
import { useConfirm } from "../../shell/dialog";
import { Switch } from "../../components/controls";
import { SaveRow, useSaved } from "../../components/settings";

/** The project's container images (ADR-0022): how to push, images, tags, cleanup. */
export function Registry({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["project", "nav"]);
  const q = useQuery({ queryKey: ["registry", ctx.p.id], queryFn: () => api.get<S["RegistryInfo"]>(`/projects/${ctx.p.id}/registry`) });
  useAhead(ctx.p.can_admin && cleanupOf(ctx));
  return (
    <div className="stack">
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
              <HowTo info={info} />
              {info.repositories.length === 0 ? (
                <Empty>
                  <Container size={28} />
                  <p>{t("registry.empty", { image: "$CI_REGISTRY_IMAGE" })}</p>
                </Empty>
              ) : (
                <div className="stack">
                  {info.repositories.map((r) => (
                    <ImageRepo key={r.id} ctx={ctx} repo={r} />
                  ))}
                </div>
              )}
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
      <p className="small muted">
        {t("registry.how", { user: "$CI_REGISTRY_USER", password: "$CI_REGISTRY_PASSWORD" })}
      </p>
      <Commands text={lines.join("\n")} />
    </details>
  );
}

function ImageRepo({ ctx, repo }: { ctx: Ctx; repo: S["ImageRepository"] }) {
  const { t } = useTranslation(["project", "common"]);
  const qc = useQueryClient();
  const confirm = useConfirm();
  const [open, setOpen] = useState(false);
  const key = ["registry-tags", ctx.p.id, repo.id];
  const tags = useQuery({
    queryKey: key,
    queryFn: () => api.get<S["Tag"][]>(`/projects/${ctx.p.id}/registry/repositories/${repo.id}/tags`),
    enabled: open,
  });
  const [error, setError] = useState<unknown>(null);
  const refresh = () => {
    qc.invalidateQueries({ queryKey: key });
    qc.invalidateQueries({ queryKey: ["registry", ctx.p.id] });
  };
  const delTag = useMutation({
    mutationFn: (tag: string) => api.del(`/projects/${ctx.p.id}/registry/repositories/${repo.id}/tags/${encodeURIComponent(tag)}`),
    onSuccess: refresh,
    onError: setError,
  });
  const delRepo = useMutation({
    mutationFn: () => api.del(`/projects/${ctx.p.id}/registry/repositories/${repo.id}`),
    onSuccess: refresh,
    onError: setError,
  });
  return (
    <section className="card registry-repo" aria-label={t("registry.image", { name: repo.location })}>
      <div className="row wrap">
        <button className="link-btn grow ellipsis mono" onClick={() => setOpen(!open)} aria-expanded={open}>
          {repo.location}
        </button>
        <span className="small faint">
          {t("registry.tags", { count: repo.tags_count })} · {size(repo.size)}
        </span>
        {ctx.p.can_admin && (
          <button
            className="icon-btn"
            title={t("registry.delete_image")}
            aria-label={t("registry.delete_image_name", { name: repo.location })}
            onClick={async () => {
              if (await confirm({ title: t("registry.delete_image_title", { name: repo.location }), body: t("registry.delete_image_body"), action: t("registry.delete_image"), danger: true })) delRepo.mutate();
            }}
          >
            <Trash2 size={15} />
          </button>
        )}
      </div>
      <ErrorBox error={error} />
      {open && (
        <Q q={tags}>
          {(list) =>
            list.length === 0 ? (
              <p className="small muted">{t("registry.no_tags")}</p>
            ) : (
              <div className="list">
                {list.map((tag) => (
                  <div className="item" key={tag.name}>
                    <code className="grow">{tag.name}</code>
                    <span className="small faint mono" title={tag.digest}>
                      {tag.digest.slice(7, 19)}
                    </span>
                    <span className="small faint">{size(tag.total_size)}</span>
                    <span className="small faint">{ago(tag.updated_at)}</span>
                    {ctx.p.can_push && (
                      <button
                        className="icon-btn"
                        title={t("common:actions.delete")}
                        aria-label={t("registry.delete_tag_name", { name: tag.name })}
                        onClick={async () => {
                          const ok = await confirm({
                            title: t("registry.delete_tag_title", { name: tag.name }),
                            body: t("registry.delete_tag_body", { image: `${repo.location}:${tag.name}` }),
                            action: t("registry.delete_tag"),
                            danger: true,
                          });
                          if (ok) delTag.mutate(tag.name);
                        }}
                      >
                        <Trash2 size={15} />
                      </button>
                    )}
                  </div>
                ))}
              </div>
            )
          }
        </Q>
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
  const [note, setNote] = useState<string | null>(null);
  const save = useMutation({
    mutationFn: () => api.put(`/projects/${ctx.p.id}/registry/cleanup_policy`, p),
    onSuccess: () => {
      setError(null);
      setNote(null);
      form.done();
      onSaved();
    },
    onError: setError,
  });
  const run = useMutation({
    mutationFn: () => api.post<{ removed: number }>(`/projects/${ctx.p.id}/registry/cleanup`),
    onSuccess: (r) => {
      setNote(t("cleanup.removed", { count: r.removed }));
      qc.invalidateQueries({ queryKey: ["registry", ctx.p.id] });
    },
    onError: setError,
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
      <SaveRow dirty={form.dirty} busy={save.isPending} saved={form.saved}>
        {p.enabled && (
          <button type="button" className="btn" onClick={() => run.mutate()} disabled={run.isPending}>
            {t("cleanup.run")}
          </button>
        )}
        {note && <span className="small muted">{note}</span>}
      </SaveRow>
    </form>
  );
}
