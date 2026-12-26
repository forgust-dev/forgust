import { useState, type ReactNode } from "react";
import i18next from "i18next";
import { useTranslation } from "react-i18next";
import { useMutation, useQuery, useQueryClient } from "../api/query";
import { api, type S } from "../api/client";
import { ago, listed } from "../words";
import { AS_TYPED, ErrorBox, Field, levelName, NewSecret, Q, StateBadge } from "./ui";
import { Select } from "./controls";
import { EmptyRow, ListSection } from "./settings";
import { FormActions, FormDialog, useJustAdded } from "./FormDialog";
import { useConfirm } from "../shell/dialog";
import { SecretField } from "./SecretField";
import { CircleCheck, CircleX, Clock, RefreshCw, Trash2 } from "lucide-react";

const EVENTS = ["push", "merge_request", "issue", "confidential_issue", "note", "confidential_note", "release", "pipeline", "build"];

/** What a hook posts: the JSON payload, or one message for a chat app's incoming webhook. */
const FORMATS = [
  { value: "generic" },
  { value: "slack", label: "Slack" }, // not words: a product
  { value: "mattermost", label: "Mattermost" }, // not words: a product
  { value: "discord", label: "Discord" }, // not words: a product
  { value: "matrix", label: "Matrix (hookshot)" }, // not words: a product
  { value: "teams", label: "Microsoft Teams (workflow)" }, // not words: a product
];
const formatName = (f: string) => FORMATS.find((x) => x.value === f)?.label?.split(" (")[0] ?? f;

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "settings");
/** What an event is, in words, for a hook's line. */
const eventWords = (e: string) => say(`webhooks.event.${e as "push"}`, { defaultValue: e });

/** The header that signs a delivery. */
const SIGNATURE = "X-Forgust-Signature: sha256=HMAC(secret, body)"; // not words: a header

/** Where the server's public keys are, for the signatures its deliveries carry. */
const KEYS = "/.well-known/http-message-signatures-directory"; // not words: a path

/** A new Standard Webhooks secret: `whsec_` and 32 random bytes in base64. */
const newSecret = () => "whsec_" + btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(32))));

/** A webhook's secret, typed or made here (`onGenerate`: it is then shown, once saved). */
function HookSecret({ base, value, onChange, onGenerate }: { base: string; value: string; onChange: (v: string) => void; onGenerate: (v: string) => void }) {
  const { t } = useTranslation("settings");
  return (
    <div className="stack">
      <SecretField label={t("webhooks.secret")} hint={t("webhooks.secret_signs", { header: SIGNATURE, prefix: "whsec_" })} whose={base.startsWith("/projects/") ? "projects" : undefined} value={value} onChange={(e) => onChange(e.target.value)} />
      <div>
        <button
          type="button"
          className="btn small"
          onClick={() => {
            const made = newSecret();
            onGenerate(made);
            onChange(made);
          }}
        >
          <RefreshCw size={13} aria-hidden /> {t("webhooks.generate_secret")}
        </button>
      </div>
    </div>
  );
}

/** The window that gives the webhook `id`, off since its secret was lost, another: it is on again. */
function RenewSecret({ base, id, onClose }: { base: string; id: number | null; onClose: () => void }) {
  const { t } = useTranslation("settings");
  const qc = useQueryClient();
  const [secret, setSecret] = useState("");
  const [generated, setGenerated] = useState("");
  const save = useMutation({
    mutationFn: () => api.put(`${base}/hooks/${id}/secret`, { secret }),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["hooks", base] });
      // one made here is shown first
      if (secret !== generated) close();
    },
  });
  const close = () => {
    onClose();
    setSecret("");
    setGenerated("");
    save.reset();
  };
  return (
    <FormDialog
      open={id != null}
      onClose={close}
      title={t("webhooks.new_secret")}
      keep={save.isPending}
      result={save.isSuccess && <NewSecret token={generated} note={t("webhooks.copy_secret")} />}
    >
      <form
        className="stack"
        aria-label={t("webhooks.new_secret")}
        onSubmit={(e) => {
          e.preventDefault();
          save.mutate();
        }}
      >
        <ErrorBox error={save.error} />
        <HookSecret base={base} value={secret} onChange={setSecret} onGenerate={setGenerated} />
        <FormActions label={t("webhooks.save_secret")} disabled={!secret} busy={save.isPending} keep onCancel={close} />
      </form>
    </FormDialog>
  );
}

/** Webhooks of a project (`/projects/:id`) or group (`/groups/:id`). */
export function Webhooks({ base, title, description }: { base: string; title: string; description: ReactNode }) {
  const { t } = useTranslation(["settings", "common"]);
  const qc = useQueryClient();
  const confirm = useConfirm();
  const key = ["hooks", base];
  const list = useQuery({ queryKey: key, queryFn: () => api.get<S["Webhook"][]>(`${base}/hooks`) });
  const [url, setUrl] = useState("");
  const [secret, setSecret] = useState("");
  // the secret made here, and whether its hook was added: it is then shown, once
  const [generated, setGenerated] = useState("");
  const [added, setAdded] = useState(false);
  const [events, setEvents] = useState<string[]>(["push", "merge_request"]);
  const [format, setFormat] = useState("generic");
  const [open, setOpen] = useState<number | null>(null);
  // the webhook given another secret
  const [renewing, setRenewing] = useState<number | null>(null);
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const [error, setError] = useState<unknown>(null);
  const close = () => {
    // its row, seen once the window that showed its secret is gone
    if (added) fresh.mark(url);
    setAdding(false);
    setUrl("");
    setSecret("");
    setGenerated("");
    setAdded(false);
    setError(null);
  };
  const add = useMutation({
    mutationFn: () => api.post(`${base}/hooks`, { url, secret, events, format }),
    onSuccess: () => {
      if (generated && secret === generated) setAdded(true);
      else {
        fresh.mark(url);
        close();
      }
      qc.invalidateQueries({ queryKey: key });
    },
    onError: setError,
  });
  const del = useMutation({ mutationFn: (id: number) => api.del(`${base}/hooks/${id}`), onSuccess: () => qc.invalidateQueries({ queryKey: key }) });
  return (
    <ListSection
      id="webhooks"
      title={title}
      description={description}
      add={t("webhooks.add")}
      adding={adding}
      onClose={close}
      onAdd={() => setAdding(true)}
      keep={add.isPending}
      result={added && <NewSecret token={generated} note={t("webhooks.copy_secret")} />}
      resultTitle={t("webhooks.added")}
      form={
      <form
        className="stack"
        aria-label={t("webhooks.new")}
        onSubmit={(e) => {
          e.preventDefault();
          add.mutate();
        }}
      >
        <ErrorBox error={error} />
        <div className="grid2">
          <Field label={t("webhooks.url")} hint={t("webhooks.url_hint")}>
            <input inputMode="url" {...AS_TYPED} placeholder="https://ci.example.com/hooks/forgust" value={url} onChange={(e) => setUrl(e.target.value)} />
          </Field>
          <HookSecret base={base} value={secret} onChange={setSecret} onGenerate={setGenerated} />
        </div>
        <Field
          label={t("webhooks.posts")}
          hint={
            format === "generic" ? t("webhooks.json_signed", { keys: KEYS }) : t("webhooks.chat_hint")
          }
        >
          <Select label={t("webhooks.posts")} value={format} onChange={setFormat} options={FORMATS.map(({ value, label }) => ({ value, label: label ?? t("webhooks.json") }))} />
        </Field>
        <div className="row wrap" style={{ gap: 16 }}>
          {EVENTS.map((ev) => (
            <label key={ev} className="check">
              <input type="checkbox" checked={events.includes(ev)} onChange={(e) => setEvents(e.target.checked ? [...events, ev] : events.filter((x) => x !== ev))} />
              <code>{ev}</code>
            </label>
          ))}
        </div>
        <FormActions label={t("webhooks.add_webhook")} disabled={!url || events.length === 0} busy={add.isPending} keep onCancel={close} />
      </form>
      }
    >
      <RenewSecret base={base} id={renewing} onClose={() => setRenewing(null)} />
      <Q q={list}>
        {(hooks) =>
          hooks.length === 0 ? (
            <EmptyRow>{t("webhooks.empty")}</EmptyRow>
          ) : (
            <div className="list">
              {hooks.map((h) => (
                <div key={h.id} className="list-group">
                  <div className={"item" + fresh.fresh(h.url)}>
                    <div className="grow" style={{ minWidth: 0 }}>
                      <code className="ellipsis" style={{ display: "block" }} title={h.url}>
                        {h.url}
                      </code>
                      <div className="small muted">
                        {t(h.format === "generic" ? "webhooks.called_on" : "webhooks.posts_on", { app: formatName(h.format), events: listed(h.events.map(eventWords)) })}
                      </div>
                      {!h.enabled && <div className="small">{t("webhooks.off")}</div>}
                    </div>
                    <div className="row" style={{ flex: "none", gap: 6 }}>
                      {!h.enabled && (
                        <button className="btn small" onClick={() => setRenewing(h.id)}>
                          {t("webhooks.new_secret")}
                        </button>
                      )}
                      <button className="btn small" onClick={() => setOpen(open === h.id ? null : h.id)}>
                        {t("webhooks.deliveries")}
                      </button>
                      <button
                        className="icon-btn"
                        title={t("common:actions.delete")}
                        aria-label={t("webhooks.delete_url", { url: h.url })}
                        onClick={async () => {
                          const ok = await confirm({
                            title: t("webhooks.delete_title", { url: h.url }),
                            body: t("webhooks.delete_body"),
                            action: t("webhooks.delete"),
                            danger: true,
                          });
                          if (ok) del.mutate(h.id);
                        }}
                      >
                        <Trash2 size={15} />
                      </button>
                    </div>
                  </div>
                  {open === h.id && <Deliveries base={base} id={h.id} signed={h.format === "generic"} />}
                </div>
              ))}
            </div>
          )
        }
      </Q>
    </ListSection>
  );
}

function Deliveries({ base, id, signed }: { base: string; id: number; signed: boolean }) {
  const { t } = useTranslation("settings");
  const q = useQuery({ queryKey: ["deliveries", base, id], queryFn: () => api.get<S["Delivery"][]>(`${base}/hooks/${id}/deliveries`) });
  return (
    <div style={{ padding: "0 14px 10px" }}>
      {signed && <p className="muted small">{t("webhooks.check_hook_id", { header: `X-Forgust-Hook-Id: ${id}` })}</p>}
      <Q q={q}>
        {(list) =>
          list.length === 0 ? (
            <p className="muted small">{t("webhooks.no_deliveries")}</p>
          ) : (
            <table className="small" style={{ width: "100%", borderCollapse: "collapse" }}>
              <tbody>
                {list.map((d) => (
                  <tr key={d.id}>
                    <td>
                      {d.status === "delivered" ? (
                        <StateBadge tone="ok" icon={CircleCheck}>
                          {t("webhooks.delivered")}
                        </StateBadge>
                      ) : d.status === "failed" ? (
                        <StateBadge tone="danger" icon={CircleX}>
                          {t("webhooks.failed")}
                        </StateBadge>
                      ) : (
                        <StateBadge tone="neutral" icon={Clock}>
                          {t(`webhooks.status.${d.status as "pending"}`, { defaultValue: d.status[0].toUpperCase() + d.status.slice(1) })}
                        </StateBadge>
                      )}
                    </td>
                    <td>
                      <code>{d.event}</code>
                    </td>
                    <td>{d.response_code ?? "—"}</td>
                    <td className="muted">{d.error ?? ""}</td>
                    <td className="faint">
                      {t("webhooks.attempts", { count: d.attempts, ms: d.duration_ms ?? 0, when: ago(d.created_at) })}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )
        }
      </Q>
    </div>
  );
}

/** Approval rules: N approvals from users with at least a role. */
export function ApprovalRules({ projectId }: { projectId: number }) {
  const { t } = useTranslation(["settings", "common"]);
  const qc = useQueryClient();
  const confirm = useConfirm();
  const key = ["rules", projectId];
  const list = useQuery({ queryKey: key, queryFn: () => api.get<S["ApprovalRule"][]>(`/projects/${projectId}/approval_rules`) });
  const [name, setName] = useState("Maintainers"); // not words: the rule's name, as the server keeps it
  const [required, setRequired] = useState(1);
  const [level, setLevel] = useState("maintainer");
  const [error, setError] = useState<unknown>(null);
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const close = () => {
    setAdding(false);
    setError(null);
  };
  const save = useMutation({
    mutationFn: () => api.post(`/projects/${projectId}/approval_rules`, { name, approvals_required: required, min_access_level: level }),
    onSuccess: () => {
      fresh.mark(name);
      close();
      qc.invalidateQueries({ queryKey: key });
    },
    onError: setError,
  });
  const del = useMutation({ mutationFn: (id: number) => api.del(`/projects/${projectId}/approval_rules/${id}`), onSuccess: () => qc.invalidateQueries({ queryKey: key }) });
  const names: Record<number, string> = { 20: "reporter", 30: "developer", 40: "maintainer", 50: "owner" };
  return (
    <ListSection
      id="approvals"
      title={t("approvals.title")}
      description={t("approvals.description")}
      add={t("approvals.add")}
      adding={adding}
      onClose={close}
      onAdd={() => setAdding(true)}
      form={
      <form
        className="stack"
        aria-label={t("approvals.new")}
        onSubmit={(e) => {
          e.preventDefault();
          save.mutate();
        }}
      >
        <ErrorBox error={error} />
        <div className="row wrap">
        <input style={{ width: 200 }} value={name} onChange={(e) => setName(e.target.value)} aria-label={t("approvals.name")} />
        <input style={{ width: 80 }} type="number" min={1} max={20} value={required} onChange={(e) => setRequired(Number(e.target.value))} aria-label={t("approvals.required")} />
        <span className="muted">{t("approvals.from")}</span>
        <Select
          style={{ width: 200 }}
          value={level}
          onChange={setLevel}
          label={t("approvals.role")}
          options={["reporter", "developer", "maintainer", "owner"].map((l) => ({ value: l, label: t("approvals.and_above", { role: levelName(l) }) }))}
        />
        </div>
        <FormActions label={t("approvals.add_rule")} busy={save.isPending} onCancel={close} />
      </form>
      }
    >
      <Q q={list}>
        {(rules) =>
          rules.length === 0 ? (
            <EmptyRow>{t("approvals.empty")}</EmptyRow>
          ) : (
            <div className="list">
              {rules.map((r) => (
                <div className={"item" + fresh.fresh(r.name)} key={r.id}>
                  <div className="grow">
                    <strong>{r.name}</strong>
                    <div className="small muted">
                      {t("approvals.needs", { count: r.approvals_required, role: levelName(names[r.min_access_level] ?? "maintainer") })}
                    </div>
                  </div>
                  <button
                    className="icon-btn"
                    title={t("common:actions.delete")}
                    aria-label={t("approvals.delete_name", { name: r.name })}
                    onClick={async () => {
                      const ok = await confirm({
                        title: t("approvals.delete_title", { name: r.name }),
                        body: t("approvals.delete_body", { count: r.approvals_required }),
                        action: t("approvals.delete"),
                        danger: true,
                      });
                      if (ok) del.mutate(r.id);
                    }}
                  >
                    <Trash2 size={15} />
                  </button>
                </div>
              ))}
            </div>
          )
        }
      </Q>
    </ListSection>
  );
}
