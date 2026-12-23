import { useState } from "react";
import { useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery } from "@tanstack/react-query";
import { api, type S } from "../api/client";
import { useSession } from "../session";
import { ErrorBox, Q } from "../components/ui";
import { Logo } from "../components/Logo";
import { usePageTitle } from "../shell/title";

// ADR-0025: an MCP client (an AI assistant) asks to act as you. The
// server checked the client and its redirect address; you allow reading, and
// optionally changes, or deny.

const FIELDS = ["client_id", "redirect_uri", "response_type", "code_challenge", "code_challenge_method", "scope"] as const;

export function OAuthAuthorize() {
  const { t } = useTranslation("account");
  const [params] = useSearchParams();
  const { user } = useSession();
  const request = Object.fromEntries(FIELDS.map((k) => [k, params.get(k) ?? ""])) as Record<(typeof FIELDS)[number], string>;
  const info = useQuery({
    queryKey: ["oauth-authorize", params.toString()],
    queryFn: () => api.get<S["AuthorizeInfo"]>(`/oauth/authorize?${new URLSearchParams(request)}`),
  });
  usePageTitle(info.data ? t("oauth.title", { name: info.data.client_name }) : t("oauth.tab"));
  const [write, setWrite] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const answer = async (allow: boolean) => {
    setBusy(true);
    try {
      const r = await api.post<S["AuthorizeRedirect"]>("/oauth/authorize", { ...request, state: params.get("state"), allow, write: allow && (write ?? false) });
      window.location.assign(r.redirect);
    } catch (e) {
      setError(e);
      setBusy(false);
    }
  };
  return (
    <div className="page narrow auth-page">
      <Logo size={36} className="auth-logo" />
      <Q q={info}>
        {(i) => (
          <div className="stack">
            <h1>{t("oauth.title", { name: i.client_name })}</h1>
            <div className="alert warn">
              <Trans
                t={t}
                i18nKey="oauth.warning"
                components={{
                  app: <strong>{i.client_name}</strong>,
                  to: (
                    <strong>
                      <code>{i.redirect_to}</code>
                    </strong>
                  ),
                }}
              />
            </div>
            <p>
              <Trans t={t} i18nKey="oauth.reads" components={{ me: <strong>@{user?.username}</strong> }} />
            </p>
            <label className="check">
              {/* changes are opt-in, whatever the application asked for */}
              <input type="checkbox" checked={write ?? false} onChange={(e) => setWrite(e.target.checked)} />
              <span>
                {t(i.write_requested ? "oauth.write_asked" : "oauth.write")} <span className="muted small">{t("oauth.write_what")}</span>
              </span>
            </label>
            <p className="muted small" style={{ margin: 0 }}>
              {t("oauth.after")}
            </p>
            <ErrorBox error={error} />
            <div className="row" style={{ gap: 8 }}>
              <button className="btn primary" aria-busy={busy} disabled={busy} onClick={() => answer(true)}>
                {t("oauth.allow")}
              </button>
              <button className="btn" disabled={busy} onClick={() => answer(false)}>
                {t("oauth.deny")}
              </button>
            </div>
          </div>
        )}
      </Q>
    </div>
  );
}
