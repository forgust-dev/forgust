import { useState } from "react";
import i18next from "i18next";
import { useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "../api/query";
import { Menu } from "@base-ui/react/menu";
import { Bell, BellOff, BellRing, Check } from "lucide-react";
import { api, type S } from "../api/client";
import { useNotificationChannels } from "../prefetch";
import { useToast } from "../shell/toast";
import { useSession } from "../session";
import { Section } from "./ui";

const LEVELS = ["watch", "participating", "mention", "disabled"] as const;
type Level = (typeof LEVELS)[number];

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "account");

const label = (v: string) => say(`notifications.level.${v as Level}`, { defaultValue: v });

/** What a level means, in a sentence: what you hear about here (a project), or in your projects. */
const hear = (level: string, where: "here" | "everywhere") => say(`notifications.hear_${where}.${LEVELS.find((l) => l === level) ?? "disabled"}`);

/** Your default level, for every project you have not chosen one for. */
export function NotificationDefaults() {
  const { t } = useTranslation("account");
  const qc = useQueryClient();
  const toast = useToast();
  const q = useQuery({ queryKey: ["notifications", "me"], queryFn: () => api.get<S["LevelDto"]>("/user/notification_settings") });
  // shown at once; put back if the server refuses
  const [picked, setPicked] = useState<string | null>(null);
  // `back`: an undo, which is not undone in turn
  const set = async (level: string, back = false) => {
    const before = picked ?? q.data?.level;
    setPicked(level);
    try {
      await api.put("/user/notification_settings", { level });
      qc.invalidateQueries({ queryKey: ["notifications"] });
      toast.ok(t("notifications.by_default", { level: label(level) }), {
        detail: hear(level, "everywhere"),
        undo: before && before !== level && !back ? () => void set(before, true) : undefined,
      });
    } catch (e) {
      setPicked(null);
      toast.error(e);
    }
  };
  return (
    <div className="settings-page">
      <Section
        title={t("notifications.what")}
        description={t("notifications.what_about")}
      >
        <div role="radiogroup" aria-label={t("notifications.default_level")} className="card stack" style={{ padding: 16, gap: 8 }}>
          {LEVELS.map((l) => (
            <label key={l} className="check">
              <input type="radio" name="level" checked={(picked ?? q.data?.level) === l} onChange={() => set(l)} />
              <span>
                <strong>{label(l)}</strong> <span className="muted small">{t(`notifications.level_hint.${l}`)}</span>
              </span>
            </label>
          ))}
        </div>
      </Section>
      <NotificationChannels />
    </div>
  );
}

type Channel = "web" | "email" | "screen";

/** Where each kind of notification goes: the bell in the app, a message on
 * screen as it arrives, an email. */
function NotificationChannels() {
  const { t } = useTranslation("account");
  const qc = useQueryClient();
  const toast = useToast();
  const key = ["notifications", "channels"];
  const q = useNotificationChannels();
  // an instance that sends no email has no Email column: a line says why
  const { emailEnabled } = useSession();
  // shown at once; put back if the server refuses
  const [picked, setPicked] = useState<Record<string, boolean>>({});
  const on = (c: S["ChannelDto"], channel: Channel) => picked[`${c.kind}:${channel}`] ?? c[channel];
  const set = async (kind: string, channel: Channel, enabled: boolean) => {
    const id = `${kind}:${channel}`;
    setPicked((p) => ({ ...p, [id]: enabled }));
    try {
      await api.put("/user/notification_channels", { kind, channel, enabled });
    } catch (e) {
      toast.error(e);
    }
    // the list is read again (answers to quick changes may cross); then this pick
    // goes, unless a newer one replaced it
    await qc.invalidateQueries({ queryKey: key });
    setPicked(({ [id]: now, ...rest }) => (now === enabled ? rest : { ...rest, [id]: now }));
  };
  return (
    <Section
      title={t("notifications.where")}
      description={t(emailEnabled ? "notifications.where_about" : "notifications.where_about_no_email")}
    >
      <div className="card" style={{ padding: "12px 16px" }}>
        {!emailEnabled && (
          <p className="small muted" style={{ marginTop: 0 }}>
            {t("notifications.no_email")}
          </p>
        )}
        <table className="notif-channels">
          <thead>
            <tr>
              <th scope="col" aria-label={t("notifications.kind_column")} />
              <th scope="col">{t("notifications.channel.web")}</th>
              <th scope="col">{t("notifications.channel.screen")}</th>
              {emailEnabled && <th scope="col">{t("notifications.channel.email")}</th>}
            </tr>
          </thead>
          <tbody>
            {(q.data ?? []).map((c) => {
              // (a kind the server adds must have its words: the type of the key says so)
              const kind = t(`notifications.kind.${c.kind}`);
              const box = (channel: Channel, disabled = false) => (
                <td>
                  <label className="notif-box">
                    <input
                      type="checkbox"
                      aria-label={t(`notifications.box.${channel}`, { kind })}
                      checked={on(c, channel) && !disabled}
                      disabled={disabled}
                      onChange={(e) => set(c.kind, channel, e.target.checked)}
                    />
                  </label>
                </td>
              );
              return (
                <tr key={c.kind}>
                  <th scope="row">
                    <strong>{kind}</strong>
                    <span className="muted small notif-hint">{t(`notifications.kind_hint.${c.kind}`)}</span>
                  </th>
                  {box("web")}
                  {/* what does not reach the bell cannot show on screen */}
                  {box("screen", !on(c, "web"))}
                  {emailEnabled && box("email")}
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </Section>
  );
}

/** The bell on a project (`name`): your level here (or your default). */
export function NotificationBell({ projectId, name }: { projectId: number; name: string }) {
  const { t } = useTranslation("account");
  const qc = useQueryClient();
  const toast = useToast();
  const key = ["notifications", "project", projectId];
  const q = useQuery({ queryKey: key, queryFn: () => api.get<S["LevelDto"]>(`/projects/${projectId}/notification_settings`) });
  // `back`: an undo, which is not undone in turn
  const set = async (level: string, back = false) => {
    const before = q.data?.level;
    try {
      const r = await api.put<S["LevelDto"]>(`/projects/${projectId}/notification_settings`, { level });
      qc.setQueryData(key, r);
      toast.ok(level === "global" ? t("notifications.set_default", { project: name, level: label(r.effective) }) : t("notifications.set", { project: name, level: label(level) }), {
        detail: hear(r.effective, "here"),
        undo: before && before !== level && !back ? () => void set(before, true) : undefined,
      });
    } catch (e) {
      toast.error(e);
    }
  };
  const effective = q.data?.effective ?? "participating";
  const Icon = effective === "watch" ? BellRing : effective === "disabled" ? BellOff : Bell;
  const current = q.data?.level ?? "global";
  const items = ["global", ...LEVELS] as const;
  return (
    <Menu.Root modal={false}>
      <Menu.Trigger className="btn small" aria-label={t("notifications.bell", { level: label(effective) })} title={t("notifications.bell_title")}>
        <Icon size={14} /> <span className="hide-narrow">{label(effective)}</span>
      </Menu.Trigger>
      <Menu.Portal>
        <Menu.Positioner className="positioner" align="end" sideOffset={6}>
          <Menu.Popup className="dropdown notif-menu">
            {q.data?.emails === false && <p className="muted small notif-stopped">{t("notifications.emails_stopped")}</p>}
            {items.map((l) => (
              <Menu.Item key={l} className="dropdown-item" onClick={() => set(l)}>
                <span className="notif-check">{current === l && <Check size={14} />}</span>
                <span>
                  <strong>{label(l)}</strong>
                  <span className="muted small notif-hint">{t(`notifications.level_hint.${l}`)}</span>
                </span>
              </Menu.Item>
            ))}
          </Menu.Popup>
        </Menu.Positioner>
      </Menu.Portal>
    </Menu.Root>
  );
}
