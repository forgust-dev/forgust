import { useQuery, useQueryClient } from "@tanstack/react-query";
import { api, plural, timeAgo, timeUntil, type S } from "../api/client";
import { useAct } from "../shell/toast";
import { useConfirm } from "../shell/dialog";
import { Badge, Q } from "./ui";
import { EmptyRow } from "./settings";

// The first that matches names it: Edge and Opera say Chrome too, Chrome says Safari
const BROWSERS: [RegExp, string][] = [
  [/Edg\//, "Edge"],
  [/OPR\//, "Opera"],
  [/Firefox\//, "Firefox"],
  [/Chrome\//, "Chrome"],
  [/Safari\//, "Safari"],
];
const SYSTEMS: [RegExp, string][] = [
  [/iPhone|iPad/, "iOS"],
  [/Android/, "Android"],
  [/CrOS/, "ChromeOS"],
  [/Mac OS X/, "macOS"],
  [/Windows/, "Windows"],
  [/Linux/, "Linux"],
];

/** What a browser's user agent says, in a few words: "Firefox on Linux". */
function deviceOf(ua?: string | null): string {
  if (!ua) return "Unknown browser";
  const browser = BROWSERS.find(([re]) => re.test(ua))?.[1] ?? (ua.split(/[/ ]/)[0] || "Unknown browser");
  const os = SYSTEMS.find(([re]) => re.test(ua))?.[1];
  return os ? `${browser} on ${os}` : browser;
}

/** A session's name in a list: its browser, or who signed in with it. */
const nameOf = (s: S["ActiveSession"]) => (s.impersonator_id != null ? "An administrator (impersonation)" : deviceOf(s.user_agent));

type Row = S["ActiveSession"] & { current?: boolean };

/** Live browser sessions, one a row: the device, where and when it signed in, when it was last
 *  used and when it ends; Sign out on each but the one in use (`DELETE path/<id>`), asked first.
 *  `who`: whose sessions, when they are not yours. */
function SessionRows({ rows, path, act, who }: { rows: Row[]; path: string; act: ReturnType<typeof useAct>; who?: string }) {
  const confirm = useConfirm();
  if (rows.length === 0) return <EmptyRow>No sessions.</EmptyRow>;
  const signOut = async (s: Row) => {
    const ok = await confirm({
      title: `Sign out ${s.impersonator_id != null ? "the administrator's session" : nameOf(s)}?`,
      body: `It ends at once: ${who ?? "whoever uses it"} signs in again there to go on.`,
      action: "Sign out",
      danger: true,
    });
    if (ok) act(() => api.del(`${path}/${s.id}`), `${nameOf(s)} signed out`);
  };
  return (
    <div className="list">
      {rows.map((s) => (
        <div className="item" key={s.id}>
          <div className="grow" style={{ minWidth: 0 }}>
            <div className="row wrap" style={{ gap: 6 }}>
              <strong title={s.user_agent ?? undefined}>{nameOf(s)}</strong>
              {s.current && <Badge>this browser</Badge>}
            </div>
            {/* on two lines where it must: when it was last used tells an old session apart */}
            <div className="small muted">
              {s.ip ?? "unknown address"} · signed in <span title={new Date(s.created_at).toLocaleString()}>{timeAgo(s.created_at)}</span> ·{" "}
              {s.current ? "in use now" : <>last used {timeAgo(s.last_seen_at)}</>}
            </div>
          </div>
          <span className="small faint nowrap hide-narrow" title={new Date(s.ends_at).toLocaleString()}>
            ends {timeUntil(s.ends_at)}
          </span>
          {!s.current && (
            <button type="button" className="btn small danger" onClick={() => void signOut(s)}>
              Sign out
            </button>
          )}
        </div>
      ))}
    </div>
  );
}

/** Your own sessions (Your settings → Sessions). */
export function MySessions() {
  const qc = useQueryClient();
  const list = useQuery({ queryKey: ["my-sessions"], queryFn: () => api.get<S["UserSession"][]>("/user/sessions") });
  const act = useAct(() => qc.invalidateQueries({ queryKey: ["my-sessions"] }));
  const confirm = useConfirm();
  const others = (list.data ?? []).filter((s) => !s.current).length;
  const signOutOthers = async () => {
    const ok = await confirm({
      title: "Sign out every other session?",
      body: `${others === 1 ? "The other session ends" : `The ${others} other sessions end`} at once; this browser stays signed in.`,
      action: "Sign out",
      danger: true,
    });
    if (ok) act(() => api.del("/user/sessions"), `${plural(others, "other session")} signed out`);
  };
  return (
    <div className="stack">
      <Q q={list}>{(rows) => <SessionRows rows={rows} path="/user/sessions" act={act} />}</Q>
      {others > 0 && (
        <div>
          <button type="button" className="btn" onClick={() => void signOutOthers()}>
            Sign out every other session
          </button>
        </div>
      )}
    </div>
  );
}

/** A user's sessions, for an administrator (the users list's menu). */
export function AdminUserSessions({ user }: { user: S["AdminUser"] }) {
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
      <p style={{ margin: 0 }}>Signing out one ends it at once: {user.username} signs in again on that device to go on.</p>
      <Q q={list}>{(rows) => <SessionRows rows={rows} path={path} act={act} who={user.username} />}</Q>
    </div>
  );
}
