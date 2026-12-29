import { startTransition, useEffect, useState, type FormEvent, type ReactNode } from "react";
import { Link, Navigate, useNavigate, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { api, ApiError, type S } from "../api/client";
import { cancelled, getCredential, webauthnSupported } from "../api/webauthn";
import { useLocalSignIn, useProviders, useSetup } from "../prefetch";
import { useSession } from "../session";
import { AS_TYPED, ErrorBox, Field, PasswordInput } from "../components/ui";
import { Logo } from "../components/Logo";
import { LanguageButton, ThemeButton } from "../shell/Shell";
import { usePageTitle } from "../shell/title";
import { useToast } from "../shell/toast";

/** `?next=` only ever leads to a path on this site (no `//host`, no `/\host`). */
export function safeNext(next: string | null): string {
  if (!next || !next.startsWith("/") || next.startsWith("//") || next.includes("\\") || /[\u0000-\u001f]/.test(next)) return "/";
  return next;
}

/** Lets someone in: their session and the page it opens come in one change. One after the other,
 *  the app's frame showed first, around what was left of this page. */
function useEnter() {
  const { setSession } = useSession();
  const nav = useNavigate();
  return (session: S["SessionInfo"] | null | undefined, to: string) =>
    startTransition(() => {
      if (session) setSession(session);
      nav(to, { replace: true });
    });
}

/** The frame of the pages that let someone in: the mark, a title and the form
 *  on a card, over paper that glows like a forge. Signed in (a confirmation
 *  link), it is the plain card. `tab`: the page's name in the browser's tab, when its
 *  title already says "Forgust". `long`: a form longer than the others, which takes less
 *  room in a low window to show whole. */
function AuthLayout({ title, tab, lede, long, children }: { title: string; tab?: string; lede?: ReactNode; long?: boolean; children: ReactNode }) {
  const { user } = useSession();
  const version = useSetup().data?.version;
  usePageTitle(tab ?? title);
  if (user) {
    return (
      <div className="page narrow auth-page">
        <Logo size={36} className="auth-logo" />
        <h1>{title}</h1>
        {children}
      </div>
    );
  }
  return (
    <div className={`auth${long ? " long" : ""}`}>
      <div className="auth-glow" aria-hidden="true" />
      <div className="auth-top">
        <LanguageButton />
        <ThemeButton />
      </div>
      <div className="auth-center">
        <div className="auth-head">
          <Link to="/" className="auth-tile" aria-label="Forgust">
            <Logo size={44} />
          </Link>
          <h1>{title}</h1>
          {lede && <p className="auth-lede">{lede}</p>}
        </div>
        <div className="auth-card">{children}</div>
        <p className="auth-foot">
          {window.location.host} · Forgust{version && ` ${version}`}
        </p>
      </div>
    </div>
  );
}

/** Sign in through each provider (the browser goes to it). */
function ProviderLinks({ providers, primary }: { providers: S["Provider"][]; primary?: boolean }) {
  const { t } = useTranslation("auth");
  return providers.map((p) => (
    <a key={p.name} className={`btn auth-submit${primary ? " primary" : ""}`} href={`/api/v1/auth/oidc/${p.name}/start`}>
      {t("continue_with", { provider: p.display_name })}
    </a>
  ));
}

export function Login() {
  const { t, i18n } = useTranslation("auth");
  const enter = useEnter();
  const [params] = useSearchParams();
  const next = safeNext(params.get("next"));
  const [login, setLogin] = useState("");
  const [password, setPassword] = useState("");
  // single sign-on of an account with 2FA comes back here for the code
  const [challenge, setChallenge] = useState<string | null>(() => {
    const m = /^#totp=([A-Za-z0-9_-]+)$/.exec(window.location.hash);
    if (m) history.replaceState(null, "", window.location.pathname + window.location.search);
    return m ? m[1] : null;
  });
  // what can finish it: the app, a security key, a recovery code
  const [factors, setFactors] = useState<S["SecondFactors"] | null>(null);
  const [code, setCode] = useState("");
  // a lost authenticator: one of the recovery codes instead
  const [recovery, setRecovery] = useState(false);
  const [error, setError] = useState<unknown>(params.get("error"));
  const [busy, setBusy] = useState(false);
  const providers = useProviders();
  const setup = useSetup();
  // off: the providers alone (a second factor still asked after them); the ways in show
  // once the server says
  const local = useLocalSignIn();
  const known = local !== undefined;
  const passkeys = local && !!setup.data?.webauthn && webauthnSupported();

  // back to the password: another account, or a challenge that expired
  const restart = (why: string | null = null) => {
    setChallenge(null);
    setFactors(null);
    setRecovery(false);
    setCode("");
    setError(why);
  };
  // too slow, or used up: the code is not the problem, the password is asked again
  const expired = (err: unknown) => err instanceof ApiError && err.code === "challenge_expired";
  const EXPIRED = local ? t("login.expired_password") : t("login.expired");

  useEffect(() => {
    if (!challenge) return;
    api.post<S["SecondFactors"]>("/auth/login/second_factor", { challenge }).then(setFactors, (err) => (expired(err) ? restart(EXPIRED) : setError(err)));
  }, [challenge]);

  /** Whether they are in, and this page about to go. */
  const finish = (r: S["LoginResponse"]) => {
    if (r.two_factor_required) {
      setChallenge(r.challenge ?? null);
      return false;
    }
    if (r.session) enter(r.session, next);
    return !!r.session;
  };

  // `rejected`: what to say when the server answers its generic 401
  const attempt = async (f: () => Promise<S["LoginResponse"]>, rejected?: string) => {
    setBusy(true);
    setError(null);
    try {
      // in: the form stays as it is until the page it opens is there
      if (finish(await f())) return;
    } catch (err) {
      if (cancelled(err)) return setBusy(false);
      if (expired(err)) restart(EXPIRED);
      else if (rejected && err instanceof ApiError && err.status === 401) setError(rejected);
      else setError(err);
    }
    setBusy(false);
  };

  const submit = (e: FormEvent) => {
    e.preventDefault();
    attempt(() =>
      challenge
        ? api.post<S["LoginResponse"]>(recovery ? "/auth/login/recovery" : "/auth/login/totp", { challenge, code })
        : api.post<S["LoginResponse"]>("/auth/login", { login, password }),
      !challenge
        ? t("login.wrong_password")
        : recovery
          ? t("two_factor.wrong_recovery_code")
          : t("two_factor.wrong_code"),
    );
  };

  const securityKey = () =>
    attempt(async () => {
      // each try asks a fresh question (it replaces the last one)
      const { options } = await api.post<S["WebauthnChallenge"]>("/auth/login/webauthn/start", { challenge });
      const credential = await getCredential(options);
      return api.post<S["LoginResponse"]>("/auth/login/webauthn", { challenge, credential });
    });

  const passkey = () =>
    attempt(async () => {
      const start = await api.post<S["PasskeyStart"]>("/auth/passkey/start");
      const credential = await getCredential(start.options);
      return api.post<S["LoginResponse"]>("/auth/passkey/finish", { ceremony: start.ceremony, credential });
    });

  if (setup.data?.needs_setup) {
    // a provider whose administrators' groups make the first administrator
    const firstAdmins = setup.data.first_admin_providers;
    return (
      <AuthLayout title={t("welcome.title")} tab={t("welcome.tab")} lede={t("welcome.lede")}>
        <div className="stack">
          {/* a first administrator's sign-in through a provider that did not work out */}
          <ErrorBox error={error} />
          <ProviderLinks providers={firstAdmins} primary />
          {firstAdmins.length > 0 && (
            <p className="muted small">
              {t("welcome.first_admin", {
                providers: new Intl.ListFormat(i18n.language, { type: "disjunction" }).format(firstAdmins.map((p) => p.display_name)),
              })}
            </p>
          )}
          <p className="muted">
            <Trans t={t} i18nKey={firstAdmins.length > 0 ? "welcome.or_setup_link" : "welcome.setup_link"} components={{ code: <code /> }} />
          </p>
        </div>
      </AuthLayout>
    );
  }

  const withKey = !!factors?.security_key && webauthnSupported();
  // the code field: the app's, or a recovery code; not when a key is all there is
  const codeField = recovery || !factors || factors.totp;

  return (
    <AuthLayout
      title={challenge ? t("two_factor.title") : t("login.title")}
      tab={challenge ? undefined : t("sign_in")}
      lede={
        !challenge
          ? undefined
          : recovery
            ? t("two_factor.lede_recovery")
            : withKey && factors?.totp
              ? t("two_factor.lede_key_or_app")
              : withKey
                ? t("two_factor.lede_key")
                : t("two_factor.lede_app")
      }
    >
      <form className="stack auth-stack" onSubmit={submit}>
        <ErrorBox error={error} />
        {challenge ? (
          <>
            {withKey && !recovery && (
              <button type="button" className={`btn auth-submit${factors?.totp ? "" : " primary"}`} aria-busy={busy} disabled={busy} onClick={securityKey}>
                {t("two_factor.use_key")}
              </button>
            )}
            {codeField && (
              <Field
                label={recovery ? t("two_factor.recovery_code") : t("two_factor.code")}
                hint={recovery ? t("two_factor.recovery_code_hint") : t("two_factor.code_hint")}
              >
                <input
                  key={String(recovery)}
                  autoFocus
                  className={recovery ? undefined : "auth-code"}
                  inputMode={recovery ? undefined : "numeric"}
                  autoComplete={recovery ? "off" : "one-time-code"}
                  {...AS_TYPED}
                  value={code}
                  onChange={(e) => setCode(e.target.value)}
                />
              </Field>
            )}
            {(recovery || factors?.recovery_code) && (
              <button
                type="button"
                className="auth-back"
                onClick={() => {
                  setRecovery(!recovery);
                  setCode("");
                  setError(null);
                }}
              >
                {recovery ? t("two_factor.back") : withKey && !factors?.totp ? t("two_factor.lost_key") : t("two_factor.lost_app")}
              </button>
            )}
          </>
        ) : !known ? null : !local ? (
          // the providers alone: their buttons below; none configured, a way back
          !providers.data?.length &&
          providers.isSuccess && (
            <p className="muted">
              <Trans t={t} i18nKey="login.no_provider" components={{ code: <code /> }} />
            </p>
          )
        ) : (
          <>
            <Field label={t("fields.login")}>
              <input autoFocus id="username" name="username" autoComplete="username" {...AS_TYPED} value={login} onChange={(e) => setLogin(e.target.value)} />
            </Field>
            <div className="auth-pw">
              <Field label={t("fields.password")}>
                <PasswordInput id="current-password" name="password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />
              </Field>
              <Link className="auth-forgot" to={`/forgot-password${login ? `?login=${encodeURIComponent(login)}` : ""}`}>
                {t("login.forgot")}
              </Link>
            </div>
          </>
        )}
        {(challenge ? codeField : known && local) && (
          <button className="btn primary auth-submit" aria-busy={busy} disabled={busy}>
            {challenge ? t("two_factor.verify") : t("sign_in")}
          </button>
        )}
        {challenge && (
          <button type="button" className="auth-back" onClick={() => restart()}>
            {t("two_factor.other_account")}
          </button>
        )}
        {!challenge && known && (passkeys || !!providers.data?.length) && (
          <>
            {local && (
              <div className="auth-or">
                <span>{t("login.or")}</span>
              </div>
            )}
            {passkeys && (
              <button type="button" className="btn auth-submit" disabled={busy} onClick={passkey}>
                {t("login.passkey")}
              </button>
            )}
            <ProviderLinks providers={providers.data ?? []} primary={!local} />
          </>
        )}
      </form>
      {!challenge && setup.data?.signup && (
        <p className="auth-switch">
          <Trans t={t} i18nKey="login.sign_up" components={{ a: <Link to="/users/sign_up" /> }} />
        </p>
      )}
    </AuthLayout>
  );
}

/** Create an account, where anyone may (sign-up open: `signup` of `/setup`); at GitLab's
 *  address. A confirmation link goes to the address when the instance sends email. */
export function SignUp() {
  const { t } = useTranslation("auth");
  const { user } = useSession();
  const enter = useEnter();
  const toast = useToast();
  const setup = useSetup();
  const [form, setForm] = useState({ username: "", name: "", email: "", password: "" });
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  if (user) return <Navigate to="/" replace />;
  const set = (k: keyof typeof form) => (e: React.ChangeEvent<HTMLInputElement>) => setForm({ ...form, [k]: e.target.value });
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const r = await api.post<S["LoginResponse"]>("/auth/register", form);
      if (setup.data?.email_enabled) toast.ok(t("sign_up.link_sent", { email: form.email }));
      enter(r.session, "/");
    } catch (err) {
      setError(err);
      setBusy(false);
    }
  };
  return (
    <AuthLayout title={t("sign_up.title")} tab={t("sign_up.tab")} long={setup.data?.signup !== false}>
      {setup.data && !setup.data.signup ? (
        <div className="stack">
          <p>{t("sign_up.closed")}</p>
          <Link to="/login">{t("back_to_sign_in")}</Link>
        </div>
      ) : (
        <form className="stack auth-stack" onSubmit={submit}>
          <ErrorBox error={error} />
          <Field label={t("fields.username")} hint={t("sign_up.username_hint")}>
            <input autoFocus id="username" name="username" autoComplete="username" {...AS_TYPED} value={form.username} onChange={set("username")} />
          </Field>
          <Field label={t("fields.name")}>
            <input id="name" name="name" autoComplete="name" value={form.name} onChange={set("name")} />
          </Field>
          <Field label={t("fields.email")}>
            <input type="email" id="email" name="email" autoComplete="email" {...AS_TYPED} value={form.email} onChange={set("email")} />
          </Field>
          <Field label={t("fields.password")} hint={t("fields.password_hint")}>
            <PasswordInput id="new-password" name="password" autoComplete="new-password" value={form.password} onChange={set("password")} />
          </Field>
          <button className="btn primary auth-submit" aria-busy={busy} disabled={busy || !setup.data || !form.username.trim() || !form.email.trim() || !form.password}>
            {t("sign_up.submit")}
          </button>
        </form>
      )}
      {setup.data?.signup && (
        <p className="auth-switch">
          <Trans t={t} i18nKey="sign_up.have_account" components={{ a: <Link to="/login" /> }} />
        </p>
      )}
    </AuthLayout>
  );
}

export function Setup() {
  const { t } = useTranslation("auth");
  const enter = useEnter();
  const [params] = useSearchParams();
  const [form, setForm] = useState({ token: params.get("token") ?? "", username: "", email: "", password: "" });
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const providers = useProviders();
  // the first administrator through a provider: its account, no password
  const through = async (name: string) => {
    setBusy(true);
    setError(null);
    try {
      const { url } = await api.post<S["LinkStart"]>(`/setup/oidc/${name}`, { token: form.token });
      window.location.assign(url);
    } catch (err) {
      setError(err);
      setBusy(false);
    }
  };
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    try {
      const r = await api.post<S["LoginResponse"]>("/setup", form);
      enter(r.session, "/");
    } catch (err) {
      setError(err);
    }
  };
  const set = (k: keyof typeof form) => (e: React.ChangeEvent<HTMLInputElement>) => setForm({ ...form, [k]: e.target.value });
  return (
    <AuthLayout title={t("setup.title")} lede={t("setup.lede")} long>
      <form className="stack auth-stack" onSubmit={submit}>
        <ErrorBox error={error} />
        <Field label={t("setup.token")} hint={t("setup.token_hint")}>
          <input autoComplete="off" {...AS_TYPED} value={form.token} onChange={set("token")} />
        </Field>
        <Field label={t("fields.username")}>
          <input id="username" name="username" autoComplete="username" {...AS_TYPED} value={form.username} onChange={set("username")} />
        </Field>
        <Field label={t("fields.email")}>
          <input type="email" id="email" name="email" autoComplete="email" value={form.email} onChange={set("email")} />
        </Field>
        <Field label={t("fields.password")} hint={t("fields.password_hint")}>
          <PasswordInput id="new-password" name="password" autoComplete="new-password" value={form.password} onChange={set("password")} />
        </Field>
        <button className="btn primary auth-submit" disabled={busy}>
          {t("setup.submit")}
        </button>
        {!!providers.data?.length && (
          <>
            <div className="auth-or">
              <span>{t("setup.or_no_password")}</span>
            </div>
            {providers.data.map((p) => (
              <button key={p.name} type="button" className="btn auth-submit" aria-busy={busy} disabled={busy || !form.token} onClick={() => through(p.name)}>
                {t("continue_with", { provider: p.display_name })}
              </button>
            ))}
          </>
        )}
      </form>
    </AuthLayout>
  );
}

/** Ask for a reset link (the answer is the same whether the account exists). */
export function ForgotPassword() {
  const { t } = useTranslation("auth");
  const [params] = useSearchParams();
  const [login, setLogin] = useState(params.get("login") ?? "");
  const [sent, setSent] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const setup = useSetup();
  return (
    <AuthLayout title={t("forgot.title")}>
      {setup.data?.email_enabled === false ? (
        <div className="stack">
          <p>{t("forgot.no_email")}</p>
          <Link to="/login">{t("back_to_sign_in")}</Link>
        </div>
      ) : sent ? (
        <div className="stack">
          <p>{t("forgot.sent", { login })}</p>
          <Link to="/login">{t("back_to_sign_in")}</Link>
        </div>
      ) : (
        <form
          className="stack auth-stack"
          onSubmit={async (e) => {
            e.preventDefault();
            setBusy(true);
            setError(null);
            try {
              await api.post("/auth/password/forgot", { login });
              setSent(true);
            } catch (err) {
              setError(err);
            } finally {
              setBusy(false);
            }
          }}
        >
          <ErrorBox error={error} />
          <p className="muted">{t("forgot.intro")}</p>
          <Field label={t("fields.login")}>
            <input autoFocus autoComplete="username" {...AS_TYPED} value={login} onChange={(e) => setLogin(e.target.value)} />
          </Field>
          <button className="btn primary auth-submit" aria-busy={busy} disabled={busy || !login.trim() || !setup.data}>
            {t("forgot.submit")}
          </button>
          <Link className="small" to="/login">
            {t("back_to_sign_in")}
          </Link>
        </form>
      )}
    </AuthLayout>
  );
}

/** The emailed reset link: choose a new password. */
export function ResetPassword() {
  const { t } = useTranslation("auth");
  const [params] = useSearchParams();
  const token = params.get("token") ?? "";
  const [password, setPassword] = useState("");
  const [done, setDone] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  return (
    <AuthLayout title={t("reset.title")}>
      {done ? (
        <div className="stack">
          <p>{t("reset.done")}</p>
          <Link className="btn primary" to="/login">
            {t("sign_in")}
          </Link>
        </div>
      ) : (
        <form
          className="stack auth-stack"
          onSubmit={async (e) => {
            e.preventDefault();
            setBusy(true);
            setError(null);
            try {
              await api.post("/auth/password/reset", { token, password });
              setDone(true);
            } catch (err) {
              setError(err);
            } finally {
              setBusy(false);
            }
          }}
        >
          <ErrorBox error={error} />
          {!token && <p className="muted">{t("needs_email_link")}</p>}
          <Field label={t("reset.new_password")} hint={t("fields.password_hint")}>
            <PasswordInput autoFocus id="new-password" name="password" autoComplete="new-password" value={password} onChange={(e) => setPassword(e.target.value)} />
          </Field>
          {/* typed once: its Show button lets it be checked (a second field only makes it longer) */}
          <button className="btn primary auth-submit" aria-busy={busy} disabled={busy || !token || password.length < 8}>
            {t("reset.submit")}
          </button>
        </form>
      )}
    </AuthLayout>
  );
}

/** The emailed confirmation link: confirmed by the signed-in account it belongs to, once it says
 *  so (any page can lead here, with a link to someone else's address). Signed out, the page asks
 *  to sign in first. */
export function VerifyEmail() {
  const { t } = useTranslation("auth");
  const [params] = useSearchParams();
  const token = params.get("token") ?? "";
  const { user, loading, refresh } = useSession();
  const [state, setState] = useState<{ ok?: string; error?: unknown }>({});
  const [busy, setBusy] = useState(false);
  const confirm = () => {
    setBusy(true);
    api
      .post<{ email: string }>("/auth/email/confirm", { token })
      .then((r) => {
        setState({ ok: r.email });
        void refresh(); // the banner goes, the profile shows the new address
      })
      .catch((error) => setState({ error }))
      .finally(() => setBusy(false));
  };
  const back = `/login?next=${encodeURIComponent(`/verify-email?token=${token}`)}`;
  return (
    <AuthLayout title={t("verify.title")}>
      {!token ? (
        <p className="muted">{t("needs_email_link")}</p>
      ) : !loading && !user ? (
        <div className="stack">
          <p>{t("verify.signed_out")}</p>
          <Link className="btn primary" to={back}>
            {t("verify.sign_in")}
          </Link>
        </div>
      ) : state.ok ? (
        <div className="stack">
          <p>
            <Trans t={t} i18nKey="verify.done" values={{ email: state.ok }} components={{ strong: <strong /> }} />
          </p>
          <Link className="btn primary" to={user ? "/" : "/login"}>
            {user ? t("verify.continue") : t("sign_in")}
          </Link>
        </div>
      ) : state.error ? (
        <div className="stack">
          <ErrorBox error={state.error} />
          <Link to={user ? "/profile/profile" : "/login"}>{user ? t("verify.new_link") : t("sign_in")}</Link>
        </div>
      ) : user ? (
        <div className="stack">
          <p>
            <Trans t={t} i18nKey="verify.ask" values={{ user: user.username }} components={{ strong: <strong /> }} />
          </p>
          <button className="btn primary" aria-busy={busy} disabled={busy} onClick={confirm}>
            {t("verify.confirm")}
          </button>
        </div>
      ) : null}
    </AuthLayout>
  );
}
