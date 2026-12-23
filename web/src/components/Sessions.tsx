import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type S } from "../api/client";
import { ago, moment, until } from "../words";
import { useAct } from "../shell/toast";
import { useConfirm } from "../shell/dialog";
import { Badge, Q } from "./ui";
import { EmptyRow } from "./settings";

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "account");

// The first that matches names it: Edge and Opera say Chrome too, Chrome says Safari
const BROWSERS: [RegExp, string][] = [
  [/Edg\//, "Edge"], // not words: a product
  [/OPR\//, "Opera"], // not words: a product
  [/Firefox\//, "Firefox"], // not words: a product
  [/Chrome\//, "Chrome"], // not words: a product
  [/Safari\//, "Safari"], // not words: a product
];
const SYSTEMS: [RegExp, string][] = [
  [/iPhone|iPad/, "iOS"], // not words: a product
  [/Android/, "Android"], // not words: a product
  [/CrOS/, "ChromeOS"], // not words: a product
  [/Mac OS X/, "macOS"], // not words: a product
  [/Windows/, "Windows"], // not words: a product
  [/Linux/, "Linux"], // not words: a product
];

/** What a browser's user agent says, in a few words: "Firefox on Linux". */
function deviceOf(ua?: string | null): string {
  if (!ua) return say("sessions.unknown_browser");
  const browser = BROWSERS.find(([re]) => re.test(ua))?.[1] ?? (ua.split(/[/ ]/)[0] || say("sessions.unknown_browser"));
  const os = SYSTEMS.find(([re]) => re.test(ua))?.[1];
  return os ? say("sessions.device", { browser, os }) : browser;
}

/** A session's name in a list: its browser, or who signed in with it. */
const nameOf = (s: S["ActiveSession"]) => (s.impersonator_id != null ? say("sessions.impersonation") : deviceOf(s.user_agent));

type Row = S["ActiveSession"] & { current?: boolean };

/** Live browser sessions, one a row: the device, where and when it signed in, when it was last
 *  used and when it ends; Sign out on each but the one in use (`DELETE path/<id>`), asked first.
 *  `who`: whose sessions, when they are not yours. */
function SessionRows({ rows, path, act, who }: { rows: Row[]; path: string; act: ReturnType<typeof useAct>; who?: string }) {
  const { t } = useTranslation("account");
  const confirm = useConfirm();
  if (rows.length === 0) return <EmptyRow>{t("sessions.none")}</EmptyRow>;
  const signOut = async (s: Row) => {
    const ok = await confirm({
      title: s.impersonator_id != null ? t("sessions.ask_admin") : t("sessions.ask", { name: nameOf(s) }),
      body: who ? t("sessions.ask_body_who", { who }) : t("sessions.ask_body"),
      action: t("sessions.sign_out"),
      danger: true,
    });
    if (ok) act(() => api.del(`${path}/${s.id}`), t("sessions.done", { name: nameOf(s) }));
  };
  return (
    <div className="list">
      {rows.map((s) => (
        <div className="item" key={s.id}>
          <div className="grow" style={{ minWidth: 0 }}>
            <div className="row wrap" style={{ gap: 6 }}>
              <strong title={s.user_agent ?? undefined}>{nameOf(s)}</strong>
              {s.current && <Badge>{t("sessions.current")}</Badge>}
            </div>
            {/* on two lines where it must: when it was last used tells an old session apart */}
            <div className="small muted">
              {s.ip ?? t("sessions.unknown_address")} ·{" "}
              <Trans t={t} i18nKey="sessions.signed_in" components={{ when: <span title={moment(s.created_at)}>{ago(s.created_at)}</span> }} /> ·{" "}
              {s.current ? t("sessions.in_use") : t("when.last_used", { when: ago(s.last_seen_at) })}
            </div>
          </div>
          <span className="small faint nowrap hide-narrow" title={moment(s.ends_at)}>
            {t("sessions.ends", { when: until(s.ends_at) })}
          </span>
          {!s.current && (
            <button type="button" className="btn small danger" onClick={() => void signOut(s)}>
              {t("sessions.sign_out")}
            </button>
          )}
        </div>
      ))}
    </div>
  );
}

/** Your own sessions (Your settings → Sessions). */
export function MySessions() {
  const { t } = useTranslation("account");
  const qc = useQueryClient();
  const list = useQuery({ queryKey: ["my-sessions"], queryFn: () => api.get<S["UserSession"][]>("/user/sessions") });
  const act = useAct(() => qc.invalidateQueries({ queryKey: ["my-sessions"] }));
  const confirm = useConfirm();
  const others = (list.data ?? []).filter((s) => !s.current).length;
  const signOutOthers = async () => {
    const ok = await confirm({
      title: t("sessions.others_ask"),
      body: t("sessions.others_body", { count: others }),
      action: t("sessions.sign_out"),
      danger: true,
    });
    if (ok) act(() => api.del("/user/sessions"), t("sessions.others_done", { count: others }));
  };
  return (
    <div className="stack">
      <Q q={list}>{(rows) => <SessionRows rows={rows} path="/user/sessions" act={act} />}</Q>
      {others > 0 && (
        <div>
          <button type="button" className="btn" onClick={() => void signOutOthers()}>
            {t("sessions.others")}
          </button>
        </div>
      )}
    </div>
  );
}

/** A user's sessions, for an administrator (the users list's menu). */
export function AdminUserSessions({ user }: { user: S["AdminUser"] }) {
  const { t } = useTranslation("account");
  const qc = useQueryClient();
  const key = ["admin-user-sessions", user.id];
  const path = `/admin/users/${user.id}/sessions`;
  const list = useQuery({ queryKey: key, queryFn: () => api.get<S["ActiveSession"][]>(path) });
  // the users list counts them
  const act = useAct(() => {
    qc.invalidateQueries({ queryKey: key });
    qc.invalidateQueries({ queryKey: ["admin-users"] });
  });
  return (
    <div className="stack">
      <p style={{ margin: 0 }}>{t("sessions.admin", { name: user.username })}</p>
      <Q q={list}>{(rows) => <SessionRows rows={rows} path={path} act={act} who={user.username} />}</Q>
    </div>
  );
}
