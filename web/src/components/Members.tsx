import { useState } from "react";
import { Link } from "react-router-dom";
import { keepPreviousData, useMutation, useQuery, useQueryClient } from "../api/query";
import { fetchers } from "../prefetch";
import { Trans, useTranslation } from "react-i18next";
import { api, qs, type S } from "../api/client";
import { ago, day } from "../words";
import { Avatar, ErrorBox, Field, LevelSelect, ListHead, Q, Section, Tile, useDebounced, levelMark } from "./ui";
import { Suggest } from "./controls";
import { EmptyRow, ListSection } from "./settings";
import { FormActions, useJustAdded } from "./FormDialog";
import { useConfirm } from "../shell/dialog";
import { useSession } from "../session";

/** What the server finds for what is typed (`/users` or `/groups`, `search`), asked once typing
 *  pauses; the last answer stays while the next comes, so the suggestions do not blink. No page
 *  waits for it: its list is closed. */
function useFound<T>(what: "users" | "groups", typed: string) {
  const search = useDebounced(typed.trim(), 150);
  return useQuery({
    queryKey: ["found", what, search],
    queryFn: () => api.get<T[]>(`/${what}${qs({ search })}`),
    staleTime: 30_000,
    placeholderData: keepPreviousData,
    meta: { later: true },
  });
}

const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();

/** Who to add: anyone on the instance, by name or username; the members already here say their role. */
function PersonField({ value, onChange, members }: { value: string; onChange: (v: string) => void; members: S["MemberDto"][] }) {
  const { t } = useTranslation("project");
  const found = useFound<S["UserDto"]>("users", value);
  return (
    <Suggest
      value={value}
      onChange={onChange}
      items={found.data ?? []}
      itemValue={(u) => u.username}
      loading={found.isPending}
      empty={t("members.nobody")}
      placeholder={t("members.search_person")}
      render={(u) => {
        const role = members.find((m) => m.user_id === u.id)?.access_level;
        return (
          <>
            <Avatar name={u.name || u.username} username={u.username} />
            <span className="select-text">
              <span>{u.name || u.username}</span>
              <span className="select-hint">@{u.username}</span>
            </span>
            {role && <span className="suggest-mark">{t("members.already", { role: levelMark(role) })}</span>}
          </>
        );
      }}
    />
  );
}

/** Which group to share with, at any depth, by name or path; those shared with already say up to
 *  what. On a group's page, not itself, a parent or a subgroup (the server refuses them). */
function GroupField({ value, onChange, shares, here }: { value: string; onChange: (v: string) => void; shares: S["ShareDto"][]; here?: string }) {
  const { t } = useTranslation("project");
  const found = useFound<S["GroupDto"]>("groups", value);
  const related = (p: string) => !!here && (p === here || here.startsWith(`${p}/`) || p.startsWith(`${here}/`));
  return (
    <Suggest
      value={value}
      onChange={onChange}
      items={(found.data ?? []).filter((g) => !related(g.full_path))}
      itemValue={(g) => g.full_path}
      loading={found.isPending}
      empty={t("members.no_group")}
      placeholder={t("members.search_group")}
      render={(g) => {
        const level = shares.find((s) => s.group_id === g.id)?.max_access_level;
        return (
          <>
            <Tile name={g.name} src={g.avatar_url} group />
            <span className="select-text">
              <span>{g.name}</span>
              <span className="select-hint">{g.full_path}</span>
            </span>
            {level && <span className="suggest-mark">{t("members.already_shared", { level })}</span>}
          </>
        );
      }}
    />
  );
}

/** Where to move a group or a project: a group at any depth, by name or path, as the server finds it
 *  (`/groups?search=`), and for a project its mover's personal namespace first. `leaveOut`: where it
 *  is already, and a group's own subgroups (the server refuses them). What is typed stays valid: a
 *  path the list does not show is looked up on Move. */
export function PlaceField({ value, onChange, leaveOut, personal }: { value: string; onChange: (v: string) => void; leaveOut: (path: string) => boolean; personal?: { path: string; name: string; avatar: string | null } }) {
  const { t } = useTranslation("project");
  const found = useFound<S["GroupDto"]>("groups", value);
  const typed = value.trim().toLowerCase();
  type Place = { path: string; name: string; avatar?: string | null; personal?: boolean };
  const places: Place[] = [
    ...(personal && (personal.path.toLowerCase().includes(typed) || personal.name.toLowerCase().includes(typed)) ? [{ ...personal, personal: true }] : []),
    ...(found.data ?? []).map((g) => ({ path: g.full_path, name: g.name, avatar: g.avatar_url })),
  ].filter((x) => !leaveOut(x.path));
  return (
    <Suggest
      value={value}
      onChange={onChange}
      items={places}
      itemValue={(x) => x.path}
      loading={found.isPending}
      empty={t("members.no_group")}
      placeholder={t("members.search_group")}
      render={(x) => (
        <>
          {x.personal ? <Avatar name={x.name} username={x.path} src={x.avatar} /> : <Tile name={x.name} src={x.avatar} group />}
          <span className="select-text">
            <span>{x.name}</span>
            <span className="select-hint">{x.personal ? t("members.personal") : x.path}</span>
          </span>
        </>
      )}
    />
  );
}

/** Members and sharing for a group (`/groups/:id`, `path` its full path) or project (`/projects/:id`). */
export function Members({ base, canManage, kind, path, sub }: { base: string; canManage: boolean; kind: "group" | "project"; path?: string; sub?: string }) {
  const { t } = useTranslation(["project", "nav"]);
  const qc = useQueryClient();
  const members = useQuery({ queryKey: ["members", base], queryFn: () => api.get<S["MemberDto"][]>(`${base}/members`) });
  // who the groups above bring: they reach it too, and are managed there
  const inherited = useQuery({ queryKey: ["members", base, "inherited"], queryFn: () => api.get<S["InheritedMemberDto"][]>(`${base}/members/inherited`) });
  // the last of the page, nothing under it moves: the people do not wait for it
  const shares = useQuery({ queryKey: ["shares", base], queryFn: () => api.get<S["ShareDto"][]>(`${base}/shares`), meta: { later: true } });
  const [username, setUsername] = useState("");
  const [level, setLevel] = useState("developer");
  const [shareGroup, setShareGroup] = useState("");
  const [shareLevel, setShareLevel] = useState("developer");
  // the list's own errors (removing someone); a window shows its own
  const [error, setError] = useState<unknown>(null);
  const [formError, setFormError] = useState<unknown>(null);
  const [adding, setAdding] = useState(false);
  const [sharing, setSharing] = useState(false);
  const fresh = useJustAdded();
  const confirm = useConfirm();
  const { user } = useSession();
  // adding someone who is a member already, or a group shared with already, changes their level
  const isMember = members.data?.some((m) => same(m.username, username));
  const isShared = shares.data?.some((s) => same(s.group_full_path, shareGroup));
  // asked first, in the app's window: a click on Remove or Unshare takes access away at once
  const askRemove = async (m: S["MemberDto"]) => {
    const you = m.username === user?.username;
    const ok = await confirm({
      title: you ? t(`members.leave_title.${kind}`) : t("members.remove_title", { name: m.name || m.username }),
      body: you ? t(`members.leave_body.${kind}`) : t(`members.remove_body.${kind}`, { username: m.username }),
      action: t(you ? "members.leave" : "members.remove"),
      danger: true,
    });
    if (ok) remove.mutate(m.user_id);
  };
  const askUnshare = async (s: S["ShareDto"]) => {
    const ok = await confirm({
      title: t("members.unshare_title", { path: s.group_full_path }),
      body: t("members.unshare_body", { level: levelMark(s.max_access_level) }),
      action: t("members.unshare"),
      danger: true,
    });
    if (ok) unshare.mutate(s.group_id);
  };
  const closeAdd = () => {
    setAdding(false);
    setUsername("");
    setFormError(null);
  };
  const closeShare = () => {
    setSharing(false);
    setShareGroup("");
    setFormError(null);
  };
  const refresh = () => {
    qc.invalidateQueries({ queryKey: ["members", base] });
    qc.invalidateQueries({ queryKey: ["shares", base] });
  };
  const add = useMutation({
    mutationFn: () => api.post(`${base}/members`, { username, access_level: level }),
    onSuccess: () => {
      fresh.mark(username.trim());
      closeAdd();
      refresh();
    },
    onError: setFormError,
  });
  const remove = useMutation({ mutationFn: (uid: number) => api.del(`${base}/members/${uid}`), onSuccess: refresh, onError: setError });
  const share = useMutation({
    mutationFn: async () => {
      const g = await fetchers.pathResolve(shareGroup);
      if (g.kind !== "group") throw new Error(t("members.not_group"));
      return api.post(`${base}/shares`, { group_id: g.id, max_access_level: shareLevel });
    },
    onSuccess: () => {
      fresh.mark(shareGroup.trim());
      closeShare();
      refresh();
    },
    onError: setFormError,
  });
  const unshare = useMutation({ mutationFn: (gid: number) => api.del(`${base}/shares/${gid}`), onSuccess: refresh, onError: setError });

  return (
    <div className="stack settings-page">
      {/* in the page, as a settings page's head: its first rule as far from it as theirs */}
      <ListHead title={t("nav:menu.members")} sub={sub ?? t("members.sub")} />
      <ErrorBox error={error} />
      <ListSection
        title={t("nav:menu.members")}
        description={t(`members.description.${kind}`)}
        add={canManage ? t("members.add") : undefined}
        adding={adding}
        onAdd={() => setAdding(true)}
        onClose={closeAdd}
        form={
          <form
            className="stack"
            onSubmit={(e) => {
              e.preventDefault();
              add.mutate();
            }}
          >
            <ErrorBox error={formError} />
            <Field label={t("members.username")}>
              <PersonField value={username} onChange={setUsername} members={members.data ?? []} />
            </Field>
            <Field label={t("members.role")}>
              <LevelSelect value={level} onChange={setLevel} />
            </Field>
            <FormActions label={t(isMember ? "members.change_role" : "members.add_member")} disabled={!username.trim()} busy={add.isPending} onCancel={closeAdd} />
          </form>
        }
      >
        <Q q={members}>
          {(list) =>
            list.length === 0 ? (
              <EmptyRow>{t(inherited.data?.length ? "members.none_direct_above" : "members.none_direct")}</EmptyRow>
            ) : (
              <div className="list rows">
                {list.map((m) => (
                  <div className={"item" + fresh.fresh(m.username)} key={m.user_id}>
                    <Avatar name={m.name || m.username} username={m.username} />
                    <div className="grow" style={{ minWidth: 0 }}>
                      <div className="row-title">
                        <span className="ellipsis">{m.name}</span>
                        {m.user_type !== "human" && <span className="pill">{t("members.bot")}</span>}
                      </div>
                      <div className="row-meta">
                        <span>@{m.username}</span>
                        <span>{t("members.since", { when: ago(m.created_at) })}</span>
                        {m.expires_at && <span>{t("members.ends", { date: day(m.expires_at) })}</span>}
                      </div>
                    </div>
                    <span className="pill">{levelMark(m.access_level)}</span>
                    {/* a group keeps one owner at least, whose access does not end: the last one is not removed (the server says so too) */}
                    {canManage && !(kind === "group" && m.access_level === "owner" && !list.some((o) => o.user_id !== m.user_id && o.access_level === "owner" && !o.expires_at)) && (
                      <button className="btn small danger" onClick={() => void askRemove(m)}>
                        {t("members.remove")}
                      </button>
                    )}
                  </div>
                ))}
              </div>
            )
          }
        </Q>
      </ListSection>
      {(inherited.data?.length ?? 0) > 0 && (
        <Section
          title={t("members.above")}
          description={t(`members.above_description.${kind}`)}
        >
          <div className="list rows">
            {inherited.data!.map((m) => (
              <div className="item" key={m.user_id}>
                <Avatar name={m.name || m.username} username={m.username} />
                <div className="grow" style={{ minWidth: 0 }}>
                  <div className="row-title">
                    <span className="ellipsis">{m.name}</span>
                    {m.user_type !== "human" && <span className="pill">{t("members.bot")}</span>}
                  </div>
                  <div className="row-meta">
                    <span>@{m.username}</span>
                    <span>
                      <Trans t={t} i18nKey="members.from" components={{ group: <Link to={`/${m.from_group.full_path}/-/members`}>{m.from_group.name}</Link> }} />
                    </span>
                  </div>
                </div>
                <span className="pill">{levelMark(m.access_level)}</span>
              </div>
            ))}
          </div>
        </Section>
      )}
      <ListSection
        title={t("members.shared")}
        description={t("members.shared_description")}
        add={canManage ? t("members.share_with") : undefined}
        adding={sharing}
        onAdd={() => setSharing(true)}
        onClose={closeShare}
        form={
          <form
            className="stack"
            onSubmit={(e) => {
              e.preventDefault();
              share.mutate();
            }}
          >
            <ErrorBox error={formError} />
            <Field label={t("members.group_path")}>
              <GroupField value={shareGroup} onChange={setShareGroup} shares={shares.data ?? []} here={kind === "group" ? path : undefined} />
            </Field>
            <Field label={t("members.up_to")}>
              <LevelSelect value={shareLevel} onChange={setShareLevel} />
            </Field>
            <FormActions label={t(isShared ? "members.change_level" : "members.share")} disabled={!shareGroup.trim()} busy={share.isPending} onCancel={closeShare} />
          </form>
        }
      >
        <Q q={shares}>
          {(list) =>
            list.length === 0 ? (
              <EmptyRow>{t("members.not_shared")}</EmptyRow>
            ) : (
              <div className="list rows">
                {list.map((s) => (
                  <div className={"item" + fresh.fresh(s.group_full_path)} key={s.group_id}>
                    <span className="tile group">{s.group_full_path.split("/").pop()?.[0]?.toUpperCase()}</span>
                    <span className="grow ref-name">{s.group_full_path}</span>
                    {s.expires_at && <span className="small muted">{t("members.ends", { date: day(s.expires_at) })}</span>}
                    <span className="pill">{t("members.up_to_level", { level: levelMark(s.max_access_level) })}</span>
                    {canManage && (
                      <button className="btn small danger" onClick={() => void askUnshare(s)}>
                        {t("members.unshare")}
                      </button>
                    )}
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
