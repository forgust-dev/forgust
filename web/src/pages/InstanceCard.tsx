import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, ArrowRight, ArrowUpCircle, CheckCircle2, XCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { api, type S } from "../api/client";
import { size } from "../words";

// Apart from AdminTools: home shows this card, and loads it with the first page, but
// not the admin area's code.

/** A fact of a right-column card: a label, its value, and what the value is made of. */
export function Fact({ label, value, hint, to }: { label: string; value: ReactNode; hint?: ReactNode; to?: string }) {
  return (
    <div>
      <dt>{label}</dt>
      <dd>{to ? <Link to={to}>{value}</Link> : value}</dd>
      {hint && <p className="side-fact-hint">{hint}</p>}
    </div>
  );
}

/**
 * The instance at a glance, for an administrator's home: the health checks, CI's
 * runners, storage and the release check, each linking to its admin page. The
 * overview's requests (the checks too: kept 5 minutes, as there).
 */
export function InstanceCard() {
  const { t } = useTranslation(["home", "nav"]);
  const o = useQuery({ queryKey: ["admin-overview"], queryFn: () => api.get<S["Overview"]>("/admin/overview"), staleTime: 60_000 });
  const health = useQuery({ queryKey: ["admin-health"], queryFn: () => api.get<S["Health"]>("/admin/health"), staleTime: 300_000 });
  const storage = useQuery({ queryKey: ["admin-storage"], queryFn: () => api.get<S["StorageOverview"]>("/admin/storage"), staleTime: 300_000 });
  const update = useQuery({ queryKey: ["admin-update"], queryFn: () => api.get<S["UpdateStatus"]>("/admin/update"), staleTime: 3_600_000 });
  const checks = health.data?.checks ?? [];
  const failing = checks.filter((c) => c.status === "fail");
  const warning = checks.filter((c) => c.status === "warn");
  const ci = o.data?.ci;
  return (
    <section className="side-card instance-card" aria-label={t("instance.label")}>
      <h2>{t("instance.title")}</h2>
      <dl className="side-facts">
        <Fact
          label={t("instance.health")}
          to="/admin/health"
          value={
            !health.data ? (
              <span className="faint">{health.isError ? t("instance.unavailable") : t("instance.checking")}</span>
            ) : failing.length > 0 ? (
              <span className="instance-status bad">
                <XCircle size={14} aria-hidden /> {t("instance.failing", { count: failing.length })}
              </span>
            ) : warning.length > 0 ? (
              <span className="instance-status warn">
                <AlertTriangle size={14} aria-hidden /> {t("instance.warnings", { count: warning.length })}
              </span>
            ) : (
              <span className="instance-status ok">
                <CheckCircle2 size={14} aria-hidden /> {t("instance.healthy", { count: checks.length })}
              </span>
            )
          }
          hint={[...failing, ...warning].map((c) => c.name).join(" · ") || undefined}
        />
        <Fact
          label={t("instance.runners")}
          to="/admin/runners"
          value={ci ? `${ci.runners_online} / ${ci.runners}` : o.isError ? t("instance.unavailable") : "…"}
          hint={ci ? `${t("instance.jobs_waiting", { count: ci.jobs_queued })} · ${t("instance.jobs_running", { count: ci.jobs_running })}` : undefined}
        />
        <Fact label={t("instance.storage")} to="/admin/storage" value={storage.data ? size(storage.data.total) : storage.isError ? t("instance.unavailable") : "…"} hint={o.data ? `${t("instance.projects", { count: o.data.counts.projects })} · ${t("instance.users", { count: o.data.counts.users_active })}` : undefined} />
        {update.data && (
          <Fact
            label={t("instance.version")}
            value={<span className="mono">{update.data.current}</span>}
            hint={
              update.data.available ? (
                <span className="warn-text">
                  <ArrowUpCircle size={12} aria-hidden /> {t("instance.newer", { version: update.data.available })}
                  {update.data.url && (
                    <>
                      {" · "}
                      <a href={update.data.url} target="_blank" rel="noreferrer">
                        {t("instance.release_notes")}
                      </a>
                    </>
                  )}
                </span>
              ) : undefined
            }
          />
        )}
      </dl>
      <Link className="side-more" to="/admin">
        {t("nav:menu.admin_area")} <ArrowRight size={14} />
      </Link>
    </section>
  );
}
