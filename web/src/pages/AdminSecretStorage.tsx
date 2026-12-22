import { useQuery } from "@tanstack/react-query";
import { CircleCheck, CircleSlash, Loader2, RefreshCw, TriangleAlert } from "lucide-react";
import { api, timeAgo, type S } from "../api/client";
import { Q, Section, StateBadge } from "../components/ui";
import { SettingsPage } from "./AdminSettings";

// What the secret storage is used for and whether it answers. Nothing is set here: the server needs it
// before it can read its database, so its settings are in the configuration file.

const DOCS = "https://forgust.dev/docs/configuration/secret-storage";

/** What each use is, what `uses` names, and the setting that turns it on. */
const PURPOSES: Record<S["SecretStoragePurposeKind"], { name: string; what: string; names: string; setting: string }> = {
  root_key: { name: "Root key", what: "Wraps the key that stored secrets are encrypted with", names: "transit key", setting: "transit_key" },
  id_tokens: { name: "CI ID tokens", what: "Signs the tokens jobs sign in elsewhere with", names: "transit key", setting: "ci_signing_key" },
  commits: { name: "Signed commits", what: "Signs the commits Forgust makes: merges, web edits", names: "transit key", setting: "commit_signing_key" },
  job_secrets: { name: "Job secrets", what: "Jobs read secrets and get temporary credentials", names: "default role", setting: "ci_auth_mount" },
  admin_tokens: { name: "Admin area tokens", what: "Tokens in the admin area can be references", names: "folder", setting: "admin_path" },
  project_tokens: { name: "Project tokens", what: "Tokens in a project's settings can be references", names: "role", setting: "project_role" },
};

export function SecretStorageAdmin() {
  const q = useQuery({ queryKey: ["admin-secret-storage"], queryFn: () => api.get<S["SecretStorageStatus"]>("/admin/secret_storage") });
  return (
    <SettingsPage
      sub={
        <>
          Keeps keys and secrets outside Forgust, in OpenBao or HashiCorp Vault. It is set up in the config file&apos;s <code>[secret_storage]</code>, then a restart.{" "}
          <a href={DOCS} target="_blank" rel="noreferrer">
            How to set it up
          </a>
        </>
      }
    >
      <Q q={q}>
        {(s) =>
          s.connection ? (
            <Status s={s} c={s.connection} checking={q.isFetching} again={() => void q.refetch()} />
          ) : (
            <div className="empty">
              <h2>No secret storage is set up</h2>
              <p>
                Secrets are encrypted with the key of this server. To keep that key in OpenBao or HashiCorp Vault, add <code>[secret_storage]</code> to the config file.
              </p>
            </div>
          )
        }
      </Q>
    </SettingsPage>
  );
}

function Status({ s, c, checking, again }: { s: S["SecretStorageStatus"]; c: S["SecretStorageConnection"]; checking: boolean; again: () => void }) {
  const key = s.root_key;
  return (
    <>
      <Section
        id="connection"
        title="Connection"
        description="Asked each time this page opens."
        actions={
          <button className="btn small" onClick={again} disabled={checking} aria-busy={checking}>
            <RefreshCw size={13} /> Check again
          </button>
        }
      >
        <div className="stack">
          <dl className="facts-bar">
            <div>
              <dt>Status</dt>
              <dd>{c.error ? <Failing /> : <StateBadge tone="ok" icon={CircleCheck}>Connected</StateBadge>}</dd>
            </div>
            <div>
              <dt>Address</dt>
              <dd className="mono secret-storage-value">{c.address}</dd>
            </div>
            {c.namespace && (
              <div>
                <dt>Namespace</dt>
                <dd className="mono secret-storage-value">{c.namespace}</dd>
              </div>
            )}
            <div>
              <dt>Signs in with</dt>
              <dd>{c.auth === "approle" ? "AppRole" : "a token (development only)"}</dd>
            </div>
            {!c.error && (
              <div>
                <dt>Answered in</dt>
                <dd>{c.millis}&nbsp;ms</dd>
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

      <Section id="uses" title="Used for" description="Each is turned on by its own setting in the config file.">
        <div className="list">
          {s.uses.map((u) => {
            const p = PURPOSES[u.kind];
            const unwrapped = u.kind === "root_key" && !u.on && u.uses;
            return (
              <div className="item secret-storage-use" key={u.kind}>
                <div className="grow">
                  <strong>{p.name}</strong>
                  <div className="small muted">{p.what}</div>
                  {unwrapped ? (
                    <div className="small">
                      The key is still on this server: run <code>forgust admin wrap-key</code>
                    </div>
                  ) : (
                    <div className="small muted">
                      {u.on && u.uses ? (
                        <>
                          {p.names} <code>{u.uses}</code>
                        </>
                      ) : u.on ? (
                        "no default role: each secret names its own"
                      ) : (
                        <>
                          turned on by <code>{p.setting}</code>
                        </>
                      )}
                    </div>
                  )}
                  {u.error && <div className="small error-text">{u.error}</div>}
                </div>
                {u.error ? (
                  <Failing />
                ) : u.on && c.error ? (
                  <StateBadge tone="warn" icon={TriangleAlert}>Not checked</StateBadge>
                ) : u.on ? (
                  <StateBadge tone="ok" icon={CircleCheck}>On</StateBadge>
                ) : (
                  <StateBadge tone="neutral" icon={CircleSlash}>Off</StateBadge>
                )}
              </div>
            );
          })}
        </div>
      </Section>

      {key && (
        <Section
          id="root-key"
          title="Root key"
          description={
            <>
              Encrypts every stored secret. <code>forgust admin rotate-key</code> on the server changes it.
            </>
          }
        >
          <dl className="facts-bar">
            <div>
              <dt>Version</dt>
              <dd>{key.version}</dd>
            </div>
            <div>
              <dt>In use since</dt>
              <dd title={new Date(key.since).toLocaleString()}>{timeAgo(key.since)}</dd>
            </div>
            <div>
              <dt>Change of key</dt>
              <dd>
                {key.loading ? (
                  <StateBadge tone="info" icon={Loader2}>Waiting for every server to load the new key</StateBadge>
                ) : key.resealing ? (
                  <StateBadge tone="info" icon={Loader2}>Re-encrypting stored secrets</StateBadge>
                ) : (
                  "none going on"
                )}
              </dd>
            </div>
          </dl>
        </Section>
      )}

      <Section id="credentials" title="Temporary credentials" description="Accounts it makes for one job, revoked when it ends.">
        <div className="stack">
          <dl className="facts-bar">
            <div>
              <dt>Held by running jobs</dt>
              <dd>{s.jobs_holding === 1 ? "1 job" : `${s.jobs_holding} jobs`}</dd>
            </div>
            <div>
              <dt>Not revoked yet</dt>
              <dd>{s.jobs_unrevoked === 1 ? "1 ended job" : `${s.jobs_unrevoked} ended jobs`}</dd>
            </div>
          </dl>
          {s.jobs_unrevoked > 0 && <div className="alert warn">Forgust tries again every minute; they end by themselves otherwise. The server&apos;s log says why.</div>}
        </div>
      </Section>
    </>
  );
}

const Failing = () => (
  <StateBadge tone="danger" icon={TriangleAlert}>
    Failing
  </StateBadge>
);
