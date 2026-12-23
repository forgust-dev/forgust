import { useState, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { api, type S } from "../api/client";
import { Plus, Trash2 } from "lucide-react";
import { AS_TYPED, ErrorBox, Field, Q } from "./ui";
import { FormActions, FormDialog, useJustAdded } from "./FormDialog";
import { ListSection } from "./settings";
import { useConfirm } from "../shell/dialog";
import { SecretField } from "./SecretField";

/** Credentials Renovate uses for private registries; passwords are write-only. Inside a
 *  section (a project's dependency updates), or one of their own with `section`. */
export function HostRules({
  base,
  empty: emptyText,
  title: named,
  section,
}: {
  base: string;
  empty: string;
  title?: string;
  section?: { id: string; description: ReactNode };
}) {
  const { t } = useTranslation(["settings", "common"]);
  const title = named ?? t("registries.title");
  const qc = useQueryClient();
  const confirm = useConfirm();
  const key = ["renovate-host-rules", base];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["HostRule"][]>(base) });
  const empty = { match_host: "", host_type: "", username: "", password: "" };
  const [r, setR] = useState(empty);
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const [error, setError] = useState<unknown>(null);
  const refresh = () => qc.invalidateQueries({ queryKey: key });
  const close = () => {
    setAdding(false);
    setR(empty);
    setError(null);
  };
  const add = useMutation({
    mutationFn: () => api.post(base, { ...r, host_type: r.host_type || null }),
    onSuccess: () => {
      fresh.mark(r.match_host);
      close();
      refresh();
    },
    onError: setError,
  });
  const del = useMutation({ mutationFn: (id: number) => api.del(`${base}/${id}`), onSuccess: refresh, onError: setError });
  const list = (
    <>
        {!adding && <ErrorBox error={error} />}
        <Q q={q}>
          {(rules) => (
            <div className="list">
              {rules.length === 0 && <div className="item muted small">{emptyText}</div>}
              {rules.map((h) => (
                <div className={"item" + fresh.fresh(h.match_host)} key={h.id}>
                  <code className="grow">{h.match_host}</code>
                  <span className="small faint">
                    {h.host_type || t("registries.any_type")}
                    {h.username && ` · ${h.username}`}
                  </span>
                  <button
                    type="button"
                    className="icon-btn"
                    title={t("common:actions.delete")}
                    aria-label={t("registries.delete_name", { name: h.match_host })}
                    onClick={async () => {
                      const ok = await confirm({
                        title: t("registries.delete_title", { name: h.match_host }),
                        body: t("registries.delete_body"),
                        action: t("registries.delete"),
                        danger: true,
                      });
                      if (ok) del.mutate(h.id);
                    }}
                  >
                    <Trash2 size={15} />
                  </button>
                </div>
              ))}
            </div>
          )}
        </Q>
    </>
  );
  const form = (
        <form
          className="stack"
          onSubmit={(e) => {
            // in React's tree the window sits inside the dependency updates form: this one is its own
            e.preventDefault();
            e.stopPropagation();
            add.mutate();
          }}
        >
        <ErrorBox error={error} />
        <div className="grid2">
          <Field label={t("registries.host")}>
            <input value={r.match_host} placeholder="npm.example.com" onChange={(e) => setR({ ...r, match_host: e.target.value })} />
          </Field>
          <Field label={t("registries.type")} hint={t("registries.type_hint")}>
            <input value={r.host_type} onChange={(e) => setR({ ...r, host_type: e.target.value })} />
          </Field>
          <Field label={t("mirrors.username")}>
            <input value={r.username} autoComplete="off" {...AS_TYPED} onChange={(e) => setR({ ...r, username: e.target.value })} />
          </Field>
          <SecretField label={t("registries.password")} hint={t("registries.password_hint")} whose={base.startsWith("/admin/") ? "admin" : "projects"} value={r.password} onChange={(e) => setR({ ...r, password: e.target.value })} />
        </div>
        <FormActions label={t("registries.add_registry")} busy={add.isPending} disabled={!r.match_host || !r.password} onCancel={close} />
        </form>
  );
  if (section)
    return (
      <ListSection id={section.id} title={title} description={section.description} add={t("registries.add")} adding={adding} onAdd={() => setAdding(true)} onClose={close} form={form}>
        {list}
      </ListSection>
    );
  return (
    <div className="stack" style={{ marginTop: 16 }}>
      <h3 className="small">{title}</h3>
      {list}
      <div>
        <button type="button" className="btn small" onClick={() => setAdding(true)}>
          <Plus size={14} /> {t("registries.add")}
        </button>
      </div>
      <FormDialog open={adding} onClose={close} title={t("registries.add")}>
        {form}
      </FormDialog>
    </div>
  );
}
