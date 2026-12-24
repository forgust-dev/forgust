import { Trans, useTranslation } from "react-i18next";
import { useQuery } from "../api/query";
import { CircleCheck, CircleSlash, Loader2, RefreshCw, TriangleAlert } from "lucide-react";
import { api, type S } from "../api/client";
import { ago, moment } from "../words";
import { checked, Empty, Q, Section, StateBadge } from "../components/ui";
import { SettingsPage } from "./AdminSettings";

// What the secret storage is used for and whether it answers. Nothing is set here: the server needs it
// before it can read its database, so its settings are in the configuration file.

const DOCS = "https://forgust.dev/docs/configuration/secret-storage";

/** Each use: what `uses` names (`secrets.with`), and the setting that turns it on. */
const PURPOSES = {
  root_key: { names: "transit_key", setting: "transit_key" },
  id_tokens: { names: "transit_key", setting: "ci_signing_key" },
  commits: { names: "transit_key", setting: "commit_signing_key" },
  job_secrets: { names: "default_role", setting: "ci_auth_mount" },
  admin_tokens: { names: "folder", setting: "admin_path" },
  project_tokens: { names: "role", setting: "project_role" },
} as const satisfies Record<S["SecretStoragePurposeKind"], { names: string; setting: string }>;

export function SecretStorageAdmin() {
  const { t } = useTranslation("admin");
  const q = useQuery({ queryKey: ["admin-secret-storage"], queryFn: () => api.get<S["SecretStorageStatus"]>("/admin/secret_storage") });
  return (
    <SettingsPage
      sub={
        <Trans t={t} i18nKey="secrets.about" components={{ code: <code />, a: <a href={DOCS} target="_blank" rel="noreferrer" /> }} />
      }
    >
      <Q q={checked(q)}>
        {(s) =>
          s.connection ? (
            <Status s={s} c={s.connection} checking={q.isFetching} again={() => void q.refetch()} />
          ) : (
            <Empty>
              <h2>{t("secrets.none")}</h2>
              <p>
                <Trans t={t} i18nKey="secrets.none_about" components={{ code: <code /> }} />
              </p>
            </Empty>
          )
        }
      </Q>
    </SettingsPage>
  );
}

function Status({ s, c, checking, again }: { s: S["SecretStorageStatus"]; c: S["SecretStorageConnection"]; checking: boolean; again: () => void }) {
  const { t } = useTranslation("admin");
  const key = s.root_key;
  return (
    <>
      <Section
        id="connection"
        title={t("secrets.connection")}
        description={t("secrets.connection_about")}
        actions={
          <button className="btn small" onClick={again} disabled={checking} aria-busy={checking}>
            <RefreshCw size={13} /> {t("words.check_again")}
          </button>
        }
      >
        <div className="stack">
          <dl className="facts-bar">
            <div>
              <dt>{t("secrets.status")}</dt>
              <dd>{c.error ? <Failing /> : <StateBadge tone="ok" icon={CircleCheck}>{t("secrets.connected")}</StateBadge>}</dd>
            </div>
            <div>
              <dt>{t("secrets.address")}</dt>
              <dd className="mono secret-storage-value">{c.address}</dd>
            </div>
            {c.namespace && (
              <div>
                <dt>{t("words.namespace")}</dt>
                <dd className="mono secret-storage-value">{c.namespace}</dd>
              </div>
            )}
            <div>
              <dt>{t("secrets.auth")}</dt>
              <dd>
                {c.auth === "approle"
                  ? "AppRole" // not words: a name of Vault's
                  : t("secrets.auth_token")}
              </dd>
            </div>
            {!c.error && (
              <div>
                <dt>{t("secrets.answered")}</dt>
                <dd>{t("words.millis", { n: c.millis })}</dd>
              </div>
            )}
          </dl>
          {c.error && (
            <div className="alert error" role="alert">
              {c.error}
            </div>
          )}
        </div>
      </Section>

      <Section id="uses" title={t("secrets.uses")} description={t("secrets.uses_about")}>
        <div className="list">
          {s.uses.map((u) => {
            const p = PURPOSES[u.kind];
            const unwrapped = u.kind === "root_key" && !u.on && u.uses;
            return (
              <div className="item secret-storage-use" key={u.kind}>
                <div className="grow">
                  <strong>{u.kind === "root_key" ? t("secrets.root_key") : t(`secrets.purpose.${u.kind}.name`)}</strong>
                  <div className="small muted">{t(`secrets.purpose.${u.kind}.what`)}</div>
                  {unwrapped ? (
                    <div className="small">
                      <Trans t={t} i18nKey="secrets.unwrapped" components={{ code: <code /> }} />
                    </div>
                  ) : (
                    <div className="small muted">
                      {u.on && u.uses ? (
                        <Trans t={t} i18nKey={`secrets.with.${p.names}`} values={{ name: u.uses }} components={{ code: <code /> }} />
                      ) : u.on ? (
                        t("secrets.no_role")
                      ) : (
                        <Trans t={t} i18nKey="secrets.turned_on_by" values={{ setting: p.setting }} components={{ code: <code /> }} />
                      )}
                    </div>
                  )}
                  {u.error && <div className="small error-text">{u.error}</div>}
                </div>
                {u.error ? (
                  <Failing />
                ) : u.on && c.error ? (
                  <StateBadge tone="warn" icon={TriangleAlert}>{t("secrets.not_checked")}</StateBadge>
                ) : u.on ? (
                  <StateBadge tone="ok" icon={CircleCheck}>{t("secrets.on")}</StateBadge>
                ) : (
                  <StateBadge tone="neutral" icon={CircleSlash}>{t("secrets.off")}</StateBadge>
                )}
              </div>
            );
          })}
        </div>
      </Section>

      {key && (
        <Section
          id="root-key"
          title={t("secrets.root_key")}
          description={
            <Trans t={t} i18nKey="secrets.root_key_about" components={{ code: <code /> }} />
          }
        >
          <dl className="facts-bar">
            <div>
              <dt>{t("words.version")}</dt>
              <dd>{key.version}</dd>
            </div>
            <div>
              <dt>{t("secrets.since")}</dt>
              <dd title={moment(key.since)}>{ago(key.since)}</dd>
            </div>
            <div>
              <dt>{t("secrets.change")}</dt>
              <dd>
                {key.loading ? (
                  <StateBadge tone="info" icon={Loader2}>{t("secrets.loading")}</StateBadge>
                ) : key.resealing ? (
                  <StateBadge tone="info" icon={Loader2}>{t("secrets.resealing")}</StateBadge>
                ) : (
                  t("secrets.no_change")
                )}
              </dd>
            </div>
          </dl>
        </Section>
      )}

      <Section id="credentials" title={t("secrets.temporary")} description={t("secrets.temporary_about")}>
        <div className="stack">
          <dl className="facts-bar">
            <div>
              <dt>{t("secrets.held")}</dt>
              <dd>{t("secrets.jobs", { count: s.jobs_holding })}</dd>
            </div>
            <div>
              <dt>{t("secrets.unrevoked")}</dt>
              <dd>{t("secrets.ended_jobs", { count: s.jobs_unrevoked })}</dd>
            </div>
          </dl>
          {s.jobs_unrevoked > 0 && <div className="alert warn">{t("secrets.retrying")}</div>}
        </div>
      </Section>
    </>
  );
}

function Failing() {
  const { t } = useTranslation("admin");
  return (
    <StateBadge tone="danger" icon={TriangleAlert}>
      {t("words.failing")}
    </StateBadge>
  );
}
