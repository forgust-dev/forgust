import { useMemo, useState, type FormEvent, type ReactNode } from "react";
import { Link, Route, Routes, useLocation, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useMutation, useQuery, useQueryClient } from "../api/query";
import { api, enc, type S } from "../api/client";
import { ago, inLocale, moment, until } from "../words";
import { useSession } from "../session";
import { Avatar, Badge, Card, CopyIcon, CopyLabel, ErrorBox, Field, ListHead, NewSecret, PageName, PasswordInput, Q, Section, Spinner, useCopy, useFormRun, useNamed, StateBadge } from "../components/ui";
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
import { PROFILE_FIRST, profilePage } from "./profilePages";
import { AssistantActivity, Assistants } from "./Assistants";
import { profileItems } from "../shell/navItems";
import { MenuPage, useMenuPage } from "../shell/Phone";
import { usePageTitle } from "../shell/title";
import { useLocalSignIn } from "../prefetch";
import { useConfirm } from "../shell/dialog";
import { Ban, CircleCheck, Download, Link2, Plus, ShieldCheck, ShieldOff, Smartphone, Trash2, Unlink } from "lucide-react";

/** Where you are signed in: each browser, and signing one out. */
function Sessions() {
  const { t } = useTranslation("account");
  return (
    <div className="settings-page">
      <Section
        id="sessions"
        title={t("sessions.title")}
        description={t("sessions.about")}
      >
        <MySessions />
      </Section>
    </div>
  );
}

/** How pages look in this browser. */
function Appearance() {
  const { t } = useTranslation("account");
  const [icons, setIcons] = useFileIcons();
  return (
    <div className="settings-page">
      <Section id="file-icons" title={t("appearance.icons")} description={t("appearance.icons_about")}>
        <SettingSwitch checked={icons} onSave={async (on) => setIcons(on)}>
          {t("appearance.icons_on")}
        </SettingSwitch>
      </Section>
    </div>
  );
}

export function Profile() {
  const { t } = useTranslation(["account", "nav"]);
  const loc = useLocation();
  const at = profilePage(loc.pathname);
  const label = at && t(`nav:profile.${at.path || "profile"}`);
  // on a phone, what opens on the profile elsewhere is the list of these pages
  const all = useMenuPage(loc.pathname.replace(/^\/profile\/?/, ""), `/profile/${PROFILE_FIRST}`);
  usePageTitle(all ? null : label ? t("page_title", { page: label }) : t("nav:your_settings"));
  const title = label ?? t("nav:your_settings");
  const named = useNamed(title);
  if (all)
    return (
      <div className="page">
        <MenuPage title={t("nav:your_settings")} pages={profileItems()} />
      </div>
    );
  // the pages are in the sidebar while you are here (shell/Shell.tsx): here, which one this is
  return (
    <div className="page">
      <ListHead title={title} />
      <PageName.Provider value={named ? null : title}>
        <Routes>
          {["", PROFILE_FIRST].map((path) => (
            <Route key={path} path={path} element={<ProfileForm />} />
          ))}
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
      </PageName.Provider>
    </div>
  );
}

function ProfileForm() {
  const { t } = useTranslation("account");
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
    ? t("me.email_at_once")
    : pending
      ? undefined
      : user?.email_verified === false
        ? t("me.email_unconfirmed")
        : t("me.email_change");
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
      <Section title={t("picture.title")} description={t("picture.about")}>
        <AvatarUpload
          preview={<Avatar name={user?.name || user?.username || "?"} username={user?.username} src={user?.avatar_url ?? null} className="big" />}
          path="/user/avatar"
          hasOne={!!user?.avatar_url}
          onChanged={() => {
            void refresh();
            // who has a picture: theirs changed
            void qc.invalidateQueries({ queryKey: ["avatars"] });
          }}
          what={t("picture.where")}
        />
      </Section>
      <Section title={t("me.title")} description={t("me.about")}>
        <form className="stack" style={{ maxWidth: 520 }} onSubmit={submit}>
          <ErrorBox error={error} />
          <Field label={t("me.username")}>
            <input value={user?.username ?? ""} disabled />
          </Field>
          <Field label={t("fields.name")}>
            <input value={name} onChange={(e) => form.set({ name: e.target.value, email })} />
          </Field>
          <Field label={t("me.email")} hint={emailHint}>
            <input type="email" autoComplete="email" value={email} onChange={(e) => form.set({ name, email: e.target.value })} />
          </Field>
          {emailChanges && (
            <Field label={t("fields.current_password")} hint={t("me.password_hint")}>
              <PasswordInput autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />
            </Field>
          )}
          {pending && (
            <div className="alert">
              <Trans t={t} i18nKey="me.pending" values={{ email: pending, current: user?.email }} components={{ strong: <strong /> }} /> <ResendLink />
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
  const { t } = useTranslation(["account", "common", "nav"]);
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
        title={t("nav:profile.gpg_keys")}
        description={t("gpg.about")}
        add={t("gpg.add")}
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
              <Field label={t("gpg.key")} hint={t("gpg.key_hint", { id: t("gpg.your_id") })}>
                <textarea
                  className="mono"
                  value={key}
                  onChange={(e) => setKey(e.target.value)}
                  placeholder="-----BEGIN PGP PUBLIC KEY BLOCK-----" // not words: an example
                  rows={6}
                />
              </Field>
              <FormActions label={t("keys.add_submit")} disabled={!key.trim()} busy={add.isPending} onCancel={close} />
            </form>
        }
      >
          {!adding && <ErrorBox error={error} />}
          <Q q={list}>
            {(keys) =>
              keys.length === 0 ? (
                <EmptyRow>{t("gpg.none")}</EmptyRow>
              ) : (
                <div className="list">
                  {keys.map((k) => (
                    <div className={"item" + fresh.fresh(k.id)} key={k.id}>
                      <div className="grow">
                        <strong className="mono">{k.fingerprint.replace(/(.{4})/g, "$1 ").trim()}</strong>
                        <div className="small faint">{k.emails.length ? k.emails.join(", ") : t("gpg.no_email")}</div>
                      </div>
                      <span className="small faint">{t("when.added", { when: ago(k.created_at) })}</span>
                      <button
                        className="icon-btn"
                        title={t("common:actions.delete")}
                        aria-label={t("gpg.delete_label", { id: k.fingerprint.slice(-16) })}
                        onClick={async () => {
                          const ok = await confirm({
                            title: t("gpg.delete_title", { id: k.fingerprint.slice(-16) }),
                            body: t("keys.unverified"),
                            action: t("keys.delete"),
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

const KEY_USAGES = ["auth_and_signing", "auth", "signing"] as const satisfies readonly S["KeyUsage"][];

/** Where ssh-keygen puts a public key of this type (`ssh-rsa AAAA…` → `~/.ssh/id_rsa.pub`). */
const KEY_FILES: Record<string, string> = {
  "ssh-ed25519": "id_ed25519",
  "ssh-mldsa44-ed25519": "id_mldsa44_ed25519",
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
  const { t } = useTranslation(["account", "common", "nav"]);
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
        title={t("nav:profile.keys")}
        description={t("ssh.about")}
        add={t("ssh.add")}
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
              <Field label={t("ssh.key")} hint={t("ssh.key_hint")}>
                <textarea
                  className="mono"
                  value={key}
                  onChange={(e) => {
                    // the title follows the key's comment until you type your own
                    if (!title || title === keyComment(key)) setTitle(keyComment(e.target.value));
                    setKey(e.target.value);
                  }}
                  placeholder="ssh-ed25519 AAAA… you@laptop" // not words: an example
                />
              </Field>
              <Field label={t("ssh.name")} hint={t("ssh.name_hint")}>
                <input value={title} onChange={(e) => setTitle(e.target.value)} placeholder={t("ssh.name_example")} />
              </Field>
              <Field
                label={t("ssh.use")}
                hint={
                  usage === "auth" ? (
                    t("ssh.auth_hint")
                  ) : (
                    <Trans
                      t={t}
                      i18nKey="ssh.sign_hint"
                      components={{
                        format: <code>git config gpg.format ssh</code>, // not words: a command
                        signer: <code>git config user.signingkey {keyFile(key)}</code>, // not words: a command
                        commit: <code>git commit -S</code>, // not words: a command
                      }}
                    />
                  )
                }
              >
                <Select value={usage} onChange={(v) => setUsage(v as S["KeyUsage"])} options={KEY_USAGES.map((value) => ({ value, label: t(`ssh.usage.${value}`) }))} />
              </Field>
              <FormActions label={t("keys.add_submit")} disabled={!key.trim()} busy={add.isPending} onCancel={close} />
            </form>
        }
      >
          {!adding && <ErrorBox error={error} />}
          <Q q={list}>
            {(keys) =>
              keys.length === 0 ? (
                <EmptyRow>{t("ssh.none")}</EmptyRow>
              ) : (
                <div className="list">
                  {keys.map((k) => (
                    <div className={"item" + fresh.fresh(k.id)} key={k.id}>
                      {/* its fingerprint whole, on two lines where it must; when it was last used under it */}
                      <div className="grow" style={{ minWidth: 0 }}>
                        <strong>{k.title}</strong> <Badge>{t(`ssh.usage.${k.usage_type}`)}</Badge>
                        <div className="small faint mono" style={{ overflowWrap: "anywhere" }}>
                          {k.fingerprint}
                        </div>
                        {/* signing in is the use we see: verifying commits does not count */}
                        {k.usage_type !== "signing" && <div className="small faint">{k.last_used_at ? t("when.last_used", { when: ago(k.last_used_at) }) : t("when.never_used")}</div>}
                      </div>
                      <button
                        className="icon-btn"
                        title={t("common:actions.delete")}
                        aria-label={t("ssh.delete_label", { name: k.title })}
                        onClick={async () => {
                          const body = {
                            auth: t("ssh.delete_auth"),
                            signing: t("keys.unverified"),
                            auth_and_signing: t("ssh.delete_both"),
                          }[k.usage_type];
                          if (await confirm({ title: t("ssh.delete_title", { name: k.title }), body, action: t("keys.delete"), danger: true })) del.mutate(k.id);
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
  const { t } = useTranslation(["account", "common"]);
  const { user: me } = useSession();
  const [name, setName] = useState("");
  const [scopes, setScopes] = useState<string[]>(["read_repository", "write_repository", "read_registry", "write_registry"]);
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
        title={t("tokens.title")}
        description={t("tokens.about")}
        add={t("tokens.add")}
        adding={adding}
        onAdd={() => setAdding(true)}
        onClose={close}
        keep={create.isPending}
        result={created && <NewSecret token={created.token} />}
        resultTitle={t("tokens.created")}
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
                <Field label={t("fields.name")}>
                  <input value={name} onChange={(e) => setName(e.target.value)} />
                </Field>
                <Field label={t("tokens.expiry")}>
                  <DateField value={expires} onChange={setExpires} />
                </Field>
              </div>
              <ScopePicker
                scopes={scopes}
                onChange={setScopes}
                options={["api", "read_api", "read_repository", "write_repository", "read_registry", "write_registry", "read_package_registry", "write_package_registry", "read_user", "mcp", ...(me?.is_admin ? ["admin_mode"] : [])]}
              />
              <p className="muted small" style={{ margin: 0 }}>
                <Trans t={t} i18nKey="tokens.how" components={{ code: <code />, a: <Link to="/profile/assistants" /> }} />
              </p>
              <FormActions label={t("tokens.submit")} disabled={!name.trim()} busy={create.isPending} keep onCancel={close} />
            </form>
        }
      >
          {!adding && <ErrorBox error={error} />}
          <Q q={list}>
            {(tokens) => {
              // by the server's clock, as deleting is: the browser's may run ahead
              const isActive = (k: S["AccessToken"]) => !k.revoked && (!k.expired || k.has_unexpired_refresh_token);
              const active = tokens.filter((k) => !k.archived_at && isActive(k));
              const inactive = tokens.filter((k) => !k.archived_at && !isActive(k));
              const archived = tokens.filter((k) => k.archived_at);
              const row = (k: S["AccessToken"], extra: ReactNode, action: ReactNode) => (
                <div className={"item wrap" + fresh.fresh(k.id)} key={k.id}>
                  <div className="grow">
                    <strong>{k.name}</strong>
                    {k.token_prefix && <code className="small faint"> {k.token_prefix}…</code>}
                    <div className="small muted">
                      {k.scopes.join(", ")}
                      {k.mcp_used_at && <> · {t("tokens.used_mcp", { when: ago(k.mcp_used_at) })}</>}
                    </div>
                    {extra}
                  </div>
                  {k.revoked && k.revoked_at ? (
                    <span className="small faint">{t("tokens.revoked_on", { date: inLocale(new Date(k.revoked_at), {}) })}</span>
                  ) : (
                    k.expires_at && (
                      <span className="small faint">
                        {k.expired && k.has_unexpired_refresh_token
                          ? t("tokens.refreshable")
                          : t(k.expired ? "tokens.expired_on" : "tokens.expires_on", { date: inLocale(new Date(k.expires_at), {}) })}
                      </span>
                    )
                  )}
                  {action}
                </div>
              );
              // gone already: deleting it takes it off the list, the audit log keeps it
              const gone = (k: S["AccessToken"], label: string) => (
                <>
                  <StateBadge tone="neutral" icon={Ban}>
                    {t(k.revoked ? "tokens.is_revoked" : "tokens.is_expired")}
                  </StateBadge>
                  <button
                    className="icon-btn"
                    title={label}
                    aria-label={t("tokens.delete_label", { name: k.name })}
                    disabled={del.isPending}
                    onClick={async () => {
                      const ok = await confirm({
                        title: t("tokens.delete_title", { name: k.name }),
                        body: t("tokens.delete_body"),
                        action: t("tokens.delete"),
                        danger: true,
                      });
                      if (ok) del.mutate(k.id);
                    }}
                  >
                    <Trash2 size={15} />
                  </button>
                </>
              );
              return (
                <>
                  {active.length === 0 ? (
                    <EmptyRow>{t("tokens.none")}</EmptyRow>
                  ) : (
                    <div className="list">
                      {active.map((k) =>
                        row(
                          k,
                          null,
                          <button
                            className="btn small danger"
                            onClick={async () => {
                              if (await confirm({ title: t("tokens.revoke_title", { name: k.name }), body: t("tokens.revoke_body"), action: t("tokens.revoke_submit"), danger: true }))
                                revoke.mutate(k.id);
                            }}
                          >
                            {t("tokens.revoke")}
                          </button>,
                        ),
                      )}
                    </div>
                  )}
                  {inactive.length > 0 && (
                    <section>
                      <h3 className="small">{t("tokens.inactive")}</h3>
                      <div className="list">
                        {inactive.map((k) =>
                          row(
                            k,
                            k.archives_at && (
                              <div className="small faint" title={moment(k.archives_at)}>
                                {t("tokens.archives", { when: until(k.archives_at) })}
                              </div>
                            ),
                            gone(k, t("tokens.delete_now")),
                          ),
                        )}
                      </div>
                    </section>
                  )}
                  {archived.length > 0 && (
                    <details className="more-rules">
                      <summary>
                        {t("tokens.archive")}
                        <span className="section-count"> {archived.length}</span>
                      </summary>
                      <div className="list">
                        {archived.map((k) =>
                          row(
                            k,
                            k.archived_at && <div className="small faint">{t("tokens.archived_on", { date: inLocale(new Date(k.archived_at), {}) })}</div>,
                            gone(k, t("common:actions.delete")),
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
  const { t } = useTranslation("account");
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
        <Section title={t("password.title")} description={t("password.about")}>
          <form
            className="stack"
            onSubmit={run(async () => {
              await api.put("/user/password", { current, new: next });
              setCurrent("");
              setNext("");
            }, t("password.changed"))}
          >
            <Field label={t("fields.current_password")}>
              <PasswordInput autoComplete="current-password" value={current} onChange={(e) => setCurrent(e.target.value)} />
            </Field>
            <Field label={t("password.new")} hint={t("password.new_hint")}>
              <PasswordInput autoComplete="new-password" value={next} onChange={(e) => setNext(e.target.value)} />
            </Field>
            <div>
              <button className="btn primary">{t("password.submit")}</button>
            </div>
          </form>
        </Section>
      )}
      <Section
        title={
          <>
            {t("two_factor.title")}{" "}
            {user?.two_factor_enabled ? (
              <StateBadge tone="ok" icon={ShieldCheck}>
                {t("two_factor.enabled")}
              </StateBadge>
            ) : (
              <StateBadge tone="neutral" icon={ShieldOff}>
                {t("two_factor.off")}
              </StateBadge>
            )}
          </>
        }
        description={t("two_factor.about")}
      >
        <div className="stack">
          <Card
            title={
              <>
                {t("two_factor.app")}{" "}
                {user?.totp_enabled && (
                  <StateBadge tone="ok" icon={CircleCheck}>
                    {t("two_factor.on")}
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
                }, t("two_factor.app_off"))}
              >
                <Field label={t("fields.confirm_password")}>
                  <PasswordInput autoComplete="current-password" value={disablePw} onChange={(e) => setDisablePw(e.target.value)} />
                </Field>
                <div>
                  <button className="btn danger">{t("two_factor.turn_off")}</button>
                </div>
              </form>
            ) : (
              <div className="row wrap">
                <p className="muted grow" style={{ margin: 0, minWidth: "14rem" }}>
                  {t("two_factor.app_about")}
                </p>
                <button type="button" className="btn primary" onClick={() => setAdding(({ n }) => ({ n: n + 1, open: true }))}>
                  {t("two_factor.set_up")}
                </button>
              </div>
            )}
          </Card>
          <WebauthnCard kind="security_key" onCodes={setCodes} onChange={refresh} />
          {user?.two_factor_enabled && (
            <Card title={t("codes.title")}>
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
                <Field label={t("fields.confirm_password")}>
                  <PasswordInput autoComplete="current-password" value={codesPw} onChange={(e) => setCodesPw(e.target.value)} />
                </Field>
                <div>
                  <button className="btn">{t("codes.new")}</button>
                </div>
              </form>
            </Card>
          )}
        </div>
      </Section>
      {localSignIn && (
        <Section title={t("webauthn.passkeys")} description={t("webauthn.passkeys_about")}>
          <WebauthnCard kind="passkey" onCodes={setCodes} onChange={refresh} />
        </Section>
      )}
      <SignInProviders />
      {/* out of the card, which changes as the app is turned on: the codes show this once */}
      <SetUpApp key={adding.n} open={adding.open} onClose={() => setAdding((a) => ({ ...a, open: false }))} onChange={refresh} />
      <FormDialog open={!!codes} onClose={() => setCodes(null)} title={t("codes.save_title")} keep>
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
  const { t } = useTranslation("account");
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
    <FormDialog open={open} onClose={onClose} title={t("two_factor.set_up")} steps={{ names: [t(localSignIn ? "password.title" : "two_factor.step_sign_in"), t("two_factor.step_app"), t("codes.title")], at }} keep={at > 0}>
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
            <Field label={t("fields.your_password")} hint={t(maybeNone ? "two_factor.sure_or_none" : "two_factor.sure")}>
              <PasswordInput autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />
            </Field>
          ) : (
            <p style={{ margin: 0 }}>{t("two_factor.sure_recent")}</p>
          )}
          <FormActions label={t("two_factor.next")} busy={busy} disabled={localSignIn && !maybeNone && !password} onCancel={onClose} />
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
            <QrCode text={setup!.otpauth_url} label={t("two_factor.qr")} />
            <div className="scan-words">
              {/* a phone has the app, and nothing to scan (styles.css) */}
              <p>
                <b className="scan-code">{t("two_factor.scan")}</b>
                <b className="scan-phone">{t("two_factor.scan_phone")}</b>
              </p>
              <p className="muted small">{t("two_factor.which_app")}</p>
              <a className="btn scan-open" href={setup!.otpauth_url}>
                <Smartphone size={15} /> {t("two_factor.open_app")}
              </a>
              <div className="small">
                <span className="muted">{t("two_factor.or_type")}</span>
                <div className="scan-key">
                  <code ref={shown}>{inFours(setup!.secret)}</code>
                  <button type="button" className="icon-btn" title={t("two_factor.copy_key")} aria-label={t("two_factor.copy_key")} onClick={() => copy(setup!.secret)}>
                    <CopyIcon copied={copied} size={14} />
                  </button>
                </div>
              </div>
            </div>
          </div>
          <Field label={t("two_factor.code")}>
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
          <FormActions label={t("two_factor.next")} busy={busy} disabled={code.length < 6} onCancel={onClose} />
        </form>
      )}
      {codes && (
        <div className="stack">
          <div className="alert ok" role="status">
            <CircleCheck size={15} aria-hidden /> {t("two_factor.app_on")}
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
  const { t } = useTranslation("account");
  const [copied, copy, shown] = useCopy<HTMLPreElement>();
  const text = codes.join("\n") + "\n";
  if (!codes.length) {
    return (
      <div className="stack">
        <p style={{ margin: 0 }}>{t("codes.still_work")}</p>
        <RecoveryCodesLeft />
        <div className="modal-actions">
          <button type="button" className="btn primary" onClick={onDone}>
            {t("done")}
          </button>
        </div>
      </div>
    );
  }
  return (
    <div className="stack">
      <p style={{ margin: 0 }}>
        <Trans t={t} i18nKey="codes.keep" components={{ b: <b /> }} />
      </p>
      <pre ref={shown} className="recovery-codes">
        {text}
      </pre>
      <div className="row">
        <button type="button" className="btn" onClick={() => copy(text)}>
          <CopyLabel copied={copied} />
        </button>
        <a className="btn" download="forgust-recovery-codes.txt" href={`data:text/plain;charset=utf-8,${encodeURIComponent(text)}`}>
          <Download size={15} /> {t("codes.download")}
        </a>
      </div>
      <div className="modal-actions">
        <button type="button" className="btn primary" onClick={onDone}>
          {t("codes.saved")}
        </button>
      </div>
    </div>
  );
}

type CredentialKind = S["CredentialKind"];

/** Security keys or passkeys: the list (rename, remove), and adding one in a window. */
function WebauthnCard({ kind, onCodes, onChange }: { kind: CredentialKind; onCodes: (c: string[]) => void; onChange: () => Promise<void> }) {
  const { t } = useTranslation("account");
  const list = useWebauthn();
  const [adding, setAdding] = useState(false);
  const [name, setName] = useState("");
  const [pw, setPw] = useState("");
  const [busy, setBusy] = useState(false);
  const [addError, setAddError] = useState<unknown>(null);
  const fresh = useJustAdded();
  const { run, msg, error } = useFormRun(() => list.refetch());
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
        throw cancelled(err) ? new Error(t(`webauthn.${kind}.not_added`)) : err;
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
  const title = t(`webauthn.${kind}.title`);
  const button = t(`webauthn.${kind}.add`);
  return (
    <Q q={list}>
      {(data) => {
        if (!data.available || !webauthnSupported()) {
          return (
            <Card title={title}>
              <p className="muted" style={{ margin: 0 }}>
                {t(!data.available ? "webauthn.needs_https" : "webauthn.unsupported")}
              </p>
            </Card>
          );
        }
        const items = data.credentials.filter((c) => c.kind === kind);
        return (
          <Card
            title={<>{title} {items.length > 0 && <span className="section-count">{items.length}</span>}</>}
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
                  {t(`webauthn.${kind}.none`)}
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
                <Field label={t("fields.name")} hint={t(`webauthn.${kind}.hint`)}>
                  <input value={name} maxLength={64} onChange={(e) => setName(e.target.value)} />
                </Field>
                <Field label={t("fields.confirm_password")}>
                  <PasswordInput autoComplete="current-password" value={pw} onChange={(e) => setPw(e.target.value)} />
                </Field>
                <FormActions label={t(`webauthn.${kind}.submit`)} disabled={!name.trim() || !pw} busy={busy} onCancel={close} />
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
  const { t } = useTranslation(["account", "common"]);
  // renaming (the new name) or removing (the password), or neither
  const [edit, setEdit] = useState<{ mode: "rename" | "remove"; value: string } | null>(null);
  const value = edit?.value ?? "";
  const set = (v: string) => edit && setEdit({ ...edit, value: v });
  return (
    <div className={`item wrap${fresh}`}>
      <div className="grow">
        {edit?.mode === "rename" ? <input aria-label={t("webauthn.new_name")} autoFocus value={value} onChange={(e) => set(e.target.value)} /> : <strong>{c.name}</strong>}
        <div className="small muted">
          {t("when.added", { when: ago(c.created_at) })} · {c.last_used_at ? t("when.last_used", { when: ago(c.last_used_at) }) : t("when.never_used")}
        </div>
      </div>
      {edit === null ? (
        <>
          <button className="btn small" onClick={() => setEdit({ mode: "rename", value: c.name })}>
            {t("webauthn.rename")}
          </button>
          <button className="btn small danger" onClick={() => setEdit({ mode: "remove", value: "" })}>
            {t("webauthn.remove_ask")}
          </button>
        </>
      ) : (
        <>
          {edit.mode === "remove" && (
            <PasswordInput aria-label={t("fields.your_password")} placeholder={t("fields.your_password")} autoComplete="current-password" value={value} onChange={(e) => set(e.target.value)} />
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
              edit.mode === "rename" ? t("webauthn.renamed") : t("webauthn.removed", { name: c.name }),
            )}
          >
            {edit.mode === "rename" ? t("common:actions.save") : t("remove")}
          </button>
          <button className="btn small" onClick={() => setEdit(null)}>
            {t("common:actions.cancel")}
          </button>
        </>
      )}
    </div>
  );
}

function RecoveryCodesLeft() {
  const { t } = useTranslation("account");
  const q = useRecoveryLeft(true);
  if (!q.data) return null;
  const n = q.data.remaining;
  return (
    <p className={`small ${n < 3 ? "" : "muted"}`} style={{ margin: 0 }}>
      {n === 0 ? t("codes.none_left") : t(n < 3 ? "codes.left_few" : "codes.left", { count: n })}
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
  const { t } = useTranslation("account");
  const [params] = useSearchParams();
  const providers = useProviders();
  const [password, setPassword] = useState("");
  const { run, msg, error } = useFormRun(() => providers.refetch());
  if (!providers.data?.length) return null;
  const linked = providers.data.find((p) => p.name === params.get("linked"));
  return (
    <Section id="sign-in-providers" title={t("sso.title")} description={t("sso.about")}>
      <div className="stack">
        <ErrorBox error={error ?? params.get("link_error")} />
        {msg ? <div className="alert ok">{msg}</div> : linked?.linked_at && !error && <div className="alert ok">{t("sso.now_linked", { name: linked.display_name })}</div>}
        <Field label={t("fields.confirm_password")} hint={t("sso.password_hint")}>
          <PasswordInput autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />
        </Field>
        {providers.data.map((p) => (
          <div key={p.name} className="row wrap">
            <strong>{p.display_name}</strong>
            {p.linked_at ? (
              <StateBadge tone="ok" icon={Link2}>
                {t("sso.linked", { when: ago(p.linked_at) })}
              </StateBadge>
            ) : (
              <StateBadge tone="neutral" icon={Unlink}>
                {t("sso.not_linked")}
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
                  t("sso.unlinked", { name: p.display_name }),
                  {
                    title: t("sso.unlink_title", { name: p.display_name }),
                    action: t("sso.unlink_name", { name: p.display_name }),
                    danger: true,
                  },
                )}
              >
                {t("sso.unlink")}
              </button>
            ) : (
              <button
                className="btn"
                onClick={run(async () => {
                  const { url } = await api.post<S["LinkStart"]>(`/user/identities/${enc(p.name)}/link`, { password });
                  window.location.assign(url);
                }, "")}
              >
                {t("sso.link_name", { name: p.display_name })}
              </button>
            )}
          </div>
        ))}
      </div>
    </Section>
  );
}
