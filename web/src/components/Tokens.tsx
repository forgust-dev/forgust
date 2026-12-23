import { useState, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { api, LEVELS, type S } from "../api/client";
import { ago, day } from "../words";
import { Badge, ErrorBox, Field, LevelSelect, NewSecret, Q, StateBadge, levelMark } from "./ui";
import { EmptyRow, ListSection } from "./settings";
import { FormActions, useJustAdded } from "./FormDialog";
import { Ban } from "lucide-react";
import { useConfirm } from "../shell/dialog";

const SCOPES = ["api", "read_api", "read_repository", "write_repository", "mcp"];

/** Project or group access tokens (bot users, ADR-0015). */
/**
 * A list behind `url`, with its create (POST `url`) and delete (DELETE
 * `url/id`): both refresh the list (`refresh`, for other writes), and either one's error shows in `error`.
 */
export function useCrudList<T, N = unknown>(queryKey: unknown[], url: string, onAdded: (n: N) => void) {
  const qc = useQueryClient();
  const list = useQuery({ queryKey, queryFn: () => api.get<T[]>(url) });
  const [error, setError] = useState<unknown>(null);
  const refresh = () => qc.invalidateQueries({ queryKey });
  const add = useMutation({
    mutationFn: (body: object) => api.post<N>(url, body),
    onSuccess: (n) => {
      onAdded(n);
      refresh();
    },
    onError: setError,
  });
  const remove = useMutation({ mutationFn: (id: number) => api.del(`${url}/${id}`), onSuccess: refresh, onError: setError });
  return { list, add, remove, refresh, error, setError };
}

export function AccessTokens({ base, title, description }: { base: string; title: string; description: ReactNode }) {
  const { t } = useTranslation("settings");
  const [name, setName] = useState("");
  const [level, setLevel] = useState("developer");
  const [scopes, setScopes] = useState<string[]>(["read_repository"]);
  const [created, setCreated] = useState<S["NewToken"] | null>(null);
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  // the new token is shown once: in the window, in place of its form, until Done
  const { list, add: create, remove: revoke, error, setError } = useCrudList<S["AccessTokenDto"], S["NewToken"]>(["access-tokens", base], `${base}/access_tokens`, setCreated);
  const confirm = useConfirm();
  const close = () => {
    // the row came in behind the window: highlighted once it is in view
    if (created) fresh.mark(created.username ?? "");
    setAdding(false);
    setCreated(null);
    setName("");
    setError(null);
  };
  return (
    <ListSection
      id="access-tokens"
      title={title}
      description={description}
      add={t("access_tokens.add")}
      result={created && <NewSecret token={created.token} username={created.username} />}
      resultTitle={t("access_tokens.created")}
      adding={adding}
      onClose={close}
      onAdd={() => {
        setCreated(null);
        setAdding(true);
      }}
      form={
        <form
          className="stack"
          aria-label={t("access_tokens.new")}
          onSubmit={(e) => {
            e.preventDefault();
            create.mutate({ name, access_level: level, scopes });
          }}
        >
          <ErrorBox error={error} />
          <div className="grid2">
            <Field label={t("general.name")}>
              <input value={name} onChange={(e) => setName(e.target.value)} />
            </Field>
            <Field label={t("access_tokens.role")}>
              <LevelSelect value={level} onChange={setLevel} levels={LEVELS.slice(0, 4)} />
            </Field>
          </div>
          <ScopePicker scopes={scopes} onChange={setScopes} />
          <FormActions label={t("access_tokens.create")} disabled={!name} busy={create.isPending} onCancel={close} />
        </form>
      }
    >
      {!adding && <ErrorBox error={error} />}
      <Q q={list}>
        {(tokens) =>
          tokens.length === 0 ? (
            <EmptyRow>{t("access_tokens.empty")}</EmptyRow>
          ) : (
            <div className="list">
              {tokens.map((tok) => (
                <div className={"item" + fresh.fresh(tok.bot_username)} key={tok.bot_user_id + tok.name}>
                  <div className="grow">
                    <strong>{tok.name}</strong> <span className="faint small">@{tok.bot_username}</span>
                    <div className="small muted">{tok.scopes.join(", ")}</div>
                  </div>
                  <Badge>{levelMark(tok.access_level)}</Badge>
                  {tok.revoked ? (
                    <StateBadge tone="neutral" icon={Ban}>
                      {t("tokens.revoked")}
                    </StateBadge>
                  ) : <span className="faint small">{tok.last_used_at ? t("access_tokens.used", { when: ago(tok.last_used_at) }) : t("access_tokens.never_used")}</span>}
                  {!tok.revoked && (
                    <button
                      className="btn small danger"
                      onClick={async () => {
                        if (await confirm({ title: t("access_tokens.revoke_title", { name: tok.name }), body: t("access_tokens.revoke_body"), action: t("tokens.revoke_token"), danger: true }))
                          revoke.mutate(tok.bot_user_id);
                      }}
                    >
                      {t("tokens.revoke")}
                    </button>
                  )}
                </div>
              ))}
            </div>
          )
        }
      </Q>
    </ListSection>
  );
}

export function ScopePicker({ scopes, onChange, options = SCOPES }: { scopes: string[]; onChange: (s: string[]) => void; options?: string[] }) {
  return (
    <div className="row wrap" style={{ gap: 16 }}>
      {options.map((s) => (
        <label key={s} className="check">
          <input type="checkbox" checked={scopes.includes(s)} onChange={(e) => onChange(e.target.checked ? [...scopes, s] : scopes.filter((x) => x !== s))} />
          <code>{s}</code>
        </label>
      ))}
    </div>
  );
}

export function DeployTokens({ base, title, description }: { base: string; title: string; description: ReactNode }) {
  const { t } = useTranslation("settings");
  const [name, setName] = useState("");
  const [scopes, setScopes] = useState<string[]>(["read_repository"]);
  const [created, setCreated] = useState<S["NewToken"] | null>(null);
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  // the new token is shown once: in the window, in place of its form, until Done
  const { list, add: create, remove: revoke, error, setError } = useCrudList<S["DeployToken"], S["NewToken"]>(["deploy-tokens", base], `${base}/deploy_tokens`, setCreated);
  const confirm = useConfirm();
  const close = () => {
    // the row came in behind the window: highlighted once it is in view
    if (created) fresh.mark(created.id);
    setAdding(false);
    setCreated(null);
    setName("");
    setError(null);
  };
  return (
    <ListSection
      id="deploy-tokens"
      title={title}
      description={description}
      add={t("deploy_tokens.add")}
      result={created && <NewSecret token={created.token} username={created.username} />}
      resultTitle={t("deploy_tokens.created")}
      adding={adding}
      onClose={close}
      onAdd={() => {
        setCreated(null);
        setAdding(true);
      }}
      form={
        <form
          className="stack"
          aria-label={t("deploy_tokens.new")}
          onSubmit={(e) => {
            e.preventDefault();
            create.mutate({ name, scopes });
          }}
        >
          <ErrorBox error={error} />
          <Field label={t("general.name")}>
            <input value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          <ScopePicker scopes={scopes} onChange={setScopes} options={["read_repository", "write_repository"]} />
          <FormActions label={t("deploy_tokens.create")} disabled={!name} busy={create.isPending} onCancel={close} />
        </form>
      }
    >
      {!adding && <ErrorBox error={error} />}
      <Q q={list}>
        {(tokens) =>
          tokens.length === 0 ? (
            <EmptyRow>{t("deploy_tokens.empty")}</EmptyRow>
          ) : (
            <div className="list">
              {tokens.map((tok) => (
                <div className={"item" + fresh.fresh(tok.id)} key={tok.id}>
                  <div className="grow">
                    <strong>{tok.name}</strong> <code className="small">{tok.username}</code>
                    <div className="small muted">
                      {t(tok.scopes.includes("write_repository") ? "deploy_tokens.can_push" : "deploy_tokens.can_clone")} ·{" "}
                      {tok.expires_at ? t("deploy_tokens.expires", { when: day(tok.expires_at) }) : t("deploy_tokens.never_expires")}
                    </div>
                  </div>
                  {tok.revoked ? (
                    <StateBadge tone="neutral" icon={Ban}>
                      {t("tokens.revoked")}
                    </StateBadge>
                  ) : (
                    <button
                      className="btn small danger"
                      onClick={async () => {
                        if (await confirm({ title: t("deploy_tokens.revoke_title", { name: tok.name }), body: t("deploy_tokens.revoke_body"), action: t("tokens.revoke_token"), danger: true }))
                          revoke.mutate(tok.id);
                      }}
                    >
                      {t("tokens.revoke")}
                    </button>
                  )}
                </div>
              ))}
            </div>
          )
        }
      </Q>
    </ListSection>
  );
}
