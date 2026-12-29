import { useMemo, useState, type ReactElement, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { useQueries, useQuery, useQueryClient } from "../api/query";
import { ArrowRight, AtSign, Check, CircleDot, CircleX, Eye, UserCheck, CircleCheck, Clock } from "lucide-react";
import type { UseQueryResult } from "@tanstack/react-query";
import { Trans, useTranslation } from "react-i18next";
import i18next from "i18next";
import { api, type S } from "../api/client";
import { ago, moment } from "../words";
import { Empty, Q, ListHead, Tile, UserLink, StateBadge, useWaiting } from "../components/ui";
import { ProjectStateBadges, Stars } from "./Dashboard";
import { Visibility } from "../components/visibility";
import { InstanceCard } from "./InstanceCard";
import { DecideCard } from "../components/decide";
import { readinessChecks, readinessScore } from "../components/readiness";
import { useSession } from "../session";
import { useToast } from "../shell/toast";
import { useMyProjects, useMyProjectStates, usePrefetch, useWork } from "../prefetch";
import { StateMark, StateOf, issueLook, mrLook } from "../components/states";
import { BlockTile } from "./project/blockMark";
import { blockTitle } from "./project/blocks";
import { whyFailed, yourBroken } from "./project/broken";

const ACTION = { assigned: <UserCheck size={16} />, review_requested: <Eye size={16} />, mentioned: <AtSign size={16} /> };
/** A to-do's action; one this build does not know yet reads as a mention. */
const actionOf = (todo: S["Todo"]) => (todo.action in ACTION ? todo.action : "mentioned") as keyof typeof ACTION;

/** What someone asked of you ("Alice assigned you"), `who` in the sentence where the language puts it. */
function Asked({ todo, who }: { todo: S["Todo"]; who: ReactNode }) {
  const { t } = useTranslation("home");
  return <Trans t={t} i18nKey={`asked.${actionOf(todo)}`} components={{ who: <>{who}</> }} />;
}

/** "by alice": who opened it. */
function By({ username }: { username?: string | null }) {
  const { t } = useTranslation("home");
  return (
    <span>
      <Trans t={t} i18nKey="by" components={{ who: <>{username ? <UserLink username={username} /> : "ghost"}</> }} />
    </span>
  );
}

/** The words of a text (the server's extract, its Markdown put on one line) without its signs:
 *  a title's, a list's, a box to tick, bold, code, a link's address, a template's comments. */
const words = (md: string) =>
  md
    .replace(/<!--[\s\S]*?(?:-->|$)/g, "")
    .replace(/!?\[([^\]]*)\]\([^)\s]*\)?/g, "$1")
    .replace(/(^|\s)(?:#{1,6}|[-*])(?:\s+\[[ xX]\])?(?=\s)/g, "$1")
    .replace(/\*\*|~~|`/g, "")
    .replace(/\s+/g, " ")
    .trim();

/** Merge requests whose checks are counted here: each costs a request, as on its page. */
const STATUS_LIMIT = 12;

const mrUrl = (m: { project_path: string; iid: number }) => `/${m.project_path}/-/merge_requests/${m.iid}`;

function targetUrl(t: { project_path: string; target_type: string; target_iid: number }) {
  return `/${t.project_path}/-/${t.target_type === "issue" ? "issues" : "merge_requests"}/${t.target_iid}`;
}

/** A review request still waiting for you (no state yet counts as waiting): the
 * section, the queue and the sidebar's count use this one rule. */
const isWaiting = (m: S["WorkMr"]) => !m.review_state || m.review_state === "unreviewed";

/** One thing waiting for you, in the order you would take them. `when`: since when, or what
 *  happened; `bad`: it is broken; `mark`: its picture. */
type Next = { key: string; icon: ReactElement; why: ReactNode; title: string; to: string; ref: string; when: string; cta: string; todo?: S["Todo"]; bad?: boolean; mark?: ReactNode };

/**
 * What waits for you, first things first: the parts you know that are broken
 * (the last to break first), then reviews others wait on (the longest waiting
 * first), then what someone asked of you, then the issues assigned to you. Each
 * thing once: a review request is also a to-do, an assignment too.
 */
function queueOf(d: S["Work"], todos: S["Todo"][], broken: S["YourBrokenBlock"][]): Next[] {
  const t = i18next.getFixedT(null, "home");
  const seen = new Set<string>();
  const out: Next[] = [];
  const add = (target: string, n: Next) => {
    if (seen.has(target)) return;
    seen.add(target);
    out.push(n);
  };
  for (const { project_path, broken: b } of broken) {
    const name = `${project_path} ${b.block.id}`;
    add(name, {
      key: `broken-${name}`,
      icon: <CircleX size={14} />,
      bad: true,
      why: t("waiting.you_know"),
      mark: <BlockTile b={b.block} />,
      title: t("waiting.broken", { name: blockTitle(b.block) }),
      to: whyFailed(`/${project_path}`, b),
      ref: project_path,
      when: b.tests ? t("waiting.tests_failed", { count: b.tests, pipeline: b.pipeline_iid }) : t("waiting.job_failed", { job: b.job, pipeline: b.pipeline_iid }),
      cta: t("waiting.see_failure"),
    });
  }
  const oldest = <T,>(l: T[], at: (x: T) => string) => [...l].sort((a, b) => at(a).localeCompare(at(b)));
  for (const m of oldest(d.review_requests.filter(isWaiting), (m) => m.updated_at)) {
    add(`${m.project_id}!${m.iid}`, {
      key: `review-${m.project_id}-${m.iid}`,
      icon: <Eye size={14} />,
      why: m.author_username ? t("waiting.review_by", { author: m.author_username }) : t("waiting.review"),
      title: m.title,
      to: mrUrl(m),
      ref: `${m.project_path}!${m.iid}`,
      when: ago(m.updated_at),
      cta: t("waiting.do_review", { ref: `!${m.iid}` }),
    });
  }
  for (const todo of oldest(todos, (x) => x.created_at)) {
    const sigil = todo.target_type === "issue" ? "#" : "!";
    add(`${todo.project_id}${sigil}${todo.target_iid}`, {
      key: `todo-${todo.id}`,
      icon: ACTION[actionOf(todo)],
      why: <Asked todo={todo} who={todo.author_name || todo.author_username || t("asked.someone_first")} />,
      title: todo.target_title,
      to: targetUrl(todo),
      ref: `${todo.project_path}${sigil}${todo.target_iid}`,
      when: ago(todo.created_at),
      cta: t("waiting.do_open", { ref: `${sigil}${todo.target_iid}` }),
      todo,
    });
  }
  for (const i of oldest(d.assigned_issues, (i) => i.updated_at)) {
    add(`${i.project_id}#${i.iid}`, {
      key: `issue-${i.project_id}-${i.iid}`,
      icon: <CircleDot size={14} />,
      why: t("waiting.assigned"),
      title: i.title,
      to: `/${i.project_path}/-/issues/${i.iid}`,
      ref: `${i.project_path}#${i.iid}`,
      when: ago(i.updated_at),
      cta: t("waiting.do_open", { ref: `#${i.iid}` }),
    });
  }
  return out;
}

/** The page's emphasized card: the first thing waiting for you, and what comes after it. */
function NextCard({ queue, onDone }: { queue: Next[]; onDone: (t: S["Todo"]) => void }) {
  const { t } = useTranslation("home");
  const [first, ...rest] = queue;
  // all that is broken: no list below has it
  const shown = rest.filter((n, i) => i < 3 || n.bad);
  const more = rest.length - shown.length;
  return (
    <DecideCard
      label={t("waiting.title")}
      eyebrow={
        <>
          {first.icon} {first.why}
        </>
      }
      late={first.bad}
      ring={first.mark}
      title={first.title}
      sub={
        <>
          <span className="mono">{first.ref}</span> · {first.when}
        </>
      }
      actions={
        <>
          <Link className="btn run" to={first.to}>
            {first.cta}
          </Link>
          {first.todo && (
            <button type="button" className="link-btn" onClick={() => onDone(first.todo!)}>
              <Check size={14} /> {t("waiting.mark_done")}
            </button>
          )}
        </>
      }
      rowsTitle={shown.length > 0 ? t("waiting.then") : undefined}
      rows={shown.map((n) => ({
        key: n.key,
        tone: n.bad ? "bad" : "item",
        icon: n.bad ? <CircleX size={16} className="check-icon bad" aria-hidden /> : <span className="row-ic">{n.icon}</span>,
        text: <Link to={n.to}>{n.title}</Link>,
        aside: n.ref,
      }))}
      foot={rest.length === 0 ? t("waiting.nothing_else") : more > 0 ? t("waiting.more", { count: more }) : undefined}
    />
  );
}

function Section({ id, title, count, actions, children }: { id: string; title: string; count?: number; actions?: ReactNode; children: ReactNode }) {
  return (
    <section className="stack work-section" id={id} aria-label={title} style={{ gap: 8 }}>
      <div className="section-head">
        <h2 className="section-title">
          {title}
          {count != null && <span className="section-count"> {count}</span>}
        </h2>
        {actions && <div className="section-actions">{actions}</div>}
      </div>
      {children}
    </section>
  );
}

/** Your to-dos (or the done ones): what someone asked of you. `quiet`: none is
 *  waiting and the page has other things, so an empty list takes one line;
 *  `clear`: nothing at all waits for you, said once in place of the lists. */
function Todos({ pending, onDone, quiet, clear }: { pending: S["Todo"][]; onDone: (path: string, msg: string) => void; quiet?: boolean; clear?: boolean }) {
  const { t } = useTranslation("home");
  const [state, setState] = useState<"pending" | "done">("pending");
  const done = useQuery({ queryKey: ["todos", "done"], queryFn: () => api.get<S["Todo"][]>(`/user/todos?state=done`), enabled: state === "done" });
  const toggle = (
    <button type="button" className="link-btn small" onClick={() => setState(state === "pending" ? "done" : "pending")}>
      {state === "pending" ? (clear ? t("todos.show_done_todos") : t("todos.show_done")) : t("todos.show_pending")}
    </button>
  );
  if (clear && state === "pending")
    return (
      <div className="all-clear" role="status">
        <span className="all-clear-icon" aria-hidden="true">
          <Check size={16} />
        </span>
        <div className="grow" style={{ minWidth: 0 }}>
          <div className="all-clear-title">{t("todos.clear")}</div>
          <div className="all-clear-sub">{t("todos.clear_hint")}</div>
        </div>
        {toggle}
      </div>
    );
  const rows = (list: S["Todo"][]) =>
    list.length === 0 ? (
      quiet && state === "pending" ? (
        <p className="muted small" style={{ margin: 0 }}>
          {t("todos.none_waiting")}
        </p>
      ) : (
        <Empty>{state === "pending" ? t("todos.none") : t("todos.none_done")}</Empty>
      )
    ) : (
      <div className="list rows">
        {list.map((todo) => {
          return (
            <div className="item todo-row" key={todo.id}>
              <span className="row-icon faint">{ACTION[actionOf(todo)]}</span>
              <div className="grow" style={{ minWidth: 0 }}>
                <div className="row-title">
                  <Link to={targetUrl(todo)} className="ellipsis">
                    {todo.target_title}
                  </Link>
                  {todo.target_state !== "opened" && <StateOf look={todo.target_type === "issue" ? issueLook(todo.target_state) : mrLook(todo.target_state)} />}
                </div>
                <div className="row-meta">
                  <span>
                    {todo.project_path}
                    {todo.target_type === "issue" ? "#" : "!"}
                    {todo.target_iid}
                  </span>
                  <span>
                    <Asked
                      todo={todo}
                      who={todo.author_username ? <UserLink username={todo.author_username}>{todo.author_name || todo.author_username}</UserLink> : t("asked.someone")}
                    />
                  </span>
                  <span>{ago(todo.created_at)}</span>
                </div>
                {todo.body && <div className="row-desc ellipsis">{words(todo.body)}</div>}
              </div>
              {todo.state === "pending" && (
                <button className="icon-btn" title={t("todos.done")} aria-label={t("todos.mark_done", { title: todo.target_title })} onClick={() => onDone(`/user/todos/${todo.id}/done`, t("todos.done"))}>
                  <Check size={15} />
                </button>
              )}
            </div>
          );
        })}
      </div>
    );
  return (
    <Section
      id="todos"
      title={state === "pending" ? t("todos.title") : t("todos.done_title")}
      count={state === "pending" ? pending.length : undefined}
      actions={
        <>
          {state === "pending" && pending.length > 1 && (
            <button className="btn small" onClick={() => onDone("/user/todos/done", t("todos.all_done"))}>
              <Check size={14} /> {t("todos.mark_all")}
            </button>
          )}
          {toggle}
        </>
      }
    >
      {state === "pending" ? rows(pending) : <Q q={done}>{rows}</Q>}
    </Section>
  );
}

/** How far a merge request is from its merge: the checks of its page. A draft says so at once,
 *  the others once their status came. */
function MrReady({ s, draft }: { s?: S["MergeStatus"]; draft: boolean }) {
  const { t } = useTranslation("home");
  if (draft) return <StateOf look={mrLook("opened", true)} />;
  if (!s) return null;
  const { passed, total } = readinessScore(readinessChecks(s));
  const left = total - passed;
  if (s.can_merge) return <StateBadge tone="ok" icon={CircleCheck}>{t("ready.yes")}</StateBadge>;
  return (
    <StateBadge tone="warn" icon={Clock} title={t("ready.passed", { passed, total })}>
      {left > 0 ? t("ready.left", { count: left }) : t("ready.no")}
    </StateBadge>
  );
}

function MrRows({ list, review, status, me }: { list: S["WorkMr"][]; review?: boolean; status?: (m: S["WorkMr"]) => S["MergeStatus"] | undefined; me?: string }) {
  const { t } = useTranslation(["home", "common"]);
  return (
    <div className="list rows">
      {list.map((m) => {
        const s = status?.(m);
        return (
          <div className="item whole-title" key={`${m.project_id}-${m.iid}`}>
            <StateMark look={mrLook("opened", m.draft)} className="row-icon" />
            <div className="grow" style={{ minWidth: 0 }}>
              <div className="row-title">
                {/* with how far it is, that says it is a draft */}
                {m.draft && !status && <span className="draft-tag">{t("common:state.draft")}</span>}
                <Link to={mrUrl(m)} className="ellipsis">
                  {m.title}
                </Link>
              </div>
              <div className="row-meta">
                <span>
                  {m.project_path}!{m.iid}
                </span>
                {me && m.author_username === me ? <span>{t("mrs.by_you")}</span> : <By username={m.author_username} />}
                {me && m.author_username !== me && <span>{t("mrs.assigned")}</span>}
                {review && m.review_state && <span className={isWaiting(m) ? "warn-text" : ""}>{t(`reviews.${m.review_state as "unreviewed"}`, { defaultValue: m.review_state })}</span>}
                {status && <span title={moment(m.updated_at)}>{t("mrs.updated", { when: ago(m.updated_at) })}</span>}
                {/* on a phone, with the facts: the title keeps the row's width */}
                {status && (s || m.draft) && (
                  <span className="narrow-only">
                    <MrReady s={s} draft={m.draft} />
                  </span>
                )}
              </div>
            </div>
            {status ? (
              (s || m.draft) && (
                <span className="hide-narrow">
                  <MrReady s={s} draft={m.draft} />
                </span>
              )
            ) : (
              <span className="row-time" title={moment(m.updated_at)}>
                {ago(m.updated_at)}
              </span>
            )}
          </div>
        );
      })}
    </div>
  );
}

/** Projects shown as cards: two full rows where four fit in one, six where fewer do (`.project-cards-box`). */
const CARDS = { most: 8, fewest: 6 };

/** One of your projects as a card: its picture, where it lives, what it is, how it is
 *  doing (open merge requests, latest pipeline) and how lately it moved. */
function ProjectCard({ p, st }: { p: S["MyProject"]; st?: S["ProjectState"] }) {
  const { t } = useTranslation("home");
  const pf = usePrefetch({ kind: "project", id: p.id, path: p.full_path });
  const slash = p.full_path.lastIndexOf("/");
  return (
    <Link to={`/${p.full_path}`} className="project-card" title={p.full_path} {...pf}>
      <span className="project-card-head">
        <Tile name={p.name} src={p.avatar_url} />
        <span className="grow" style={{ minWidth: 0 }}>
          <span className="project-card-name ellipsis">{p.name}</span>
          <span className="project-card-ns ellipsis">{p.full_path.slice(0, slash)}</span>
        </span>
      </span>
      <span className={`project-card-desc${p.description ? "" : " none"}`}>{p.description || t("projects.no_description")}</span>
      <span className="project-card-foot">
        <Visibility v={p.visibility} />
        <span className="grow" />
        <Stars p={p} />
        <ProjectStateBadges p={p} st={st} plain />
        <span title={moment(p.last_activity_at)}>{ago(p.last_activity_at)}</span>
      </span>
    </Link>
  );
}

/** Your latest active projects, a click away. */
function YourProjects({ q }: { q: UseQueryResult<S["MyProject"][]> }) {
  const { t } = useTranslation("home");
  // the projects page's request
  const states = useMyProjectStates();
  const stateOf = new Map((states.data ?? []).map((s) => [s.project_id, s]));
  const live = q.data?.filter((p) => !p.archived);
  const total = live?.length;
  return (
    <Section
      id="projects"
      title={t("projects.title")}
      count={total}
      actions={
        total != null &&
        total > 0 && (
          <Link className="link-btn small section-link" to="/dashboard/projects">
            {total > CARDS.fewest ? t("projects.all_count", { count: total }) : t("projects.all")} <ArrowRight size={13} />
          </Link>
        )
      }
    >
      <Q q={q}>
        {() =>
          !live || live.length === 0 ? (
            <p className="muted small" style={{ margin: 0 }}>
              <Trans t={t} i18nKey="projects.none" components={{ new: <Link to="/new/project" />, import: <Link to="/import" />, explore: <Link to="/explore" /> }} />
            </p>
          ) : (
            <div className="project-cards-box">
              <div className="project-cards">
                {live.slice(0, CARDS.most).map((p) => (
                  <ProjectCard key={p.id} p={p} st={stateOf.get(p.id)} />
                ))}
              </div>
            </div>
          )
        }
      </Q>
    </Section>
  );
}

/** Home: what waits for you across projects (the first thing in its own card), then
 *  your projects; an administrator has the instance beside them. */
export function Work() {
  const { t } = useTranslation("home");
  const w = useWork();
  const { user } = useSession();
  const qc = useQueryClient();
  const toast = useToast();
  const pending = useQuery({ queryKey: ["todos", "pending"], queryFn: () => api.get<S["Todo"][]>(`/user/todos?state=pending`) });
  // the parts you know that are broken now
  const broken = useQuery(yourBroken);
  // asked for with the rest, not once the lists are in: they show together
  const projects = useMyProjects();
  const admin = !!user?.is_admin;
  // yours and those assigned to you, once each
  const mine = useMemo(() => {
    const d = w.data;
    if (!d) return [];
    const all = [...d.your_merge_requests, ...d.assigned_merge_requests];
    return all.filter((m, i) => all.findIndex((x) => x.project_id === m.project_id && x.iid === m.iid) === i);
  }, [w.data]);
  const statuses = useQueries({
    queries: mine.slice(0, STATUS_LIMIT).map((m) => ({
      // the key of the merge request's page: one request for both
      queryKey: ["mr", m.project_id, m.iid, "status"],
      queryFn: () => api.get<S["MergeStatus"]>(`/projects/${m.project_id}/merge_requests/${m.iid}/merge_status`),
      staleTime: 30_000,
    })),
  });
  const statusOf = (m: S["WorkMr"]) => {
    const i = mine.indexOf(m);
    return i >= 0 && i < STATUS_LIMIT ? statuses[i]?.data : undefined;
  };
  const done = async (path: string, msg: string) => {
    try {
      await api.post(path);
      toast.ok(msg);
    } catch (e) {
      toast.error(e);
    }
    qc.invalidateQueries({ queryKey: ["todos"] });
    qc.invalidateQueries({ queryKey: ["work"] });
    // a to-do done reads its notifications: the bell follows
    qc.invalidateQueries({ queryKey: ["inbox"] });
  };
  const waiting = useWaiting(broken);
  // the card needs them all: shown once, in place, rather than moving the page when the last arrives
  const all = {
    isLoading: w.isLoading || pending.isLoading || waiting,
    error: w.error ?? pending.error,
    data: w.data && pending.data ? { d: w.data, todos: pending.data, wrong: broken.data ?? [] } : undefined,
  };
  return (
    <div className="page stack list-page work-page">
      <ListHead title={t("title")} sub={t("sub")} />
      <div className={`work-layout${admin ? "" : " solo"}`}>
        <div className="stack work-main">
          <Q q={all}>
            {({ d, todos, wrong }) => {
              const queue = queueOf(d, todos, wrong);
              const waiting = d.review_requests.filter(isWaiting);
              const reviewed = d.review_requests.filter((m) => !isWaiting(m));
              // no to-do but other things: the to-dos go last, in a line
              const others = wrong.length > 0 || d.review_requests.length > 0 || mine.length > 0 || d.assigned_issues.length > 0;
              const quiet = todos.length === 0 && others;
              const todoSection = <Todos pending={todos} onDone={done} quiet={quiet} clear={todos.length === 0 && !others} />;
              return (
                <>
                  {queue.length > 0 && <NextCard queue={queue} onDone={(todo) => done(`/user/todos/${todo.id}/done`, t("todos.done"))} />}
                  {waiting.length > 0 && (
                    <Section id="reviews" title={t("reviews.title")} count={waiting.length}>
                      <MrRows list={waiting} review />
                    </Section>
                  )}
                  {!quiet && todoSection}
                  {mine.length > 0 && (
                    <Section id="mrs" title={t("mrs.title")} count={mine.length}>
                      <MrRows list={mine} status={statusOf} me={user?.username} />
                    </Section>
                  )}
                  {d.assigned_issues.length > 0 && (
                    <Section id="issues" title={t("issues.title")} count={d.assigned_issues.length}>
                      <div className="list rows">
                        {d.assigned_issues.map((i) => (
                          <div className="item whole-title" key={`${i.project_id}-${i.iid}`}>
                            <span className="row-icon ic-ok">
                              <CircleDot size={16} />
                            </span>
                            <div className="grow" style={{ minWidth: 0 }}>
                              <div className="row-title">
                                <Link to={`/${i.project_path}/-/issues/${i.iid}`} className="ellipsis">
                                  {i.title}
                                </Link>
                              </div>
                              <div className="row-meta">
                                <span>
                                  {i.project_path}#{i.iid}
                                </span>
                                <By username={i.author_username} />
                              </div>
                            </div>
                            <span className="row-time">{ago(i.updated_at)}</span>
                          </div>
                        ))}
                      </div>
                    </Section>
                  )}
                  {reviewed.length > 0 && (
                    <Section id="reviewed" title={t("reviews.done_title")} count={reviewed.length}>
                      <MrRows list={reviewed} review />
                    </Section>
                  )}
                  {quiet && todoSection}
                  <YourProjects q={projects} />
                </>
              );
            }}
          </Q>
        </div>
        {admin && (
          <aside className="repo-about work-side" aria-label={t("instance.label")}>
            <InstanceCard />
          </aside>
        )}
      </div>
    </div>
  );
}
