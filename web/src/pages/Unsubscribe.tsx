import { useState } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery } from "@tanstack/react-query";
import { BellOff } from "lucide-react";
import { api, ApiError, type S } from "../api/client";
import { ErrorBox, Q } from "../components/ui";
import { usePageTitle } from "../shell/title";

/** From an email's footer: stop one project's emails, without signing in. */
export function UnsubscribePage() {
  const { t } = useTranslation("dashboard");
  usePageTitle(t("unsubscribe.title"));
  const [params] = useSearchParams();
  // only ids and a URL-safe signature: nothing that could point the request elsewhere
  const [u, p, sig] = [params.get("u") ?? "", params.get("p") ?? "", params.get("s") ?? ""];
  const valid = /^\d+$/.test(u) && /^\d+$/.test(p) && /^[A-Za-z0-9_-]+$/.test(sig);
  const path = `/unsubscribe/${encodeURIComponent(u)}/${encodeURIComponent(p)}/${encodeURIComponent(sig)}`;
  const q = useQuery({ queryKey: ["unsubscribe", path], queryFn: () => api.get<S["Unsubscription"]>(path), retry: false, enabled: valid });
  const [done, setDone] = useState(false);
  const [error, setError] = useState<unknown>(null);
  return (
    <div className="page narrow">
      <div className="card stack" style={{ padding: 24, maxWidth: 520, margin: "40px auto" }}>
        <h1 style={{ margin: 0, fontSize: "1.3rem" }}>
          <BellOff size={18} /> {t("unsubscribe.title")}
        </h1>
        {!valid || (q.error instanceof ApiError && q.error.status === 404) ? (
          <p>{t("unsubscribe.invalid")}</p>
        ) : (
          <Q q={q}>
            {(u) =>
              done || u.level === "disabled" ? (
                <p>
                  <Trans t={t} i18nKey="unsubscribe.done" components={{ project: <strong>{u.project}</strong>, a: <Link to="/profile/notifications" /> }} />
                </p>
              ) : (
                <>
                  <p>
                    <Trans t={t} i18nKey="unsubscribe.ask" components={{ project: <strong>{u.project}</strong> }} />
                  </p>
                  <ErrorBox error={error} />
                  <div>
                    <button
                      className="btn primary"
                      onClick={async () => {
                        try {
                          await api.post(path);
                          setDone(true);
                        } catch (e) {
                          setError(e);
                        }
                      }}
                    >
                      {t("unsubscribe.submit", { project: u.project })}
                    </button>
                  </div>
                </>
              )
            }
          </Q>
        )}
      </div>
    </div>
  );
}
