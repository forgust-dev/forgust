import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { createPortal } from "react-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery } from "../api/query";
import { ArrowRight, CalendarDays, GitBranch, GitCommitHorizontal, Lock, ShieldAlert, ShieldCheck, Tag, Timer } from "lucide-react";
import { api, isFullSha, type S } from "../api/client";
import { ago, inLocale } from "../words";
import { fetchers, keys } from "../prefetch";
import { Avatar, When } from "./ui";
import { LabelList } from "./labels";
import { Lasted, StatusIcon, isActive, sourceWord, statusWord } from "../pages/project/ci/Status";
import { signatureText } from "../pages/project/Signatures";
import { StateMark, StateOf, issueLook, mrLook } from "./states";

type Item = { kind: "mr" | "issue" | "pipeline" | "job"; path: string; iid: number };
type Target =
  | Item
  | { kind: "user"; username: string }
  | { kind: "commit"; path: string; sha: string }
  | { kind: "branch"; path: string; name: string }
  | { kind: "signature"; v: S["Verification"] };

const KINDS: Record<string, Item["kind"]> = { merge_requests: "mr", issues: "issue", pipelines: "pipeline", jobs: "job" };

/**
 * What a link points at: a merge request, issue, pipeline or job of a project
 * (`/<path>/-/<kind>/<n>`, its sub-pages too), or a person (links marked as
 * such: `/<name>` is also a group's or a project's path).
 */
function targetOf(a: HTMLAnchorElement): Target | null {
  const url = new URL(a.href, location.origin);
  if (url.origin !== location.origin) return null;
  // the page's own tabs and navigation say where they lead already
  if (a.closest(".tabs, nav, .breadcrumbs, .hover-card, [role=tablist]")) return null;
  const m = url.pathname.match(/^\/(.+?)\/-\/(merge_requests|issues|pipelines|jobs)\/(\d+)(\/[a-z_]*)?\/?$/);
  if (m) {
    const here = location.pathname.match(/^\/(.+?)\/-\/(merge_requests|issues|pipelines|jobs)\/(\d+)/);
    if (here && here[1] === m[1] && here[2] === m[2] && here[3] === m[3]) return null;
    return { kind: KINDS[m[2]], path: decodeURIComponent(m[1]), iid: Number(m[3]) };
  }
  const c = url.pathname.match(/^\/(.+?)\/-\/commit\/([0-9a-f]{7,64})\/?$/);
  if (c) {
    // a commit list already shows what the card would
    if (location.pathname.startsWith(`/${c[1]}/-/commit/${c[2]}`) || a.closest(".commit-row")) return null;
    return { kind: "commit", path: decodeURIComponent(c[1]), sha: c[2] };
  }
  // branch chips (merge requests, pipelines): their link is the ref alone, while
  // other tree links may also be a folder
  const b = a.classList.contains("ref-chip") ? url.pathname.match(/^\/(.+?)\/-\/tree\/(.+)$/) : null;
  if (b) return { kind: "branch", path: decodeURIComponent(b[1]), name: decodeURIComponent(b[2]) };
  if (a.classList.contains("user-mention") || a.classList.contains("user-link")) {
    const u = url.pathname.match(/^\/([^/]+)\/?$/);
    if (u) return { kind: "user", username: decodeURIComponent(u[1]) };
  }
  return null;
}

/** Links that may get a card (targetOf decides), and signature badges (their check in `data-signature`). */
const SELECTOR = "a[href], [data-signature]";

/** What an element shows a card for: a link's target, or a signature badge's check. */
function cardOf(el: HTMLElement): Target | null {
  if (el.dataset.signature) {
    try {
      return { kind: "signature", v: JSON.parse(el.dataset.signature) };
    } catch {
      return null;
    }
  }
  return el instanceof HTMLAnchorElement ? targetOf(el) : null;
}
const SHOW_MS = 350;
const HIDE_MS = 200;
const TIP_MS = 300;

/** How far a tip keeps from its element, and from the edges of the window. */
const TIP_GAP = 6;
const TIP_EDGE = 8;

/**
 * A plain tooltip, styled like the cards: for the `title` of anything that has no card.
 * Above its element, below it when there is no room above, or beside it when asked; centered
 * on it, but always whole in the window: measured before it shows, then pushed in from an edge.
 */
function Tip({ text, rect, side }: { text: string; rect: DOMRect; side?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const [style, setStyle] = useState<CSSProperties>({ left: 0, top: 0, visibility: "hidden" });
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    const vw = document.documentElement.clientWidth;
    const vh = document.documentElement.clientHeight;
    const clamp = (v: number, size: number, max: number) => Math.max(TIP_EDGE, Math.min(v, max - size - TIP_EDGE));
    if (side === "right" && rect.right + TIP_GAP + 2 + w <= vw - TIP_EDGE) {
      setStyle({ left: rect.right + TIP_GAP + 2, top: clamp(rect.top + rect.height / 2 - h / 2, h, vh) });
      return;
    }
    const above = rect.top - TIP_GAP - h >= TIP_EDGE || rect.bottom + TIP_GAP + h > vh - TIP_EDGE;
    setStyle({ left: clamp(rect.left + rect.width / 2 - w / 2, w, vw), top: above ? rect.top - TIP_GAP - h : rect.bottom + TIP_GAP });
  }, [text, rect, side]);
  return createPortal(
    <div ref={ref} className="tip" role="tooltip" style={style}>
      {text}
    </div>,
    document.body,
  );
}

/** The side an element, or the part of the page it is in, asks its tips to show on (`data-tip-side`). */
function tipSide(el: Element) {
  return el.closest("[data-tip-side]")?.getAttribute("data-tip-side") ?? undefined;
}

/**
 * Focus asks for a tip or a card only when it came from the keyboard: a click
 * focuses what it hits, and a menu or popover that closes hands the focus back
 * to its button, with the pointer elsewhere and nothing to end the tip.
 */
function byKeyboard(e: Event, el: Element) {
  return e.type !== "focusin" || el.matches(":focus-visible");
}

/**
 * Whether the element still asks for its tip or card when the delay ends: on
 * the page, and under the pointer or focused from the keyboard. Not one that
 * went away meanwhile (a click that navigated, a menu that closed): its tip
 * would show in a corner with nothing to end it.
 */
function wanted(el: Element) {
  return el.isConnected && el.matches(":hover, :focus-visible");
}

/**
 * Asks for the tip or the card of what the pointer comes onto, when it is the
 * pointer that moved: a page that changes under a still one (Back, which leaves
 * it on the row that was clicked; a list that refreshes) opens nothing by
 * itself. The browser says `mouseover` for both, and `mousemove` for a move
 * alone: what the pointer is on waits for it. The wheel counts as a move.
 */
function onPointer(ask: (e: Event) => void) {
  let over: Event | null = null;
  let wheeled = -Infinity;
  const moved = () => {
    if (over) ask(over);
    over = null;
  };
  const arrived = (e: Event) => {
    over = e;
    if (performance.now() - wheeled < 400) moved();
  };
  const wheel = () => void (wheeled = performance.now());
  document.addEventListener("mouseover", arrived);
  document.addEventListener("mousemove", moved);
  document.addEventListener("wheel", wheel, { passive: true });
  return () => {
    document.removeEventListener("mouseover", arrived);
    document.removeEventListener("mousemove", moved);
    document.removeEventListener("wheel", wheel);
  };
}

/**
 * Plain tooltips: an element's `title` shows in a styled tip instead of the
 * browser's, after a short delay. The title moves to `data-title` (and to
 * `aria-label` when the element has no text of its own, so screen readers
 * keep it).
 */
function useTips() {
  const [tip, setTip] = useState<{ text: string; rect: DOMRect; side?: string } | null>(null);
  const t = useRef<number | undefined>(undefined);
  useEffect(() => {
    const enter = (e: Event) => {
      const el = (e.target as Element | null)?.closest?.("[title], [data-title]") as HTMLElement | SVGElement | null;
      // a signature badge's title is for when there are no cards: here its card shows
      if (!el || el.closest(".hover-card, [data-signature]")) return;
      if (el instanceof HTMLAnchorElement && targetOf(el)) return;
      if (!byKeyboard(e, el)) return;
      const title = el.getAttribute("title");
      if (title) {
        el.setAttribute("data-title", title);
        el.removeAttribute("title");
        if (!el.getAttribute("aria-label") && !el.textContent?.trim()) el.setAttribute("aria-label", title);
      }
      const text = el.getAttribute("data-title");
      if (!text) return;
      clearTimeout(t.current);
      t.current = window.setTimeout(() => wanted(el) && setTip({ text, rect: el.getBoundingClientRect(), side: tipSide(el) }), TIP_MS);
    };
    const leave = (e: Event) => {
      const el = (e.target as Element | null)?.closest?.("[data-title]");
      if (!el) return;
      // moving between the element's own parts keeps the tip
      const to = (e as MouseEvent).relatedTarget as Node | null;
      if (to && el.contains(to)) return;
      clearTimeout(t.current);
      setTip(null);
    };
    const close = () => {
      clearTimeout(t.current);
      setTip(null);
    };
    const still = onPointer(enter);
    document.addEventListener("mouseout", leave);
    document.addEventListener("focusin", enter);
    document.addEventListener("focusout", leave);
    document.addEventListener("mousedown", close);
    // a click focuses what it hits (a tip is asked for again) and may remove it
    // (a link that navigates): no `mouseout` or `focusout` follows, so it ends here
    document.addEventListener("click", close, true);
    // so does a key: Esc may close the window it is in, which keeps that key for itself
    document.addEventListener("keydown", close, true);
    window.addEventListener("scroll", close, true);
    window.addEventListener("popstate", close);
    return () => {
      document.removeEventListener("click", close, true);
      still();
      document.removeEventListener("mouseout", leave);
      document.removeEventListener("focusin", enter);
      document.removeEventListener("focusout", leave);
      document.removeEventListener("mousedown", close);
      document.removeEventListener("keydown", close, true);
      window.removeEventListener("scroll", close, true);
      window.removeEventListener("popstate", close);
    };
  }, []);
  return tip;
}

/**
 * Cards on hover (or keyboard focus) for merge requests, issues, pipelines, jobs,
 * commits, branches and people:
 * title, state, branches or author, instead of a bare tooltip. One listener for
 * the whole app, so links inside server-rendered Markdown get them too.
 */
export function HoverCards() {
  const tip = useTips();
  const [card, setCard] = useState<{ target: Target; rect: DOMRect } | null>(null);
  const showT = useRef<number | undefined>(undefined);
  const hideT = useRef<number | undefined>(undefined);
  const over = useRef(false);

  useEffect(() => {
    const enter = (e: Event) => {
      const on = e.target as Element | null;
      const a = on?.closest?.(SELECTOR) as HTMLElement | null;
      if (!a || !byKeyboard(e, a)) return;
      // a title whose link covers its row (a branch's commits): its card is for who points at its words
      if (on === a && e.type !== "focusin" && a.matches(".leads .flow-name")) return;
      const target = cardOf(a);
      if (!target) return;
      clearTimeout(hideT.current);
      clearTimeout(showT.current);
      // the native tooltip would cover the card
      if (a.title) {
        a.dataset.title = a.title;
        a.removeAttribute("title");
      }
      showT.current = window.setTimeout(() => wanted(a) && setCard({ target, rect: a.getBoundingClientRect() }), SHOW_MS);
    };
    const leave = (e: Event) => {
      const a = (e.target as Element | null)?.closest?.(SELECTOR);
      if (!a) return;
      clearTimeout(showT.current);
      hideT.current = window.setTimeout(() => !over.current && setCard(null), HIDE_MS);
    };
    // a card taken away under the pointer gets no mouseleave: the pointer is off it
    const close = () => {
      clearTimeout(showT.current);
      over.current = false;
      setCard(null);
    };
    // a scroll moves an open card off its link, so it goes; a card about to show
    // stays pending (scrolling a link under a still pointer, or into view first),
    // and reads the link's position when it shows
    const scrolled = () => {
      over.current = false;
      setCard(null);
    };
    const key = (e: KeyboardEvent) => e.key === "Escape" && close();
    const still = onPointer(enter);
    document.addEventListener("mouseout", leave);
    document.addEventListener("focusin", enter);
    document.addEventListener("focusout", leave);
    document.addEventListener("keydown", key);
    // a click navigates (and focuses the link, which asks for its card again):
    // the card goes, shown or about to be, wherever the link ends up
    document.addEventListener("click", close, true);
    window.addEventListener("scroll", scrolled, true);
    window.addEventListener("popstate", close);
    return () => {
      document.removeEventListener("click", close, true);
      still();
      document.removeEventListener("mouseout", leave);
      document.removeEventListener("focusin", enter);
      document.removeEventListener("focusout", leave);
      document.removeEventListener("keydown", key);
      window.removeEventListener("scroll", scrolled, true);
      window.removeEventListener("popstate", close);
    };
  }, []);

  if (!card) return tip && <Tip text={tip.text} rect={tip.rect} side={tip.side} />;
  const width = 340;
  const left = Math.max(8, Math.min(card.rect.left, window.innerWidth - width - 8));
  const below = card.rect.bottom + 8 + 180 < window.innerHeight;
  const style = below ? { left, top: card.rect.bottom + 6, width } : { left, bottom: window.innerHeight - card.rect.top + 6, width };
  return createPortal(
    <div
      className="hover-card"
      role="tooltip"
      style={style}
      onMouseEnter={() => {
        over.current = true;
        clearTimeout(hideT.current);
      }}
      onMouseLeave={() => {
        over.current = false;
        setCard(null);
      }}
    >
      {card.target.kind === "signature" ? (
        <SignatureCard v={card.target.v} />
      ) : card.target.kind === "user" ? (
        <UserCard username={card.target.username} />
      ) : card.target.kind === "commit" ? (
        <CommitCard path={card.target.path} sha={card.target.sha} />
      ) : card.target.kind === "branch" ? (
        <BranchCard path={card.target.path} name={card.target.name} />
      ) : card.target.kind === "pipeline" || card.target.kind === "job" ? (
        <CiCard of={card.target} />
      ) : (
        <ItemCard of={card.target as Item & { kind: "mr" | "issue" }} />
      )}
    </div>,
    document.body,
  );
}

function Loading() {
  const { t } = useTranslation();
  return <div className="hover-card-body faint small">{t("loading")}</div>;
}

function Unavailable() {
  const { t } = useTranslation("search");
  return <div className="hover-card-body faint small">{t("card.unavailable")}</div>;
}

/** A pipeline (status, title, ref, columns) or a job (status, pipeline, runner). */
function CiCard({ of }: { of: Item }) {
  const { t } = useTranslation(["search", "common"]);
  const { pid, error: projectError } = useProjectId(of.path);
  const pipeline = useQuery({
    queryKey: ["pipeline", pid, of.iid],
    queryFn: () => api.get<S["PipelineDetail"]>(`/projects/${pid}/pipelines/${of.iid}`),
    enabled: of.kind === "pipeline" && !!pid,
    staleTime: 15_000,
  });
  const job = useQuery({
    queryKey: ["job", pid, of.iid],
    queryFn: () => api.get<S["JobDetail"]>(`/projects/${pid}/jobs/${of.iid}`),
    enabled: of.kind === "job" && !!pid,
    staleTime: 15_000,
  });
  if (projectError || pipeline.error || job.error) return <Unavailable />;
  if (of.kind === "pipeline") {
    const p = pipeline.data;
    if (!p) return <Loading />;
    const live = p.jobs.filter((j) => !j.retried);
    return (
      <div className="hover-card-body">
        <div className="hover-card-top">
          <span className="hover-card-status">
            <StatusIcon status={p.status} size={15} /> {statusWord(p.status)}
          </span>
          <span className="faint mono small">
            {t("card.pipeline", { project: of.path, iid: of.iid })}
          </span>
        </div>
        {p.commit_title && (
          <div className="hover-card-title">
            <span>{p.commit_title}</span>
          </div>
        )}
        <div className="hover-card-refs">
          {p.tag ? <Tag size={12} className="faint" /> : <GitBranch size={12} className="faint" />}
          <span className="ref-chip small">{p.ref}</span>
          <code className="small faint">{p.sha.slice(0, 8)}</code>
        </div>
        <div className="hover-card-columns">
          {p.columns.map((depth) => {
            const jobs = live.filter((j) => j.depth === depth);
            const failed = jobs.some((j) => j.status === "failed" && !j.allow_failure);
            const st = failed ? "failed" : jobs.every((j) => j.status === "success" || j.status === "skipped") ? "success" : (jobs[0]?.status ?? "created");
            return (
              <span key={depth} className="small">
                <StatusIcon status={st} size={12} />
              </span>
            );
          })}
        </div>
        <div className="hover-card-meta faint small">
          <Trans
            t={t}
            i18nKey="card.started"
            count={live.length}
            values={{ source: sourceWord(p.source), who: p.username ?? t("card.someone"), when: ago(p.created_at) }}
            components={{ time: <When on={p.duration != null} />, icon: <Timer size={11} />, lasted: <Lasted of={p} /> }}
          />
        </div>
      </div>
    );
  }
  const j = job.data;
  if (!j) return <Loading />;
  return (
    <div className="hover-card-body">
      <div className="hover-card-top">
        <span className="hover-card-status">
          <StatusIcon status={j.status} size={15} allowFailure={j.allow_failure} /> {statusWord(j.status)}
        </span>
        <span className="faint mono small">
          {t("card.job", { project: of.path, iid: of.iid })}
        </span>
      </div>
      <div className="hover-card-title">
        <span>{j.name}</span>
      </div>
      <div className="hover-card-refs">
        <span className="small faint">{t("card.in_pipeline", { iid: j.pipeline_iid })}</span>
        <span className="ref-chip small">{j.ref}</span>
      </div>
      <div className="hover-card-meta faint small">
        {j.duration != null ? (
          <Trans t={t} i18nKey={isActive(j.status) ? "card.running" : "card.ran"} components={{ lasted: <Lasted of={j} /> }} />
        ) : (
          t("card.created", { when: ago(j.created_at) })
        )}
        {j.runner_description && ` · ${t("card.on_runner", { runner: j.runner_description })}`}
        {j.failure_reason && ` · ${t(`common:failure.${j.failure_reason as "script_failure"}`, { defaultValue: j.failure_reason.replace(/_/g, " ") })}`}
      </div>
    </div>
  );
}

function ItemCard({ of }: { of: { kind: "mr" | "issue"; path: string; iid: number } }) {
  const { t } = useTranslation("search");
  const { pid, error: projectError } = useProjectId(of.path);
  const mr = useQuery({ queryKey: pid ? keys.mr(pid, of.iid) : ["none"], queryFn: () => fetchers.mr(pid!, of.iid), enabled: of.kind === "mr" && !!pid, staleTime: 30_000 });
  const issue = useQuery({
    queryKey: ["issue", pid, of.iid],
    queryFn: () => api.get<S["IssueDetail"]>(`/projects/${pid}/issues/${of.iid}`),
    enabled: of.kind === "issue" && !!pid,
    staleTime: 30_000,
  });
  if (projectError || mr.error || issue.error) return <Unavailable />;
  if (of.kind === "mr") {
    const m = mr.data;
    if (!m) return <Loading />;
    return (
      <div className="hover-card-body">
        <div className="hover-card-top">
          <StateOf look={mrLook(m.state, m.draft)} />
          <span className="faint mono small">
            {of.path}!{of.iid}
          </span>
        </div>
        <div className="hover-card-title">
          <StateMark look={mrLook(m.state, m.draft)} size={15} />
          <span>{m.title}</span>
        </div>
        <div className="hover-card-refs">
          <span className="ref-chip small">{m.source_branch}</span>
          <ArrowRight size={12} className="faint" />
          <span className="ref-chip small">{m.target_branch}</span>
        </div>
        {m.labels.length > 0 && <LabelList labels={m.labels} />}
        <div className="hover-card-meta faint small">
          {t("card.mr_opened", { who: m.author_username ?? m.imported_author ?? "ghost", when: ago(m.created_at) })}
          {m.versions[0] && ` · ${t("card.files", { count: m.versions[0].files_count, added: m.versions[0].additions, removed: m.versions[0].deletions })}`}
          {m.approvals.length > 0 && ` · ${t("card.approvals", { count: m.approvals.length })}`}
        </div>
      </div>
    );
  }
  const i = issue.data;
  if (!i) return <Loading />;
  return (
    <div className="hover-card-body">
      <div className="hover-card-top">
        <StateOf look={issueLook(i.state)} />
        <span className="faint mono small">
          {of.path}#{of.iid}
        </span>
      </div>
      <div className="hover-card-title">
        <StateMark look={issueLook(i.state)} size={15} />
        <span>{i.title}</span>
      </div>
      {i.labels.length > 0 && <LabelList labels={i.labels} />}
      <div className="hover-card-meta faint small">
        {t("card.issue_opened", { who: i.author_username ?? i.imported_author ?? "ghost", when: ago(i.created_at) })}
        {i.notes_count > 0 && ` · ${t("card.comments", { count: i.notes_count })}`}
        {i.assignees.length > 0 && ` · ${t("card.assigned", { people: i.assignees.map((a) => a.username).join(", ") })}`}
      </div>
    </div>
  );
}

/** A commit's signature: verified or not and why, whose key, and which. */
function SignatureCard({ v }: { v: S["Verification"] }) {
  const { t } = useTranslation(["search", "common"]);
  const ok = v.verification_status === "verified";
  return (
    <div className="hover-card-body">
      <div className="hover-card-top">
        <span className="hover-card-status">
          {ok ? <ShieldCheck size={15} className="ic-ok" /> : <ShieldAlert size={15} className="ic-warn" />} {t(ok ? "common:signature.verified" : "common:signature.unverified")}
        </span>
        <span className="faint small">{t("card.signature", { type: v.signature_type })}</span>
      </div>
      <div className="small">{signatureText(v)}</div>
      {v.signer && (
        <div className="hover-card-refs">
          <Avatar name={v.signer} username={v.signer} />
          <span className="small">{t("card.key_of", { name: v.signer })}</span>
        </div>
      )}
      {v.key_fingerprint && <div className="hover-card-meta faint small mono hover-card-key">{v.key_fingerprint}</div>}
    </div>
  );
}

function UserCard({ username }: { username: string }) {
  const { t } = useTranslation("search");
  const q = useQuery({ queryKey: ["profile", username], queryFn: () => api.get<S["Profile"]>(`/users/${encodeURIComponent(username)}`), staleTime: 60_000 });
  if (q.error) return <Unavailable />;
  const p = q.data;
  if (!p) return <Loading />;
  return (
    <div className="hover-card-body hover-card-user">
      <Avatar name={p.name || p.username} username={p.username} />
      <div style={{ minWidth: 0 }}>
        <div className="hover-card-title">
          <span>{p.name || p.username}</span>
        </div>
        <div className="faint small">@{p.username}</div>
        <div className="hover-card-meta faint small">
          <CalendarDays size={12} /> {t("card.member_since", { when: inLocale(new Date(p.member_since), { month: "long", year: "numeric" }) })}
        </div>
      </div>
    </div>
  );
}

/** How long ago, from a commit's own time (seconds since 1970). */
const agoAt = (time: number) => ago(new Date(time * 1000).toISOString());

function useProjectId(path: string) {
  const project = useQuery({ queryKey: keys.pathResolve(path), queryFn: () => fetchers.pathResolve(path), staleTime: 60_000 });
  return { pid: project.data?.kind === "project" ? project.data.id : undefined, error: project.error };
}

/** The latest pipeline of a commit, if it has one. */
function CommitPipeline({ pid, sha }: { pid: number; sha: string }) {
  const { t } = useTranslation("search");
  const q = useQuery({
    queryKey: ["commit-status", pid, sha],
    queryFn: () => api.get<S["CommitStatus"][]>(`/projects/${pid}/commit_statuses?shas=${sha}`),
    enabled: isFullSha(sha),
    staleTime: 15_000,
  });
  const st = q.data?.[0];
  if (!st) return null;
  return (
    <span className="small">
      <StatusIcon status={st.status} size={12} /> {t("card.pipeline_status", { iid: st.pipeline_iid, status: statusWord(st.status).toLowerCase() })}
    </span>
  );
}

/** A commit: subject, the start of its message, author, when, how much it changes, its pipeline. */
function CommitCard({ path, sha }: { path: string; sha: string }) {
  const { t } = useTranslation("search");
  const { pid, error } = useProjectId(path);
  const q = useQuery({
    queryKey: ["commit", pid, sha],
    queryFn: () => api.get<S["CommitInfo"]>(`/projects/${pid}/repository/commits/${sha}`),
    enabled: !!pid,
    staleTime: 300_000,
  });
  const { data: totals } = useQuery({
    queryKey: ["commit-totals", pid, sha],
    queryFn: () => api.get<S["Diff"]>(`/projects/${pid}/repository/commits/${sha}/diff?limit=1`),
    enabled: !!pid,
    staleTime: 300_000,
  });
  if (error || q.error) return <Unavailable />;
  const c = q.data;
  if (!c) return <Loading />;
  const body = c.body.trim().split("\n").slice(0, 3).join(" ");
  return (
    <div className="hover-card-body">
      <div className="hover-card-top">
        <span className="faint small">
          <GitCommitHorizontal size={13} /> {t("card.commit")}
        </span>
        <span className="faint mono small">
          {path}@{c.id.slice(0, 8)}
        </span>
      </div>
      <div className="hover-card-title">
        <span>{c.subject}</span>
      </div>
      {body && <div className="small muted hover-card-excerpt">{body.length > 180 ? `${body.slice(0, 180)}…` : body}</div>}
      <div className="hover-card-refs">{pid && <CommitPipeline pid={pid} sha={c.id} />}</div>
      <div className="hover-card-meta faint small">
        {t("card.authored", { who: c.author.username ?? c.author.name, when: agoAt(c.author.time) })}
        {c.parents.length > 1 && ` · ${t("card.merge_commit")}`}
        {!!totals?.total_files && ` · ${t("card.changed", { count: totals.total_files, added: totals.additions, removed: totals.deletions })}`}
      </div>
    </div>
  );
}

/** A branch: its last commit and pipeline, default or protected. */
function BranchCard({ path, name }: { path: string; name: string }) {
  const { t } = useTranslation("search");
  const { pid, error } = useProjectId(path);
  const q = useQuery({
    queryKey: ["branch", pid, name],
    queryFn: () => api.get<S["BranchDto"][]>(`/projects/${pid}/repository/branches?search=${encodeURIComponent(name)}&per_page=50`),
    enabled: !!pid,
    staleTime: 15_000,
  });
  if (error || q.error) return <Unavailable />;
  if (!q.data) return <Loading />;
  const b = q.data.find((x) => x.name === name);
  if (!b) {
    return (
      <div className="hover-card-body">
        <div className="hover-card-title">
          <GitBranch size={14} className="faint" /> <span>{name}</span>
        </div>
        <div className="hover-card-meta faint small">{t("card.branch_gone")}</div>
      </div>
    );
  }
  return (
    <div className="hover-card-body">
      <div className="hover-card-top">
        <span className="faint small">
          <GitBranch size={13} />{" "}
          <Trans t={t} i18nKey="card.branch" components={{ default: <When on={b.default} />, protected: <When on={b.protected} />, icon: <Lock size={11} /> }} />
        </span>
        <span className="faint mono small">{path}</span>
      </div>
      <div className="hover-card-title">
        <span className="mono">{b.name}</span>
      </div>
      {b.commit && (
        <>
          <div className="hover-card-refs">
            <code className="small faint">{b.commit.id.slice(0, 8)}</code>
            <span className="small ellipsis">{b.commit.subject}</span>
          </div>
          <div className="hover-card-refs">{pid && <CommitPipeline pid={pid} sha={b.commit.id} />}</div>
          <div className="hover-card-meta faint small">
            {t("card.committed", { who: b.commit.author_name, when: agoAt(b.commit.committed_at) })}
          </div>
        </>
      )}
    </div>
  );
}

