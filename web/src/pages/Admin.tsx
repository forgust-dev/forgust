import { AuditEvents } from "../components/AuditEvents";
import { useState, type FormEvent } from "react";
import { Route, Routes, useLocation } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { keepPreviousData, useMutation, useQuery, useQueryClient } from "../api/query";
import { api, ApiError, enc, qs, type S } from "../api/client";
import { ago, moment } from "../words";
import { useLocalSignIn, useProviders } from "../prefetch";
import { useSession } from "../session";
import { AS_TYPED, Avatar, Badge, ErrorBox, Field, FilterTabs, ListHead, NotFound, PasswordInput, Q, SearchField, UserLink, useDebounced, StateBadge, Empty } from "../components/ui";
import { ADMIN_FIRST, adminPage, adminTitle } from "./adminPages";
import { SideVersion } from "../shell/menu";
import { adminItems } from "../shell/navItems";
import { MenuPage, useMenuPage } from "../shell/Phone";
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
import { AdminActions } from "./AdminActions";
import { SecretStorageAdmin } from "./AdminSecretStorage";
import { RunnerPage } from "./RunnerPage";

export function Admin() {
  const { t } = useTranslation("nav"); // adminTitle too, again as the language changes
  const { user } = useSession();
  const loc = useLocation();
  // on a phone, what opens on the overview elsewhere is the list of the area's pages
  const all = useMenuPage(loc.pathname.replace(/^\/admin\/?/, ""), `/admin/${ADMIN_FIRST}`) && !!user?.is_admin;
  usePageTitle(user?.is_admin && !all ? adminTitle(loc.pathname) : null);
  if (!user?.is_admin) return <NotFound />;
  if (all)
    return (
      <div className="page">
        <MenuPage title={t("menu.admin_area")} pages={adminItems()} />
        <SideVersion />
      </div>
    );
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
      {!ADMIN_SETTINGS_PAGES.has(adminPage(loc.pathname)?.path ?? "") && <ListHead title={adminTitle(loc.pathname)} />}
      <Routes>
        {["", ADMIN_FIRST].map((path) => (
          <Route key={path} path={path} element={<AdminOverview />} />
        ))}
        <Route path="users" element={<Users />} />
        <Route path="storage" element={<AdminStorage />} />
        <Route path="projects" element={<AdminProjects />} />
        <Route path="backups" element={<AdminBackups />} />
        <Route path="jobs" element={<AdminJobs />} />
        <Route path="health" element={<AdminHealth />} />
        <Route path="runners" element={<RunnersAdmin />} />
        <Route path="actions" element={<AdminActions />} />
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
  const { t } = useTranslation(["admin", "common"]);
  const qc = useQueryClient();
  const [search, setSearch] = useState("");
  const term = useDebounced(search, 250);
  const [filter, setFilter] = useState<UserFilter>("all");
  const list = useQuery({
    queryKey: ["admin-users", term, filter],
    queryFn: () => api.get<S["AdminUser"][]>(`/admin/users${qs({ search: term, filter, per_page: 100 })}`),
    placeholderData: keepPreviousData,
  });
  const toast = useToast();
  const confirm = useConfirm();
  const prompt = usePrompt();
  // what they wrote stays (without an author); personal projects are asked about
  const deleteUser = async (u: S["AdminUser"]) => {
    const typed = await prompt({
      title: t("users.delete_title", { name: u.username }),
      body: (
        <>
          <p>{t("users.delete_body")}</p>
          <p>{t("users.no_undo")}</p>
        </>
      ),
      action: t("users.delete_action"),
      danger: true,
      input: { label: t("users.delete_match"), match: u.username, mono: true },
    });
    if (typed !== u.username) return;
    const path = `/admin/users/${u.id}`;
    try {
      await api.del(path);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 409 && e.message.includes("personal projects"))) return toast.error(e);
      const also = await confirm({
        title: t("users.delete_projects_title"),
        body: t("users.delete_projects_body", { reason: e.message }),
        action: t("users.delete_projects_action"),
        danger: true,
      });
      if (!also) return;
      try {
        await api.del(`${path}?delete_projects=true`);
      } catch (e2) {
        return toast.error(e2);
      }
    }
    toast.ok(t("users.deleted", { name: u.username }));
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
      title: t("users.link_title", { name: u.username, provider: pr.display_name }),
      body: t("users.link_body"),
      action: t("users.link_action"),
      input: { label: t("users.link_subject"), mono: true },
    });
    if (!subject) return;
    await run(() => api.post(`/admin/users/${u.id}/identities`, { provider: pr.name, subject }), t("users.linked", { provider: pr.display_name }));
  };
  // confirmed at once: the administrator vouches for it (no link, so it works without email too)
  const changeEmail = async (u: S["AdminUser"]) => {
    const email = await prompt({
      title: t("users.email_title", { name: u.username }),
      body: t("users.email_body"),
      action: t("users.email_action"),
      input: { label: t("users.email_address"), type: "email", value: u.email },
    });
    if (!email || email === u.email) return;
    await run(() => api.put(`/admin/users/${u.id}`, { email }), t("users.email_changed"));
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
      <FormDialog open={adding} onClose={close} title={t("users.add_title")}>
        <form
          className="stack"
          onSubmit={(e: FormEvent) => {
            e.preventDefault();
            create.mutate();
          }}
        >
          <ErrorBox error={error} />
          <div className="grid2">
            <Field label={t("words.username")}>
              <input value={form.username} {...AS_TYPED} onChange={(e) => setForm({ ...form, username: e.target.value })} />
            </Field>
            <Field label={t("users.email")}>
              <input type="email" value={form.email} onChange={(e) => setForm({ ...form, email: e.target.value })} />
            </Field>
            {/* off: they sign in through a provider, an administrator links it */}
            {localSignIn && (
              <Field label={t("users.initial_password")} hint={t("users.initial_password_hint")}>
                <PasswordInput autoComplete="new-password" value={form.password} onChange={(e) => setForm({ ...form, password: e.target.value })} />
              </Field>
            )}
            <label className="check" style={{ alignSelf: "flex-end", paddingBottom: 8 }}>
              <input type="checkbox" checked={form.is_admin} onChange={(e) => setForm({ ...form, is_admin: e.target.checked })} />
              {t("users.administrator")}
            </label>
          </div>
          <FormActions label={t("users.add")} disabled={!form.username.trim() || !form.email.trim()} busy={create.isPending} onCancel={close} />
        </form>
      </FormDialog>
      <div className="list-toolbar">
        <FilterTabs label={t("common:activity.show")} value={filter} onChange={setFilter} options={USER_FILTERS.map((value) => ({ value, label: t(`users.filter.${value}`) }))} />
        <div className="toolbar-end">
          <SearchField value={search} onChange={setSearch} placeholder={t("users.search")} />
          <button type="button" className="btn primary" onClick={() => setAdding(true)}>
            <Plus size={14} /> {t("users.add_title")}
          </button>
        </div>
      </div>
      <Q q={list}>
        {(users) =>
          users.length === 0 ? (
            <Empty>{t("common:people.nobody")}</Empty>
          ) : (
            <div className="list">
              {users.map((u) => {
                const path = `/admin/users/${u.id}`;
                const human = u.user_type === "human";
                const items: MenuItem[] = human
                  ? [
                      { label: u.is_admin ? t("users.remove_admin") : t("users.make_admin"), onSelect: () => act(() => api.put(path, { is_admin: !u.is_admin }), u.is_admin ? t("users.admin_removed") : t("users.admin_made")) },
                      { label: u.is_external ? t("users.make_internal") : t("users.make_external"), disabled: u.is_admin && !u.is_external, onSelect: () => act(() => api.put(path, { is_external: !u.is_external }), u.is_external ? t("users.now_internal") : t("users.now_external")) },
                      "separator",
                      {
                        label: t("users.sign_out"),
                        disabled: u.sessions === 0,
                        onSelect: () =>
                          act(() => api.post(`${path}/sign_out`), t("users.signed_out"), {
                            title: t("users.sign_out_title", { name: u.username, count: u.sessions }),
                            body: t("users.sign_out_body"),
                            action: t("users.sign_out"),
                            danger: true,
                          }),
                      },
                      {
                        label: u.sessions ? t("users.sessions_menu_n", { n: u.sessions }) : t("users.sessions_menu"),
                        disabled: u.sessions === 0,
                        onSelect: () => void confirm({ title: t("users.sessions_title", { name: u.username }), body: <AdminUserSessions user={u} />, action: t("users.done") }),
                      },
                      {
                        label: t("users.revoke"),
                        disabled: u.tokens === 0,
                        onSelect: () =>
                          act(() => api.post(`${path}/revoke_tokens`), t("users.revoked"), {
                            title: t("users.revoke_title", { name: u.username, count: u.tokens }),
                            body: t("users.revoke_body"),
                            action: t("users.revoke_action"),
                            danger: true,
                          }),
                      },
                      {
                        label: t("users.reset_2fa"),
                        disabled: !u.two_factor_enabled,
                        onSelect: () =>
                          act(() => api.post(`${path}/reset_two_factor`), t("users.reset_2fa_done"), {
                            title: t("users.reset_2fa_title", { name: u.username }),
                            body: t("users.reset_2fa_body"),
                            action: t("users.reset_2fa_action"),
                            danger: true,
                          }),
                      },
                      {
                        label: t("users.impersonate"),
                        disabled: u.is_admin || u.state === "blocked",
                        onSelect: () =>
                          act(
                            async () => {
                              await api.post(`${path}/impersonate`);
                              window.location.assign("/");
                            },
                            t("users.impersonated", { name: u.username }),
                            {
                              title: t("users.impersonate_title", { name: u.username }),
                              body: t("users.impersonate_body"),
                              action: t("users.impersonate_as", { name: u.username }),
                            },
                          ),
                      },
                      { label: t("users.email_menu"), onSelect: () => changeEmail(u) },
                      {
                        label: t("users.confirm_email"),
                        disabled: u.email_verified,
                        onSelect: () =>
                          act(() => api.post(`${path}/confirm_email`, { email: u.email }), t("users.email_confirmed"), {
                            title: t("users.confirm_email_title", { email: u.email }),
                            body: t("users.confirm_email_body", { name: u.username }),
                            action: t("users.confirm_email_action"),
                          }),
                      },
                      { label: t("users.resend"), disabled: u.email_verified || !emailEnabled, onSelect: () => act(() => api.post(`${path}/resend_confirmation`), t("users.resent")) },
                      {
                        label: u.other_emails ? t("users.other_emails_menu_n", { n: u.other_emails }) : t("users.other_emails_menu"),
                        onSelect: () => void confirm({ title: t("users.other_emails_title", { name: u.username }), body: <AdminUserEmails user={u} />, action: t("users.done") }),
                      },
                      ...(providers.data ?? []).map(
                        (pr): MenuItem =>
                          u.providers.includes(pr.name)
                            ? {
                                label: t("users.unlink", { provider: pr.display_name }),
                                onSelect: () =>
                                  act(() => api.del(`${path}/identities/${enc(pr.name)}`), t("users.unlinked", { provider: pr.display_name }), {
                                    title: t("users.unlink_title", { name: u.username, provider: pr.display_name }),
                                    action: t("users.unlink", { provider: pr.display_name }),
                                    danger: true,
                                  }),
                              }
                            : { label: t("users.link_menu", { provider: pr.display_name }), onSelect: () => linkProvider(u, pr) },
                      ),
                      "separator",
                      { label: t("users.delete_menu"), danger: true, onSelect: () => deleteUser(u) },
                      {
                        label: u.state === "blocked" ? t("users.unblock") : t("users.block"),
                        danger: u.state !== "blocked",
                        onSelect: () =>
                          act(
                            () => api.put(path, { state: u.state === "blocked" ? "active" : "blocked" }),
                            u.state === "blocked" ? t("users.unblocked") : t("users.blocked"),
                            u.state === "blocked"
                              ? undefined
                              : { title: t("users.block_title", { name: u.username }), body: t("users.block_body"), action: t("users.block"), danger: true },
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
                        {u.is_admin && <Badge>{t("users.is_admin")}</Badge>}
                        {u.is_external && <Badge>{t("users.is_external")}</Badge>}
                        {u.state === "blocked" && (
                          <StateBadge tone="danger" icon={Ban}>
                            {t("users.blocked")}
                          </StateBadge>
                        )}
                        {!human && <Badge>{t(`users.type.${u.user_type as "project_bot"}`, { defaultValue: u.user_type.replace("_", " ") })}</Badge>}
                        {human && u.two_factor_enabled && (
                          <StateBadge tone="ok" icon={ShieldCheck}>
                            {t("users.has_2fa")}
                          </StateBadge>
                        )}
                        {u.providers.map((name) => (
                          <Badge key={name}>{providers.data?.find((pr) => pr.name === name)?.display_name ?? name}</Badge>
                        ))}
                      </div>
                      <div className="small muted ellipsis">
                        {u.email} {human && !u.email_verified && <span className="warn-text">· {t("users.not_confirmed")}</span>}
                        {u.other_emails_unconfirmed > 0 && (
                          <span className="warn-text">
                            {" "}
                            · {t("users.to_confirm", { count: u.other_emails_unconfirmed })}
                          </span>
                        )}
                      </div>
                    </div>
                    <span className="small faint nowrap hide-narrow" title={u.last_sign_in_at ? moment(u.last_sign_in_at) : undefined}>
                      {u.last_sign_in_at ? t("users.signed_in", { when: ago(u.last_sign_in_at) }) : human ? t("users.never") : t("users.created", { when: ago(u.created_at) })}
                    </span>
                    <span className="small faint nowrap hide-narrow">
                      {t("users.sessions", { count: u.sessions })} · {t("users.tokens", { count: u.tokens })}
                    </span>
                    {items.length > 0 && (
                      <Menu
                        trigger={
                          <button className="icon-btn bordered" aria-label={t("common:select.actions_for", { name: u.username })} title={t("common:select.actions")}>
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
const USER_FILTERS: UserFilter[] = ["all", "admins", "blocked", "external", "unconfirmed", "two_factor_off", "bots"];

function AdminAuditLog() {
  // the instance endpoint returns 200 events a call
  return <AuditEvents path="/admin/audit" perPage={200} target />;
}
