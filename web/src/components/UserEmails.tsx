import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { CircleCheck, Clock } from "lucide-react";
import { api, type S } from "../api/client";
import { ago } from "../words";
import { useSession } from "../session";
import { useAct } from "../shell/toast";
import { useConfirm } from "../shell/dialog";
import { ResendLink } from "./ResendLink";
import { useCrudList } from "./Tokens";
import { ErrorBox, Field, PasswordInput, Q, StateBadge } from "./ui";
import { EmptyRow, ListSection } from "./settings";
import { FormActions, useJustAdded } from "./FormDialog";

/** How an address got confirmed, for its state's tooltip. */
const CONFIRMED_BY = ["link", "admin", "auto"] as const;

/** An address's state: confirmed (trusted, when the instance confirmed it as it was added), or
 *  waiting to be. */
function State({ e }: { e: S["UserEmail"] }) {
  const { t } = useTranslation("account");
  const by = CONFIRMED_BY.find((b) => b === e.confirmed_by);
  return e.confirmed_at ? (
    <StateBadge tone="ok" icon={CircleCheck} title={by && t(`emails.by_${by}`)}>
      {t(by === "auto" ? "emails.trusted" : "emails.confirmed")}
    </StateBadge>
  ) : (
    <StateBadge tone="warn" icon={Clock}>
      {t("emails.not_confirmed")}
    </StateBadge>
  );
}

/** Your other addresses (Your settings > Profile), a section of their own: commits made with a
 *  confirmed one show as yours. */
export function OtherEmails() {
  const { t } = useTranslation("account");
  const { emailEnabled } = useSession();
  const confirm = useConfirm();
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [msg, setMsg] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const close = () => {
    setAdding(false);
    setEmail("");
    setPassword("");
    setError(null);
  };
  const { list, add, remove, error, setError } = useCrudList<
    S["UserEmail"],
    S["UserEmail"]
  >(["user-emails"], "/user/emails", (row) => {
    fresh.mark(row.id);
    close();
    // what happens next, under the list
    setMsg(
      row.confirmed_at
        ? t("emails.is_confirmed", { email: row.email })
        : emailEnabled
          ? t("emails.link_sent", { email: row.email })
          : t("emails.is_added", { email: row.email }),
    );
  });
  return (
    <ListSection
      title={t("emails.title")}
      description={t("emails.about")}
      add={t("emails.add")}
      adding={adding}
      onAdd={() => {
        setMsg(null);
        setAdding(true);
      }}
      onClose={close}
      form={
        <form
          className="stack"
          onSubmit={(e) => {
            e.preventDefault();
            add.mutate({ email, current_password: password });
          }}
        >
          <ErrorBox error={error} />
          <Field
            label={t("emails.address")}
            hint={t(emailEnabled ? "emails.link_hint" : "emails.no_email_hint")}
          >
            <input
              type="email"
              autoComplete="email"
              value={email}
              onChange={(e) => setEmail(e.target.value)}
              placeholder="you@work.example" // not words: an example
            />
          </Field>
          {!emailEnabled && (
            <Field
              label={t("fields.current_password")}
              hint={t("emails.password_hint")}
            >
              <PasswordInput
                autoComplete="current-password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
              />
            </Field>
          )}
          <FormActions label={t("emails.submit")} disabled={!email.trim()} busy={add.isPending} onCancel={close} />
        </form>
      }
    >
      {msg && <div className="alert ok">{msg}</div>}
      {!adding && <ErrorBox error={error} />}
      <Q q={list}>
        {(rows) =>
          rows.length === 0 ? (
            <EmptyRow>{t("emails.none_yet")}</EmptyRow>
          ) : (
            <div className="list">
              {rows.map((e) => (
                <div className={"item" + fresh.fresh(e.id)} key={e.id}>
                  <div className="grow" style={{ minWidth: 0 }}>
                    <strong className="ellipsis">{e.email}</strong>
                  </div>
                  <State e={e} />
                  <span className="small faint nowrap hide-narrow">
                    {t("when.added", { when: ago(e.created_at) })}
                  </span>
                  {!e.confirmed_at && emailEnabled && (
                    <ResendLink
                      path={`/user/emails/${e.id}/resend`}
                      className="btn small"
                    />
                  )}
                  <button
                    type="button"
                    className="btn small danger"
                    onClick={async () => {
                      const ok = await confirm({
                        title: t("emails.remove_title", { email: e.email }),
                        body: t("emails.remove_body"),
                        action: t("emails.remove"),
                        danger: true,
                      });
                      if (ok) remove.mutate(e.id);
                    }}
                  >
                    {t("remove")}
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

/** Someone's other addresses, in the administrator's dialog: confirm one you know is theirs, or remove it. */
export function AdminUserEmails({ user }: { user: S["AdminUser"] }) {
  const { t } = useTranslation("account");
  const qc = useQueryClient();
  const key = ["admin-user-emails", user.id];
  const path = `/admin/users/${user.id}/emails`;
  const confirm = useConfirm();
  const list = useQuery({
    queryKey: key,
    queryFn: () => api.get<S["UserEmail"][]>(path),
  });
  // the users list counts what waits for confirmation
  const act = useAct(() => {
    qc.invalidateQueries({ queryKey: key });
    qc.invalidateQueries({ queryKey: ["admin-users"] });
  });
  return (
    <div className="stack">
      <p style={{ margin: 0 }}>
        {t("emails.admin", { name: user.username })}
      </p>
      <Q q={list}>
        {(rows) =>
          rows.length === 0 ? (
            <p className="muted small" style={{ margin: 0 }}>
              {t("emails.none")}
            </p>
          ) : (
            <div className="list">
              {rows.map((e) => (
                <div className="item" key={e.id}>
                  <div className="grow ellipsis" style={{ minWidth: 0 }}>
                    {e.email}
                  </div>
                  <State e={e} />
                  {!e.confirmed_at && (
                    <button
                      type="button"
                      className="btn small"
                      onClick={() =>
                        act(
                          () => api.post(`${path}/${e.id}/confirm`),
                          t("emails.confirmed_done", { email: e.email }),
                        )
                      }
                    >
                      {t("emails.confirm")}
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn small danger"
                    onClick={async () => {
                      const ok = await confirm({
                        title: t("emails.remove_title", { email: e.email }),
                        body: t("emails.remove_body_of", { name: user.username }),
                        action: t("emails.remove"),
                        danger: true,
                      });
                      if (ok)
                        act(
                          () => api.del(`${path}/${e.id}`),
                          t("emails.removed_done", { email: e.email }),
                        );
                    }}
                  >
                    {t("remove")}
                  </button>
                </div>
              ))}
            </div>
          )
        }
      </Q>
    </div>
  );
}
