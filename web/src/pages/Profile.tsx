import { useMemo, useState, type FormEvent, type ReactNode } from "react";
import { Link, Route, Routes, useLocation, useSearchParams } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, enc, timeAgo, timeUntil, type S } from "../api/client";
import { useSession } from "../session";
import { Avatar, Badge, Card, CopyIcon, CopyLabel, ErrorBox, Field, ListHead, NewSecret, PasswordInput, Q, Section, Spinner, useCopy, useFormRun, StateBadge } from "../components/ui";
import { ScopePicker, useCrudList } from "../components/Tokens";
import { EmptyRow, ListSection, SaveRow, SettingSwitch, useSaved } from "../components/settings";
import { Select } from "../components/controls";
import { FormActions, FormDialog, useJustAdded } from "../components/FormDialog";
import { qr } from "../components/qr";
import { ResendLink } from "../components/ResendLink";
import { OtherEmails } from "../components/UserEmails";
import { AvatarUpload } from "../components/AvatarUpload";
import { DateField } from "../components/DateField";
import { NotificationDefaults } from "../components/Notifications";
import { useFileIcons } from "../components/FileIcon";
import { MySessions } from "../components/Sessions";
import { cancelled, createCredential, webauthnSupported } from "../api/webauthn";
import { profilePage } from "./profilePages";
import { AssistantActivity, Assistants } from "./Assistants";
import { useTopOnSwitch } from "../shell/scroll";
import { usePageTitle } from "../shell/title";
import { useLocalSignIn } from "../prefetch";
import { useConfirm } from "../shell/dialog";
import { Ban, CircleCheck, Download, Link2, Plus, ShieldCheck, ShieldOff, Smartphone, Trash2, Unlink } from "lucide-react";

/** Where you are signed in: each browser, and signing one out. */
function Sessions() {
  return (
    <div className="settings-page">
      <Section
        id="sessions"
        title="Browser sessions"
        description="Where your account is signed in. Each ends on its own once unused for a while or old enough, as your administrators set; sign out the ones you do not recognize, then change your password."
      >
        <MySessions />
      </Section>
    </div>
  );
}

/** How pages look in this browser. */
function Appearance() {
  const [icons, setIcons] = useFileIcons();
  return (
    <div className="settings-page">
      <Section id="file-icons" title="File icons" description="Each file in the trees and lists of code with an icon of its type, in its color; off, every file the same plain icon. Kept in this browser.">
        <SettingSwitch checked={icons} onSave={async (on) => setIcons(on)}>
          Show an icon per file type
        </SettingSwitch>
      </Section>
    </div>
  );
}

export function Profile() {
  const loc = useLocation();
  useTopOnSwitch(loc.pathname);
  const label = profilePage(loc.pathname)?.label;
  usePageTitle(label ? `${label} · Your settings` : "Your settings");
  // the pages are in the sidebar while you are here (shell/Shell.tsx): here, which one this is
  return (
    <div className="page">
      <ListHead title={profilePage(loc.pathname)?.label ?? "Your settings"} />
      <Routes>
        <Route index element={<ProfileForm />} />
        <Route path="keys" element={<SshKeys />} />
        <Route path="gpg_keys" element={<GpgKeys />} />
        <Route path="tokens" element={<Tokens />} />
        <Route path="assistants" element={<Assistants />} />
        <Route path="assistants/:id" element={<AssistantActivity />} />
        <Route path="security" element={<Security />} />
        <Route path="sessions" element={<Sessions />} />
        <Route path="notifications" element={<NotificationDefaults />} />
        <Route path="appearance" element={<Appearance />} />
      </Routes>
    </div>
  );
}

function ProfileForm() {
  const { user, emailEnabled, setSession, refresh } = useSession();
  const qc = useQueryClient();
  // against what the server has: Save greys until something changes, "Saved" after (one Save, as
  // every settings form)
  const form = useSaved({ name: user?.name ?? "", email: user?.email ?? "" });
  const { name, email } = form.value;
  const [password, setPassword] = useState("");
  const [saving, setSaving] = useState(false);
  // without email the address changes at once: nothing waits for a link
  const pending = emailEnabled ? user?.unconfirmed_email : undefined;
  const emailChanges = email.trim().toLowerCase() !== (user?.email ?? "").toLowerCase() && email.trim().toLowerCase() !== (pending ?? "").toLowerCase();
  const emailHint = !emailEnabled
    ? "This instance sends no email: a new address takes effect at once, with no confirmation link."
    : pending
      ? undefined
      : user?.email_verified === false
        ? "Not confirmed yet: emails wait until you open the link we sent."
        : "Changing it sends a confirmation link to the new address; the current one stays until then.";
  const [error, setError] = useState<unknown>(null);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setSaving(true);
    setError(null);
    try {
      await api.put("/user", { name, email, current_password: password });
      setPassword("");
      // a new address that waits for its link is said under the fields (`pending`)
      setSession(await api.get<S["SessionInfo"]>("/session"));
      form.done();
    } catch (err) {
      setError(err);
    } finally {
      setSaving(false);
    }
  };
  return (
    <div className="settings-page">
      <Section title="Picture" description="Shown next to your name across Forgust.">
        <AvatarUpload
          preview={<Avatar name={user?.name || user?.username || "?"} username={user?.username} src={user?.avatar_url ?? null} className="big" />}
          path="/user/avatar"
          hasOne={!!user?.avatar_url}
          onChanged={() => {
            void refresh();
            // who has a picture: theirs changed
            void qc.invalidateQueries({ queryKey: ["avatars"] });
          }}
          what="next to your name"
        />
      </Section>
      <Section title="Profile" description="Your name and email address, as other people see them.">
        <form className="stack" style={{ maxWidth: 520 }} onSubmit={submit}>
          <ErrorBox error={error} />
          <Field label="Username">
            <input value={user?.username ?? ""} disabled />
          </Field>
          <Field label="Name">
            <input value={name} onChange={(e) => form.set({ name: e.target.value, email })} />
          </Field>
          <Field label="Email" hint={emailHint}>
            <input type="email" autoComplete="email" value={email} onChange={(e) => form.set({ name, email: e.target.value })} />
          </Field>
          {emailChanges && (
            <Field label="Current password" hint="Needed to change the address (single sign-on accounts: leave empty within 10 minutes of signing in)">
              <PasswordInput autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />
            </Field>
          )}
          {pending && (
            <div className="alert">
              <strong>{pending}</strong> is waiting for confirmation: open the link we sent there. Until then, {user?.email} stays your
              address. <ResendLink />
            </div>
          )}
          <SaveRow dirty={form.dirty} busy={saving} saved={form.saved} />
        </form>
      </Section>
      <OtherEmails />
    </div>
  );
}

/** OpenPGP keys: commits signed with them, by your confirmed address, show as verified. */
function GpgKeys() {
  const [key, setKey] = useState("");
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const confirm = useConfirm();
  const { list, add, remove: del, error, setError } = useCrudList<S["GpgKey"], S["GpgKey"]>(["gpg-keys"], "/user/gpg_keys", (k) => {
    fresh.mark(k.id);
    close();
  });
  const close = () => {
    setAdding(false);
    setKey("");
    setError(null);
  };
  return (
    <div className="settings-page">
      <ListSection
        title="GPG keys"
        description="Commits you sign with these keys show as verified when they are committed with your confirmed email address (and the key lists it)."
        add="Add a GPG key"
        adding={adding}
        onAdd={() => setAdding(true)}
        onClose={close}
        form={
            <form
              className="stack"
              onSubmit={(e) => {
                e.preventDefault();
                add.mutate({ key });
              }}
            >
              <ErrorBox error={error} />
              <Field label="Public key" hint="The output of gpg --armor --export <your key id>">
                <textarea value={key} onChange={(e) => setKey(e.target.value)} placeholder="-----BEGIN PGP PUBLIC KEY BLOCK-----" rows={6} />
              </Field>
              <FormActions label="Add key" disabled={!key.trim()} busy={add.isPending} onCancel={close} />
            </form>
        }
      >
          {!adding && <ErrorBox error={error} />}
          <Q q={list}>
            {(keys) =>
              keys.length === 0 ? (
                <EmptyRow>No GPG keys yet.</EmptyRow>
              ) : (
                <div className="list">
                  {keys.map((k) => (
                    <div className={"item" + fresh.fresh(k.id)} key={k.id}>
                      <div className="grow">
                        <strong className="mono">{k.fingerprint.replace(/(.{4})/g, "$1 ").trim()}</strong>
                        <div className="small faint">{k.emails.length ? k.emails.join(", ") : "no email in the key"}</div>
                      </div>
                      <span className="small faint">added {timeAgo(k.created_at)}</span>
                      <button
                        className="icon-btn"
                        title="Delete"
                        aria-label={`Delete GPG key ${k.fingerprint.slice(-16)}`}
                        onClick={async () => {
                          const ok = await confirm({
                            title: `Delete the GPG key ${k.fingerprint.slice(-16)}?`,
                            body: "Commits signed with it no longer show as verified.",
                            action: "Delete key",
                            danger: true,
                          });
                          if (ok) del.mutate(k.id);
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
    </div>
  );
}

/** The comment of an OpenSSH public key line (`ssh-ed25519 AAAA… you@laptop` → `you@laptop`), of the first one pasted. */
const keyComment = (line: string) => line.trim().split("\n")[0].trim().split(/\s+/).slice(2).join(" ");

const KEY_USAGE: Record<S["KeyUsage"], string> = {
  auth_and_signing: "Authentication and signing",
  auth: "Authentication",
  signing: "Signing",
};

/** Where ssh-keygen puts a public key of this type (`ssh-rsa AAAA…` → `~/.ssh/id_rsa.pub`). */
const KEY_FILES: Record<string, string> = {
  "ssh-ed25519": "id_ed25519",
  "ssh-rsa": "id_rsa",
  "ecdsa-sha2-nistp256": "id_ecdsa",
  "ecdsa-sha2-nistp384": "id_ecdsa",
  "ecdsa-sha2-nistp521": "id_ecdsa",
  "sk-ssh-ed25519@openssh.com": "id_ed25519_sk",
  "sk-ecdsa-sha2-nistp256@openssh.com": "id_ecdsa_sk",
};
const keyFile = (line: string) => {
  const type = line.trim().split(/\s+/)[0];
  // own keys only: a word such as "constructor" is not a key type
  return `~/.ssh/${Object.hasOwn(KEY_FILES, type) ? KEY_FILES[type] : "id_ed25519"}.pub`;
};

function SshKeys() {
  const [title, setTitle] = useState("");
  const [key, setKey] = useState("");
  const [usage, setUsage] = useState<S["KeyUsage"]>("auth_and_signing");
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const confirm = useConfirm();
  const { list, add, remove: del, error, setError } = useCrudList<S["SshKey"], S["SshKey"]>(["ssh-keys"], "/user/keys", (k) => {
    fresh.mark(k.id);
    close();
  });
  const close = () => {
    setAdding(false);
    setTitle("");
    setKey("");
    setUsage("auth_and_signing");
    setError(null);
  };
  return (
    <div className="settings-page">
      <ListSection
        title="SSH keys"
        description="Public keys that let you push and pull over SSH as yourself (authentication), and that verify the commits you sign with them (signing)."
        add="Add an SSH key"
        adding={adding}
        onAdd={() => setAdding(true)}
        onClose={close}
        form={
            <form
              className="stack"
              onSubmit={(e) => {
                e.preventDefault();
                add.mutate({ title, key, usage_type: usage });
              }}
            >
              <ErrorBox error={error} />
              <Field label="Key" hint="Contents of ~/.ssh/id_ed25519.pub (or another public key)">
                <textarea
                  value={key}
                  onChange={(e) => {
                    // the title follows the key's comment until you type your own
                    if (!title || title === keyComment(key)) setTitle(keyComment(e.target.value));
                    setKey(e.target.value);
                  }}
                  placeholder="ssh-ed25519 AAAA… you@laptop"
                />
              </Field>
              <Field label="Title" hint="Filled in from the key's comment; change it if you like">
                <input value={title} onChange={(e) => setTitle(e.target.value)} placeholder="laptop" />
              </Field>
              <Field
                label="Use for"
                hint={
                  usage === "auth" ? (
                    "For signing in only: commits signed with this key show as unverified."
                  ) : (
                    <>
                      To sign commits with this key: <code>git config gpg.format ssh</code>, <code>git config user.signingkey {keyFile(key)}</code>, then{" "}
                      <code>git commit -S</code>. Signed commits show as verified when you commit with your confirmed email.
                    </>
                  )
                }
              >
                <Select value={usage} onChange={(v) => setUsage(v as S["KeyUsage"])} options={Object.entries(KEY_USAGE).map(([value, label]) => ({ value, label }))} />
              </Field>
              <FormActions label="Add key" disabled={!key.trim()} busy={add.isPending} onCancel={close} />
            </form>
        }
      >
          {!adding && <ErrorBox error={error} />}
          <Q q={list}>
            {(keys) =>
              keys.length === 0 ? (
                <EmptyRow>No SSH keys yet.</EmptyRow>
              ) : (
                <div className="list">
                  {keys.map((k) => (
                    <div className={"item" + fresh.fresh(k.id)} key={k.id}>
                      {/* its fingerprint whole, on two lines where it must; when it was last used under it */}
                      <div className="grow" style={{ minWidth: 0 }}>
                        <strong>{k.title}</strong> <Badge>{KEY_USAGE[k.usage_type]}</Badge>
                        <div className="small faint mono" style={{ overflowWrap: "anywhere" }}>
                          {k.fingerprint}
                        </div>
                        {/* signing in is the use we see: verifying commits does not count */}
                        {k.usage_type !== "signing" && <div className="small faint">{k.last_used_at ? `last used ${timeAgo(k.last_used_at)}` : "never used"}</div>}
                      </div>
                      <button
                        className="icon-btn"
                        title="Delete"
                        aria-label={`Delete SSH key ${k.title}`}
                        onClick={async () => {
                          const body = {
                            auth: "Machines that use it can no longer pull or push over SSH.",
                            signing: "Commits signed with it no longer show as verified.",
                            auth_and_signing: "Machines that use it can no longer pull or push over SSH, and commits signed with it no longer show as verified.",
                          }[k.usage_type];
                          if (await confirm({ title: `Delete the SSH key “${k.title}”?`, body, action: "Delete key", danger: true })) del.mutate(k.id);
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
    </div>
  );
}

function Tokens() {
  const { user: me } = useSession();
  const [name, setName] = useState("");
  const [scopes, setScopes] = useState<string[]>(["read_repository", "write_repository"]);
  const [expires, setExpires] = useState("");
  const [created, setCreated] = useState<S["NewToken"] | null>(null);
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  // the new token is shown once: in the window, in place of its form, until Done
  const { list, add: create, remove: revoke, refresh, error, setError } = useCrudList<S["AccessToken"], S["NewToken"]>(["pats"], "/user/tokens", setCreated);
  const confirm = useConfirm();
  // revoked or expired: deleted by its owner only (the audit log keeps its name and prefix)
  const del = useMutation({ mutationFn: (id: number) => api.post(`/user/tokens/${id}/remove`, {}), onSuccess: refresh, onError: setError });
  const close = () => {
    // the row came in behind the window: highlighted once it is in view
    if (created) fresh.mark(created.id);
    setAdding(false);
    setCreated(null);
    setName("");
    setExpires("");
    setError(null);
  };
  return (
    <div className="settings-page">
      <ListSection
        title="Personal access tokens"
        description="Tokens for scripts, the API and Git over HTTPS, acting as you within their scopes. Revoked tokens move to the archive below 7 days after revocation, expired ones 45 days after expiry, checked each time this page loads. Only you delete them."
        add="Create a token"
        adding={adding}
        onAdd={() => setAdding(true)}
        onClose={close}
        result={created && <NewSecret token={created.token} />}
        resultTitle="Token created"
        form={
            <form
              className="stack"
              onSubmit={(e) => {
                e.preventDefault();
                create.mutate({ name, scopes, expires_at: expires ? new Date(expires).toISOString() : null });
              }}
            >
              <ErrorBox error={error} />
              <div className="grid2">
                <Field label="Name">
                  <input value={name} onChange={(e) => setName(e.target.value)} />
                </Field>
                <Field label="Expires">
                  <DateField value={expires} onChange={setExpires} />
                </Field>
              </div>
              <ScopePicker
                scopes={scopes}
                onChange={setScopes}
                options={["api", "read_api", "read_user", "read_repository", "write_repository", "mcp", ...(me?.is_admin ? ["admin_mode"] : [])]}
              />
              <p className="muted small" style={{ margin: 0 }}>
                Use the token as your password for git over HTTPS once two-factor authentication is on. For an AI assistant, a <code>mcp</code> token reads,
                an <code>api</code> one changes things too: <Link to="/profile/assistants">AI assistants</Link> shows how to connect one.
              </p>
              <FormActions label="Create token" disabled={!name.trim()} busy={create.isPending} onCancel={close} />
            </form>
        }
      >
          {!adding && <ErrorBox error={error} />}
          <Q q={list}>
            {(tokens) => {
              // by the server's clock, as deleting is: the browser's may run ahead
              const isActive = (t: S["AccessToken"]) => !t.revoked && (!t.expired || t.has_unexpired_refresh_token);
              const active = tokens.filter((t) => !t.archived_at && isActive(t));
              const inactive = tokens.filter((t) => !t.archived_at && !isActive(t));
              const archived = tokens.filter((t) => t.archived_at);
              const row = (t: S["AccessToken"], extra: ReactNode, action: ReactNode) => (
                <div className={"item wrap" + fresh.fresh(t.id)} key={t.id}>
                  <div className="grow">
                    <strong>{t.name}</strong>
                    {t.token_prefix && <code className="small faint"> {t.token_prefix}…</code>}
                    <div className="small muted">
                      {t.scopes.join(", ")}
                      {t.mcp_used_at && <> · used by an AI assistant (MCP) {timeAgo(t.mcp_used_at)}</>}
                    </div>
                    {extra}
                  </div>
                  {t.revoked && t.revoked_at ? (
                    <span className="small faint">revoked {new Date(t.revoked_at).toLocaleDateString()}</span>
                  ) : (
                    t.expires_at && (
                      <span className="small faint">
                        {t.expired && t.has_unexpired_refresh_token
                          ? "Access token expired · client can refresh"
                          : `${t.expired ? "expired" : "expires"} ${new Date(t.expires_at).toLocaleDateString()}`}
                      </span>
                    )
                  )}
                  {action}
                </div>
              );
              // gone already: deleting it takes it off the list, the audit log keeps it
              const gone = (t: S["AccessToken"], label: string) => (
                <>
                  <StateBadge tone="neutral" icon={Ban}>
                    {t.revoked ? "Revoked" : "Expired"}
                  </StateBadge>
                  <button
                    className="icon-btn"
                    title={label}
                    aria-label={`Delete ${t.name}`}
                    disabled={del.isPending}
                    onClick={async () => {
                      const ok = await confirm({
                        title: `Delete the token “${t.name}”?`,
                        body: "It leaves this list; the audit log keeps its name and prefix.",
                        action: "Delete token",
                        danger: true,
                      });
                      if (ok) del.mutate(t.id);
                    }}
                  >
                    <Trash2 size={15} />
                  </button>
                </>
              );
              return (
                <>
                  {active.length === 0 ? (
                    <EmptyRow>No active tokens.</EmptyRow>
                  ) : (
                    <div className="list">
                      {active.map((t) =>
                        row(
                          t,
                          null,
                          <button
                            className="btn small danger"
                            onClick={async () => {
                              if (await confirm({ title: `Revoke the token “${t.name}”?`, body: "Scripts and tools that use it lose access at once.", action: "Revoke token", danger: true }))
                                revoke.mutate(t.id);
                            }}
                          >
                            Revoke
                          </button>,
                        ),
                      )}
                    </div>
                  )}
                  {inactive.length > 0 && (
                    <section>
                      <h3 className="small">Inactive</h3>
                      <div className="list">
                        {inactive.map((t) =>
                          row(
                            t,
                            t.archives_at && (
                              <div className="small faint" title={new Date(t.archives_at).toLocaleString()}>
                                Moves to the archive {timeUntil(t.archives_at)}
                              </div>
                            ),
                            gone(t, "Delete now"),
                          ),
                        )}
                      </div>
                    </section>
                  )}
                  {archived.length > 0 && (
                    <details className="more-rules">
                      <summary>
                        Archive<span className="section-count"> {archived.length}</span>
                      </summary>
                      <div className="list">
                        {archived.map((t) =>
                          row(
                            t,
                            t.archived_at && <div className="small faint">Archived {new Date(t.archived_at).toLocaleDateString()}</div>,
                            gone(t, "Delete"),
                          ),
                        )}
                      </div>
                    </details>
                  )}
                </>
              );
            }}
          </Q>
      </ListSection>
    </div>
  );
}

function Security() {
  const { user, refresh: reload } = useSession();
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  // the window that turns the app on: each time a new one, from the start
  const [adding, setAdding] = useState({ n: 0, open: false });
  const [disablePw, setDisablePw] = useState("");
  // just made: shown this once
  const [codes, setCodes] = useState<string[] | null>(null);
  const [codesPw, setCodesPw] = useState("");
  const queryClient = useQueryClient();
  // the account changed: its session (2FA state) and its count of codes left
  const refresh = async () => {
    await reload();
    await queryClient.invalidateQueries({ queryKey: ["recovery_codes"] });
  };
  const { run, msg, error } = useFormRun();
  const localSignIn = useLocalSignIn();
  // what its parts ask the server comes with the page, the first time, so that nothing moves
  // once it shows; asked again later, a part keeps the page (and the window open over it)
  const [shown, setShown] = useState(false);
  const loading = [useWebauthn(), useProviders(), useRecoveryLeft(!!user?.two_factor_enabled)].some((q) => q.isLoading) || localSignIn === undefined;
  if (!shown && !loading) setShown(true);
  if (!shown && loading) return <Spinner page />;
  return (
    <div className="settings-page">
      <ErrorBox error={error} />
      {msg && <div className="alert ok">{msg}</div>}
      {/* off: people sign in through the providers alone */}
      {localSignIn && (
        <Section title="Password" description="Used to sign in with a username and password.">
          <form
            className="stack"
            onSubmit={run(async () => {
              await api.put("/user/password", { current, new: next });
              setCurrent("");
              setNext("");
            }, "Password changed.")}
          >
            <Field label="Current password">
              <PasswordInput autoComplete="current-password" value={current} onChange={(e) => setCurrent(e.target.value)} />
            </Field>
            <Field label="New password" hint="At least 8 characters">
              <PasswordInput autoComplete="new-password" value={next} onChange={(e) => setNext(e.target.value)} />
            </Field>
            <div>
              <button className="btn primary">Change password</button>
            </div>
          </form>
        </Section>
      )}
      <Section
        title={
          <>
            Two-factor authentication{" "}
            {user?.two_factor_enabled ? (
              <StateBadge tone="ok" icon={ShieldCheck}>
                Enabled
              </StateBadge>
            ) : (
              <StateBadge tone="neutral" icon={ShieldOff}>
                Off
              </StateBadge>
            )}
          </>
        }
        description="Asked for after your password: a code from an authenticator app, or a security key. Some organizations require it."
      >
        <div className="stack">
          <Card
            title={
              <>
                Authenticator app{" "}
                {user?.totp_enabled && (
                  <StateBadge tone="ok" icon={CircleCheck}>
                    On
                  </StateBadge>
                )}
              </>
            }
          >
            {user?.totp_enabled ? (
              <form
                className="stack"
                onSubmit={run(async () => {
                  await api.post("/user/two_factor/disable", { password: disablePw });
                  setDisablePw("");
                  await refresh();
                }, "Authenticator app turned off.")}
              >
                <Field label="Confirm with your password">
                  <PasswordInput autoComplete="current-password" value={disablePw} onChange={(e) => setDisablePw(e.target.value)} />
                </Field>
                <div>
                  <button className="btn danger">Turn off the app</button>
                </div>
              </form>
            ) : (
              <div className="row wrap">
                <p className="muted grow" style={{ margin: 0, minWidth: "14rem" }}>
                  A code from an app on your phone, asked for after your password.
                </p>
                <button type="button" className="btn primary" onClick={() => setAdding(({ n }) => ({ n: n + 1, open: true }))}>
                  Set up an authenticator app
                </button>
              </div>
            )}
          </Card>
          <WebauthnCard kind="security_key" onCodes={setCodes} onChange={refresh} />
          {user?.two_factor_enabled && (
            <Card title="Recovery codes">
              <form
                className="stack"
                onSubmit={run(async () => {
                  const r = await api.post<S["NewRecoveryCodes"]>("/user/two_factor/recovery_codes", { password: codesPw });
                  setCodes(r.recovery_codes);
                  setCodesPw("");
                  await queryClient.invalidateQueries({ queryKey: ["recovery_codes"] });
                }, "")}
              >
                <RecoveryCodesLeft />
                <Field label="Confirm with your password">
                  <PasswordInput autoComplete="current-password" value={codesPw} onChange={(e) => setCodesPw(e.target.value)} />
                </Field>
                <div>
                  <button className="btn">New recovery codes</button>
                </div>
              </form>
            </Card>
          )}
        </div>
      </Section>
      {localSignIn && (
        <Section title="Passkeys" description="Sign in with your fingerprint, face or device PIN instead of your password. A passkey stays on your device or in your password manager.">
          <WebauthnCard kind="passkey" onCodes={setCodes} onChange={refresh} />
        </Section>
      )}
      <SignInProviders />
      {/* out of the card, which changes as the app is turned on: the codes show this once */}
      <SetUpApp key={adding.n} open={adding.open} onClose={() => setAdding((a) => ({ ...a, open: false }))} onChange={refresh} />
      <FormDialog open={!!codes} onClose={() => setCodes(null)} title="Save your recovery codes" keep>
        {codes && <RecoveryCodes codes={codes} onDone={() => setCodes(null)} />}
      </FormDialog>
    </div>
  );
}

/** The key as it is read and typed: in fours. */
const inFours = (key: string) => key.replace(/(.{4})(?=.)/g, "$1 ");

/**
 * The authenticator app turned on, in a window of three steps: the password; the app, which scans
 * the key and answers with six digits, the sixth sending them; then the recovery codes, shown this
 * once. Once the key shows, only its buttons close it. `onChange`: the account has its app.
 */
function SetUpApp({ open, onClose, onChange }: { open: boolean; onClose: () => void; onChange: () => Promise<void> }) {
  const localSignIn = useLocalSignIn();
  // who signs in through a provider may have no password: a recent sign-in stands for it
  const maybeNone = !!useProviders().data?.length;
  const [password, setPassword] = useState("");
  const [setup, setSetup] = useState<S["TotpSetup"] | null>(null);
  const [code, setCode] = useState("");
  const [codes, setCodes] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [copied, copy, shown] = useCopy();
  const at = codes ? 2 : setup ? 1 : 0;
  const go = async (what: () => Promise<void>) => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await what();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };
  const turnOn = (digits: string) =>
    go(async () => {
      try {
        setCodes((await api.post<S["TotpEnabled"]>("/user/two_factor/enable", { code: digits, password })).recovery_codes);
      } catch (e) {
        setCode("");
        throw e;
      }
      await onChange();
    });
  return (
    <FormDialog open={open} onClose={onClose} title="Set up an authenticator app" steps={{ names: [localSignIn ? "Password" : "Sign-in", "App", "Recovery codes"], at }} keep={at > 0}>
      {at === 0 && (
        <form
          className="stack"
          onSubmit={(e) => {
            e.preventDefault();
            go(async () => setSetup(await api.post<S["TotpSetup"]>("/user/two_factor/setup", { password })));
          }}
        >
          <ErrorBox error={error} />
          {localSignIn ? (
            <Field label="Your password" hint={maybeNone ? "To be sure it is you. No password, only single sign-on? Leave it empty, within 10 minutes of signing in." : "To be sure it is you."}>
              <PasswordInput autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />
            </Field>
          ) : (
            <p style={{ margin: 0 }}>To be sure it is you, this takes a sign-in of the last 10 minutes.</p>
          )}
          <FormActions label="Next" busy={busy} disabled={localSignIn && !maybeNone && !password} onCancel={onClose} />
        </form>
      )}
      {at === 1 && (
        <form
          className="stack"
          onSubmit={(e) => {
            e.preventDefault();
            turnOn(code);
          }}
        >
          <div className="scan">
            <QrCode text={setup!.otpauth_url} label="The QR code of your key" />
            <div className="scan-words">
              {/* a phone has the app, and nothing to scan (styles.css) */}
              <p>
                <b className="scan-code">Scan it with your authenticator app.</b>
                <b className="scan-phone">Add Forgust to your authenticator app.</b>
              </p>
              <p className="muted small">1Password, Bitwarden, Google Authenticator, Aegis… No app yet? Any of them will do.</p>
              <a className="btn scan-open" href={setup!.otpauth_url}>
                <Smartphone size={15} /> Open my authenticator app
              </a>
              <div className="small">
                <span className="muted">Or type this key in it:</span>
                <div className="scan-key">
                  <code ref={shown}>{inFours(setup!.secret)}</code>
                  <button type="button" className="icon-btn" title="Copy the key" aria-label="Copy the key" onClick={() => copy(setup!.secret)}>
                    <CopyIcon copied={copied} size={14} />
                  </button>
                </div>
              </div>
            </div>
          </div>
          <Field label="The 6-digit code it shows">
            <input
              className="six"
              inputMode="numeric"
              autoComplete="one-time-code"
              placeholder="000000"
              value={code}
              onChange={(e) => {
                // "123 456" is pasted too
                const digits = e.target.value.replace(/\D/g, "").slice(0, 6);
                setCode(digits);
                if (digits.length === 6 && digits !== code) turnOn(digits);
              }}
            />
          </Field>
          <ErrorBox error={error} />
          <FormActions label="Next" busy={busy} disabled={code.length < 6} onCancel={onClose} />
        </form>
      )}
      {codes && (
        <div className="stack">
          <div className="alert ok" role="status">
            <CircleCheck size={15} aria-hidden /> Your app is on: its code is asked for after your password.
          </div>
          <RecoveryCodes codes={codes} onDone={onClose} />
        </div>
      )}
    </FormDialog>
  );
}

/** A QR code: black on white whatever the theme, as phones read it; none for a text too long for one. */
function QrCode({ text, label }: { text: string; label: string }) {
  const squares = useMemo(() => qr(text), [text]);
  if (!squares) return null;
  // four squares of white around it
  const side = squares.length + 8;
  return (
    <svg className="qr" viewBox={`0 0 ${side} ${side}`} role="img" aria-label={label} shapeRendering="crispEdges">
      <path d={squares.flatMap((row, y) => row.map((dark, x) => (dark ? `M${x + 4} ${y + 4}h1v1h-1z` : ""))).join("")} />
    </svg>
  );
}

/** Recovery codes just made, in a window: to save now, they are not shown again. None: the account
 *  keeps those it had. */
function RecoveryCodes({ codes, onDone }: { codes: string[]; onDone: () => void }) {
  const [copied, copy, shown] = useCopy<HTMLPreElement>();
  const text = codes.join("\n") + "\n";
  if (!codes.length) {
    return (
      <div className="stack">
        <p style={{ margin: 0 }}>The recovery codes you saved before still work.</p>
        <RecoveryCodesLeft />
        <div className="modal-actions">
          <button type="button" className="btn primary" onClick={onDone}>
            Done
          </button>
        </div>
      </div>
    );
  }
  return (
    <div className="stack">
      <p style={{ margin: 0 }}>
        <b>Keep these codes somewhere safe, apart from your password.</b> If you lose your phone or your security key, each one signs you in once. They are not shown again.
      </p>
      <pre ref={shown} className="recovery-codes">
        {text}
      </pre>
      <div className="row">
        <button type="button" className="btn" onClick={() => copy(text)}>
          <CopyLabel copied={copied} />
        </button>
        <a className="btn" download="forgust-recovery-codes.txt" href={`data:text/plain;charset=utf-8,${encodeURIComponent(text)}`}>
          <Download size={15} /> Download
        </a>
      </div>
      <div className="modal-actions">
        <button type="button" className="btn primary" onClick={onDone}>
          I saved them
        </button>
      </div>
    </div>
  );
}

type CredentialKind = S["CredentialKind"];

/** What each kind is called, and how it is explained. */
const KINDS: Record<CredentialKind, { label: string; title: string; empty: string; hint: string }> = {
  security_key: {
    label: "security key",
    title: "Security keys",
    empty: "No security keys yet. Add one: you touch it after your password.",
    hint: "To tell your keys apart: “YubiKey 5C”",
  },
  passkey: { label: "passkey", title: "Your passkeys", empty: "No passkeys yet.", hint: "Where it is kept: “Phone”, “Laptop”" },
};

/** Security keys or passkeys: the list (rename, remove), and adding one in a window. */
function WebauthnCard({ kind, onCodes, onChange }: { kind: CredentialKind; onCodes: (c: string[]) => void; onChange: () => Promise<void> }) {
  const list = useWebauthn();
  const [adding, setAdding] = useState(false);
  const [name, setName] = useState("");
  const [pw, setPw] = useState("");
  const [busy, setBusy] = useState(false);
  const [addError, setAddError] = useState<unknown>(null);
  const fresh = useJustAdded();
  const { run, msg, error } = useFormRun(() => list.refetch());
  const copy = KINDS[kind];
  const close = () => {
    setAdding(false);
    setName("");
    setPw("");
    setAddError(null);
  };
  const add = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setAddError(null);
    try {
      const start = await api.post<S["WebauthnRegistration"]>("/user/webauthn/register/start", { kind, password: pw });
      let credential;
      try {
        credential = await createCredential(start.options);
      } catch (err) {
        throw cancelled(err) ? new Error(`Nothing was added: the ${copy.label} was not confirmed.`) : err;
      }
      const r = await api.post<S["WebauthnRegistered"]>("/user/webauthn/register/finish", { ceremony: start.ceremony, name, credential });
      fresh.mark(name.trim());
      close();
      if (r.recovery_codes.length) onCodes(r.recovery_codes);
      await list.refetch();
      await onChange();
    } catch (err) {
      setAddError(err);
    } finally {
      setBusy(false);
    }
  };
  const button = `Add a ${copy.label}`;
  return (
    <Q q={list}>
      {(data) => {
        if (!data.available || !webauthnSupported()) {
          return (
            <Card title={copy.title}>
              <p className="muted" style={{ margin: 0 }}>
                {!data.available ? "Security keys and passkeys need Forgust served over https; ask your administrator." : "This browser cannot use security keys or passkeys."}
              </p>
            </Card>
          );
        }
        const items = data.credentials.filter((c) => c.kind === kind);
        return (
          <Card
            title={<>{copy.title} {items.length > 0 && <span className="section-count">{items.length}</span>}</>}
            actions={
              <button className="btn primary" onClick={() => setAdding(true)}>
                <Plus size={14} aria-hidden /> {button}
              </button>
            }
          >
            <div className="stack">
              <ErrorBox error={error} />
              {msg && <div className="alert ok">{msg}</div>}
              {items.length === 0 ? (
                <p className="muted" style={{ margin: 0 }}>
                  {copy.empty}
                </p>
              ) : (
                <div className="list">
                  {items.map((c) => (
                    <CredentialRow key={c.id} credential={c} run={run} onChange={onChange} fresh={fresh.fresh(c.name)} />
                  ))}
                </div>
              )}
            </div>
            <FormDialog open={adding} onClose={close} title={button}>
              <form className="stack" onSubmit={add}>
                <ErrorBox error={addError} />
                <Field label="Name" hint={copy.hint}>
                  <input value={name} maxLength={64} onChange={(e) => setName(e.target.value)} />
                </Field>
                <Field label="Confirm with your password">
                  <PasswordInput autoComplete="current-password" value={pw} onChange={(e) => setPw(e.target.value)} />
                </Field>
                <FormActions label={`Add ${copy.label}`} disabled={!name.trim() || !pw} busy={busy} onCancel={close} />
              </form>
            </FormDialog>
          </Card>
        );
      }}
    </Q>
  );
}

/** One security key or passkey: rename it, or remove it (the password again). */
function CredentialRow({
  credential: c,
  run,
  onChange,
  fresh,
}: {
  credential: S["CredentialInfo"];
  run: ReturnType<typeof useFormRun>["run"];
  onChange: () => Promise<void>;
  /** the class of the one just added */
  fresh: string;
}) {
  // renaming (the new name) or removing (the password), or neither
  const [edit, setEdit] = useState<{ mode: "rename" | "remove"; value: string } | null>(null);
  const value = edit?.value ?? "";
  const set = (v: string) => edit && setEdit({ ...edit, value: v });
  return (
    <div className={`item wrap${fresh}`}>
      <div className="grow">
        {edit?.mode === "rename" ? <input aria-label="New name" autoFocus value={value} onChange={(e) => set(e.target.value)} /> : <strong>{c.name}</strong>}
        <div className="small muted">
          added {timeAgo(c.created_at)} · {c.last_used_at ? `last used ${timeAgo(c.last_used_at)}` : "never used"}
        </div>
      </div>
      {edit === null ? (
        <>
          <button className="btn small" onClick={() => setEdit({ mode: "rename", value: c.name })}>
            Rename
          </button>
          <button className="btn small danger" onClick={() => setEdit({ mode: "remove", value: "" })}>
            Remove…
          </button>
        </>
      ) : (
        <>
          {edit.mode === "remove" && (
            <PasswordInput aria-label="Your password" placeholder="Your password" autoComplete="current-password" value={value} onChange={(e) => set(e.target.value)} />
          )}
          <button
            className={`btn small ${edit.mode === "remove" ? "danger" : "primary"}`}
            onClick={run(
              async () => {
                if (edit.mode === "rename") await api.put(`/user/webauthn/${c.id}`, { name: value });
                else {
                  await api.post(`/user/webauthn/${c.id}/remove`, { password: value });
                  await onChange();
                }
                setEdit(null);
              },
              edit.mode === "rename" ? "Renamed." : `${c.name} removed.`,
            )}
          >
            {edit.mode === "rename" ? "Save" : "Remove"}
          </button>
          <button className="btn small" onClick={() => setEdit(null)}>
            Cancel
          </button>
        </>
      )}
    </div>
  );
}

function RecoveryCodesLeft() {
  const q = useRecoveryLeft(true);
  if (!q.data) return null;
  const n = q.data.remaining;
  return (
    <p className={`small ${n < 3 ? "" : "muted"}`} style={{ margin: 0 }}>
      {n === 0 ? "No recovery codes left: make new ones." : `${n} recovery code${n === 1 ? "" : "s"} left.`}
      {n > 0 && n < 3 && " Make new ones soon."}
    </p>
  );
}

/** The instance's sign-in providers, and which are linked to the account. */
const useProviders = () => useQuery({ queryKey: ["identities"], queryFn: () => api.get<S["LinkedProvider"][]>("/user/identities") });
/** The account's security keys and passkeys. */
const useWebauthn = () => useQuery({ queryKey: ["webauthn"], queryFn: () => api.get<S["WebauthnCredentials"]>("/user/webauthn") });
/** How many recovery codes are left (asked only with two-factor on). */
const useRecoveryLeft = (enabled: boolean) => useQuery({ queryKey: ["recovery_codes"], queryFn: () => api.get<S["RecoveryCodesLeft"]>("/user/two_factor/recovery_codes"), enabled });

/** Single sign-on providers linked to the account: link one (through its sign-in page) or unlink it. */
function SignInProviders() {
  const [params] = useSearchParams();
  const providers = useProviders();
  const [password, setPassword] = useState("");
  const { run, msg, error } = useFormRun(() => providers.refetch());
  if (!providers.data?.length) return null;
  const linked = providers.data.find((p) => p.name === params.get("linked"));
  return (
    <Section id="sign-in-providers" title="Single sign-on" description="Sign in through a provider instead of your password. Linking takes you to the provider to sign in there.">
      <div className="stack">
        <ErrorBox error={error ?? params.get("link_error")} />
        {msg ? <div className="alert ok">{msg}</div> : linked?.linked_at && !error && <div className="alert ok">{linked.display_name} is linked: you can sign in with it.</div>}
        <Field label="Confirm with your password" hint="Needed to link or unlink (accounts without a password: leave empty within 10 minutes of signing in)">
          <PasswordInput autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />
        </Field>
        {providers.data.map((p) => (
          <div key={p.name} className="row wrap">
            <strong>{p.display_name}</strong>
            {p.linked_at ? (
              <StateBadge tone="ok" icon={Link2}>
                Linked {timeAgo(p.linked_at)}
              </StateBadge>
            ) : (
              <StateBadge tone="neutral" icon={Unlink}>
                Not linked
              </StateBadge>
            )}
            <span style={{ flex: 1 }} />
            {p.linked_at ? (
              <button
                className="btn danger"
                onClick={run(
                  async () => {
                    await api.post(`/user/identities/${enc(p.name)}/unlink`, { password });
                    setPassword("");
                  },
                  `${p.display_name} unlinked.`,
                  {
                    title: `Stop signing in with ${p.display_name}?`,
                    action: `Unlink ${p.display_name}`,
                    danger: true,
                  },
                )}
              >
                Unlink
              </button>
            ) : (
              <button
                className="btn"
                onClick={run(async () => {
                  const { url } = await api.post<S["LinkStart"]>(`/user/identities/${enc(p.name)}/link`, { password });
                  window.location.assign(url);
                }, "")}
              >
                Link {p.display_name}
              </button>
            )}
          </div>
        ))}
      </div>
    </Section>
  );
}
