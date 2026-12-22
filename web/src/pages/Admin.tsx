import { AuditEvents } from "../components/AuditEvents";
import { useState, type FormEvent } from "react";
import { Route, Routes, useLocation } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, ApiError, enc, qs, timeAgo, type S } from "../api/client";
import { useLocalSignIn, useProviders } from "../prefetch";
import { useSession } from "../session";
import { AS_TYPED, Avatar, Badge, ErrorBox, Field, FilterTabs, ListHead, NotFound, PasswordInput, Q, SearchField, UserLink, useDebounced, StateBadge } from "../components/ui";
import { adminPage } from "./adminPages";
import { useTopOnSwitch } from "../shell/scroll";
import { usePageTitle } from "../shell/title";
import { Menu, type MenuItem } from "../components/controls";
import { MoreHorizontal, Ban, Plus, ShieldCheck } from "lucide-react";
import { FormActions, FormDialog, useJustAdded } from "../components/FormDialog";
import { useAct, useToast } from "../shell/toast";
import { useConfirm, usePrompt, type Ask } from "../shell/dialog";
import { AdminUserEmails } from "../components/UserEmails";
import { AdminUserSessions } from "../components/Sessions";
import { AdminBackups, AdminHealth, AdminJobs, AdminOverview, AdminProjects, AdminStorage } from "./AdminTools";
import { ADMIN_SETTINGS_PAGES, AiReviewAdmin, DependencyUpdatesAdmin, InstanceSettings, RunnersAdmin, SecurityScanningAdmin, SmartViewAdmin } from "./AdminSettings";
import { SecretStorageAdmin } from "./AdminSecretStorage";
import { RunnerPage } from "./RunnerPage";

export function Admin() {
  const { user } = useSession();
  const loc = useLocation();
  useTopOnSwitch(loc.pathname);
  const label = adminPage(loc.pathname)?.label;
  usePageTitle(!user?.is_admin ? null : label ? `${label} · Admin area` : "Admin area");
  if (!user?.is_admin) return <NotFound />;
  // a runner opened from the list: its own page, with its own head, in the area's frame
  if (/^\/admin\/runners\/\d+$/.test(loc.pathname))
    return (
      <Routes>
        <Route path="runners/:id" element={<RunnerPage />} />
      </Routes>
    );
  // the area's pages are in the sidebar (shell/Shell.tsx): here, which one this is
  return (
    <div className="page">
      {/* a page of settings has its own head, with its line and its sections' menu */}
      {!ADMIN_SETTINGS_PAGES.has(adminPage(loc.pathname)?.path ?? "") && <ListHead title={adminPage(loc.pathname)?.label ?? "Administration"} />}
      <Routes>
        <Route index element={<AdminOverview />} />
        <Route path="users" element={<Users />} />
        <Route path="storage" element={<AdminStorage />} />
        <Route path="projects" element={<AdminProjects />} />
        <Route path="backups" element={<AdminBackups />} />
        <Route path="jobs" element={<AdminJobs />} />
        <Route path="health" element={<AdminHealth />} />
        <Route path="runners" element={<RunnersAdmin />} />
        <Route path="settings" element={<InstanceSettings />} />
        <Route path="dependency-updates" element={<DependencyUpdatesAdmin />} />
        <Route path="security-scanning" element={<SecurityScanningAdmin />} />
        <Route path="ai-review" element={<AiReviewAdmin />} />
        <Route path="smart-view" element={<SmartViewAdmin />} />
        <Route path="secret-storage" element={<SecretStorageAdmin />} />
        <Route path="audit" element={<AdminAuditLog />} />
      </Routes>
    </div>
  );
}

function Users() {
  const qc = useQueryClient();
  const [search, setSearch] = useState("");
  const term = useDebounced(search, 250);
  const [filter, setFilter] = useState<UserFilter>("all");
  const list = useQuery({
    queryKey: ["admin-users", term, filter],
    queryFn: () => api.get<S["AdminUser"][]>(`/admin/users${qs({ search: term, filter, per_page: 100 })}`),
  });
  const toast = useToast();
  const confirm = useConfirm();
  const prompt = usePrompt();
  // what they wrote stays (without an author); personal projects are asked about
  const deleteUser = async (u: S["AdminUser"]) => {
    const typed = await prompt({
      title: `Delete ${u.username}'s account?`,
      body: (
        <>
          <p>Their merge requests, issues, comments and pipelines stay, without an author. Their memberships, keys, tokens, approvals and to-dos go.</p>
          <p>This cannot be undone.</p>
        </>
      ),
      action: "Delete account",
      danger: true,
      input: { label: "Type their username to confirm", match: u.username, mono: true },
    });
    if (typed !== u.username) return;
    const path = `/admin/users/${u.id}`;
    try {
      await api.del(path);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 409 && e.message.includes("personal projects"))) return toast.error(e);
      const also = await confirm({
        title: "Delete their personal projects too?",
        body: `${e.message}. Those projects (repositories, issues, merge requests, CI) are deleted with the account.`,
        action: "Delete projects and account",
        danger: true,
      });
      if (!also) return;
      try {
        await api.del(`${path}?delete_projects=true`);
      } catch (e2) {
        return toast.error(e2);
      }
    }
    toast.ok(`${u.username} deleted`);
    qc.invalidateQueries({ queryKey: ["admin-users"] });
  };
  const run = useAct(() => qc.invalidateQueries({ queryKey: ["admin-users"] }));
  const act = async (f: () => Promise<unknown>, done: string, ask?: Omit<Ask, "input">) => {
    if (ask && !(await confirm(ask))) return;
    await run(f, done);
  };
  const providers = useProviders();
  const { emailEnabled } = useSession();
  // for someone who cannot do it from their own settings: by who they are at the provider
  const linkProvider = async (u: S["AdminUser"], pr: S["Provider"]) => {
    const subject = await prompt({
      title: `Link ${u.username} to ${pr.display_name}`,
      body: "They can then sign in with it. Give who they are at the provider: the sub claim of its ID tokens.",
      action: "Link",
      input: { label: "Their identifier (sub)", mono: true },
    });
    if (!subject) return;
    await run(() => api.post(`/admin/users/${u.id}/identities`, { provider: pr.name, subject }), `${pr.display_name} linked`);
  };
  // confirmed at once: the administrator vouches for it (no link, so it works without email too)
  const changeEmail = async (u: S["AdminUser"]) => {
    const email = await prompt({
      title: `A new email address for ${u.username}`,
      body: "It is theirs at once, confirmed: enter it only if you know it is their address.",
      action: "Change address",
      input: { label: "Email address", type: "email", value: u.email },
    });
    if (!email || email === u.email) return;
    await run(() => api.put(`/admin/users/${u.id}`, { email }), "Email address changed");
  };
  const blank = { username: "", email: "", password: "", is_admin: false };
  const [form, setForm] = useState(blank);
  const localSignIn = useLocalSignIn();
  const [error, setError] = useState<unknown>(null);
  const [adding, setAdding] = useState(false);
  const fresh = useJustAdded();
  const close = () => {
    setAdding(false);
    setForm(blank);
    setError(null);
  };
  const create = useMutation({
    mutationFn: () => api.post("/admin/users", form),
    onSuccess: () => {
      fresh.mark(form.username.trim());
      close();
      qc.invalidateQueries({ queryKey: ["admin-users"] });
    },
    onError: setError,
  });
  return (
    <div className="stack">
      <FormDialog open={adding} onClose={close} title="Add a user">
        <form
          className="stack"
          onSubmit={(e: FormEvent) => {
            e.preventDefault();
            create.mutate();
          }}
        >
          <ErrorBox error={error} />
          <div className="grid2">
            <Field label="Username">
              <input value={form.username} {...AS_TYPED} onChange={(e) => setForm({ ...form, username: e.target.value })} />
            </Field>
            <Field label="Email">
              <input type="email" value={form.email} onChange={(e) => setForm({ ...form, email: e.target.value })} />
            </Field>
            {/* off: they sign in through a provider, an administrator links it */}
            {localSignIn && (
              <Field label="Initial password" hint="Leave empty for SSO-only accounts">
                <PasswordInput autoComplete="new-password" value={form.password} onChange={(e) => setForm({ ...form, password: e.target.value })} />
              </Field>
            )}
            <label className="check" style={{ alignSelf: "flex-end", paddingBottom: 8 }}>
              <input type="checkbox" checked={form.is_admin} onChange={(e) => setForm({ ...form, is_admin: e.target.checked })} />
              Administrator
            </label>
          </div>
          <FormActions label="Add user" disabled={!form.username.trim() || !form.email.trim()} busy={create.isPending} onCancel={close} />
        </form>
      </FormDialog>
      <div className="list-toolbar">
        <FilterTabs label="Show" value={filter} onChange={setFilter} options={USER_FILTERS} />
        <SearchField value={search} onChange={setSearch} placeholder="Name, username or email" />
        <button type="button" className="btn primary" onClick={() => setAdding(true)}>
          <Plus size={15} /> Add a user
        </button>
      </div>
      <Q q={list}>
        {(users) =>
          users.length === 0 ? (
            <p className="muted small">Nobody matches.</p>
          ) : (
            <div className="list">
              {users.map((u) => {
                const path = `/admin/users/${u.id}`;
                const human = u.user_type === "human";
                const items: MenuItem[] = human
                  ? [
                      { label: u.is_admin ? "Remove admin rights" : "Make administrator", onSelect: () => act(() => api.put(path, { is_admin: !u.is_admin }), u.is_admin ? "Admin rights removed" : "Now an administrator") },
                      { label: u.is_external ? "Make internal" : "Make external", disabled: u.is_admin && !u.is_external, onSelect: () => act(() => api.put(path, { is_external: !u.is_external }), u.is_external ? "Now internal" : "Now external") },
                      "separator",
                      {
                        label: "Sign out everywhere",
                        disabled: u.sessions === 0,
                        onSelect: () =>
                          act(() => api.post(`${path}/sign_out`), "Signed out everywhere", {
                            title: `End ${u.username}'s ${u.sessions === 1 ? "session" : `${u.sessions} sessions`}?`,
                            body: "They are signed out on every device and sign in again to go on.",
                            action: "Sign out everywhere",
                            danger: true,
                          }),
                      },
                      {
                        label: u.sessions ? `Sessions (${u.sessions})…` : "Sessions…",
                        disabled: u.sessions === 0,
                        onSelect: () => void confirm({ title: `${u.username}'s sessions`, body: <AdminUserSessions user={u} />, action: "Done" }),
                      },
                      {
                        label: "Revoke access tokens",
                        disabled: u.tokens === 0,
                        onSelect: () =>
                          act(() => api.post(`${path}/revoke_tokens`), "Tokens revoked", {
                            title: `Revoke ${u.username}'s ${u.tokens === 1 ? "personal access token" : `${u.tokens} personal access tokens`}?`,
                            body: "Tools using them stop working.",
                            action: "Revoke tokens",
                            danger: true,
                          }),
                      },
                      {
                        label: "Reset two-factor authentication",
                        disabled: !u.two_factor_enabled,
                        onSelect: () =>
                          act(() => api.post(`${path}/reset_two_factor`), "Two-factor authentication reset", {
                            title: `Turn off ${u.username}'s two-factor authentication?`,
                            body: "Do it only once you know it is them (a lost authenticator).",
                            action: "Turn it off",
                            danger: true,
                          }),
                      },
                      {
                        label: "Impersonate",
                        disabled: u.is_admin || u.state === "blocked",
                        onSelect: () =>
                          act(
                            async () => {
                              await api.post(`${path}/impersonate`);
                              window.location.assign("/");
                            },
                            `Signed in as ${u.username}`,
                            {
                              title: `Sign in as ${u.username}?`,
                              body: "For up to an hour. Your own session ends; everything you do is audited as yours.",
                              action: `Sign in as ${u.username}`,
                            },
                          ),
                      },
                      { label: "Change the email address…", onSelect: () => changeEmail(u) },
                      {
                        label: "Confirm the email address",
                        disabled: u.email_verified,
                        onSelect: () =>
                          act(() => api.post(`${path}/confirm_email`, { email: u.email }), "Email address confirmed", {
                            title: `Confirm ${u.email} without a link?`,
                            body: `Do it only if you know it is ${u.username}'s: a confirmed address is trusted for verified commits and code owners.`,
                            action: "Confirm address",
                          }),
                      },
                      { label: "Resend the confirmation email", disabled: u.email_verified || !emailEnabled, onSelect: () => act(() => api.post(`${path}/resend_confirmation`), "Confirmation email sent") },
                      {
                        label: u.other_emails ? `Other email addresses (${u.other_emails})…` : "Other email addresses…",
                        onSelect: () => void confirm({ title: `${u.username}'s other email addresses`, body: <AdminUserEmails user={u} />, action: "Done" }),
                      },
                      ...(providers.data ?? []).map(
                        (pr): MenuItem =>
                          u.providers.includes(pr.name)
                            ? {
                                label: `Unlink ${pr.display_name}`,
                                onSelect: () =>
                                  act(() => api.del(`${path}/identities/${enc(pr.name)}`), `${pr.display_name} unlinked`, {
                                    title: `Stop ${u.username} signing in with ${pr.display_name}?`,
                                    action: `Unlink ${pr.display_name}`,
                                    danger: true,
                                  }),
                              }
                            : { label: `Link ${pr.display_name}…`, onSelect: () => linkProvider(u, pr) },
                      ),
                      "separator",
                      { label: "Delete account…", danger: true, onSelect: () => deleteUser(u) },
                      {
                        label: u.state === "blocked" ? "Unblock" : "Block",
                        danger: u.state !== "blocked",
                        onSelect: () =>
                          act(
                            () => api.put(path, { state: u.state === "blocked" ? "active" : "blocked" }),
                            u.state === "blocked" ? "Unblocked" : "Blocked",
                            u.state === "blocked"
                              ? undefined
                              : { title: `Block ${u.username}?`, body: "They are signed out and cannot sign in, push or use tokens.", action: "Block", danger: true },
                          ),
                      },
                    ]
                  : [];
                return (
                  <div className={"item admin-user" + fresh.fresh(u.username)} key={u.id}>
                    <Avatar name={u.name || u.username} username={u.username} />
                    <div className="grow" style={{ minWidth: 0 }}>
                      <div className="row wrap" style={{ gap: 6 }}>
                        <UserLink username={u.username}>{u.name || u.username}</UserLink>
                        <span className="muted small">@{u.username}</span>
                        {u.is_admin && <Badge>admin</Badge>}
                        {u.is_external && <Badge>external</Badge>}
                        {u.state === "blocked" && (
                          <StateBadge tone="danger" icon={Ban}>
                            Blocked
                          </StateBadge>
                        )}
                        {!human && <Badge>{u.user_type.replace("_", " ")}</Badge>}
                        {human && u.two_factor_enabled && (
                          <StateBadge tone="ok" icon={ShieldCheck}>
                            2FA
                          </StateBadge>
                        )}
                        {u.providers.map((name) => (
                          <Badge key={name}>{providers.data?.find((pr) => pr.name === name)?.display_name ?? name}</Badge>
                        ))}
                      </div>
                      <div className="small muted ellipsis">
                        {u.email} {human && !u.email_verified && <span className="warn-text">· not confirmed</span>}
                        {u.other_emails_unconfirmed > 0 && (
                          <span className="warn-text">
                            {" "}
                            · {u.other_emails_unconfirmed} other address{u.other_emails_unconfirmed === 1 ? "" : "es"} to confirm
                          </span>
                        )}
                      </div>
                    </div>
                    <span className="small faint nowrap hide-narrow" title={u.last_sign_in_at ? new Date(u.last_sign_in_at).toLocaleString() : undefined}>
                      {u.last_sign_in_at ? `signed in ${timeAgo(u.last_sign_in_at)}` : human ? "never signed in" : `created ${timeAgo(u.created_at)}`}
                    </span>
                    <span className="small faint nowrap hide-narrow">
                      {u.sessions} session{u.sessions === 1 ? "" : "s"} · {u.tokens} token{u.tokens === 1 ? "" : "s"}
                    </span>
                    {items.length > 0 && (
                      <Menu
                        trigger={
                          <button className="icon-btn bordered" aria-label={`Actions for ${u.username}`} title="Actions">
                            <MoreHorizontal size={15} />
                          </button>
                        }
                        items={items}
                      />
                    )}
                  </div>
                );
              })}
            </div>
          )
        }
      </Q>
    </div>
  );
}

type UserFilter = "all" | "admins" | "blocked" | "external" | "unconfirmed" | "two_factor_off" | "bots";
const USER_FILTERS: { value: UserFilter; label: string }[] = [
  { value: "all", label: "People" },
  { value: "admins", label: "Admins" },
  { value: "blocked", label: "Blocked" },
  { value: "external", label: "External" },
  { value: "unconfirmed", label: "Unconfirmed" },
  { value: "two_factor_off", label: "Without 2FA" },
  { value: "bots", label: "Bots" },
];

function AdminAuditLog() {
  // the instance endpoint returns 200 events a call
  return <AuditEvents path="/admin/audit" perPage={200} target />;
}
