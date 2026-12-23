import { useEffect, useMemo, useState } from "react";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router-dom";
import { queryOptions, keepPreviousData, useQuery, useQueryClient } from "../../api/query";
import { ChevronDown, ChevronRight, ShieldAlert, ShieldCheck } from "lucide-react";
import { api, qs, refLink, type S } from "../../api/client";
import { ago, listed, until } from "../../words";
import { Empty, FilterTabs, ListHead, PathCode, Q, SearchField, useDebounced, useListed } from "../../components/ui";
import { DecisionCard, useTriageDecision } from "./decisions";
import { Select } from "../../components/controls";
import { glideTo } from "../../shell/scroll";
import { useAct } from "../../shell/toast";
import { BlockFaces, BlockName, withLogos } from "./blockMark";
import { blockTo } from "./blocks";
import type { Ctx } from "./Project";
import { SeverityBadge } from "./severity";

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "security");

const KINDS = ["sast", "secret_detection", "dependency_scanning", "container_scanning"] as const;
/** What a report type is called. */
const kindName = (k: string) => say(`kind.${k as "sast"}`, { defaultValue: k });

const SEVERITIES = ["critical", "high", "medium", "low", "info", "unknown"] as const;
/** Which findings the list shows (`?state=`): the open ones unless asked otherwise. */
const STATES = ["detected", "dismissed", "resolved", "all"] as const;

const REASONS = ["false_positive", "acceptable_risk", "used_in_tests", "mitigating_control", "not_applicable"] as const;

type Finding = S["Finding"];

/** The page's emphasized card: the critical and high findings to triage (useTriageDecision). */
function Triage({ ctx, counts, open, onOpen }: { ctx: Ctx; counts: S["SecurityCounts"]; open?: Finding[]; onOpen: (f: Finding) => void }) {
  const { decision } = useTriageDecision(ctx, counts, open, onOpen);
  return decision && <DecisionCard d={decision} />;
}

/**
 * No scan yet: how findings come here. The built-in scanners first (a click away
 * for maintainers, or already on), then the reports of the project's own jobs.
 */
function NoScanYet({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("security");
  // the settings page's request
  const q = useQuery({ queryKey: ["scanning", ctx.p.id], queryFn: () => api.get<S["ScanningStatus"]>(`/projects/${ctx.p.id}/security/scanning`), retry: false });
  const s = q.data;
  const what = listed((s?.available ?? []).map((k) => t(`scans.${k as "sast"}`, { defaultValue: k })));
  const hours = s?.interval_hours;
  const every = hours === 24 ? t("no_scan.every_day") : hours === 1 ? t("no_scan.every_hour") : hours ? t("no_scan.every_hours", { hours }) : null;
  return (
    <Empty>
      <div className="no-scan">
        <ShieldAlert size={26} className="faint" aria-hidden />
        <h2>{t("no_scan.title")}</h2>
        {s?.enabled ? (
          <p>{s.next_run_at ? t("no_scan.on_next", { when: until(s.next_run_at) }) : t("no_scan.on")}</p>
        ) : s?.instance_enabled && what ? (
          <>
            <p>
              {every ? t("no_scan.can_every", { every, what }) : t("no_scan.can", { what })}
              {!ctx.p.can_admin && ` ${t("no_scan.ask")}`}
            </p>
            {ctx.p.can_admin && (
              <Link className="btn primary" to={`${ctx.web}/-/settings/automation#security-scanning`}>
                <ShieldCheck size={15} /> {t("no_scan.turn_on")}
              </Link>
            )}
          </>
        ) : null}
        <p className="small">
          <Trans t={t} i18nKey="no_scan.reports" components={{ code: <code /> }} />
        </p>
      </div>
    </Empty>
  );
}

/** A finding in a list: a toggle (severity, title) and what it is about; beside them, the block of
 *  the Smart View it is in and who knows it (`block`). */
function FindingRow({ ctx, f, open, onToggle, struck, block }: { ctx: Ctx; f: Finding; open: boolean; onToggle: () => void; struck?: boolean; block?: S["MapBlock"] }) {
  const { t } = useTranslation("security");
  return (
    <div className="list-group" id={`finding-${f.id}`}>
      <div className="item finding-row">
        <button type="button" className="finding-toggle" aria-expanded={open} onClick={onToggle}>
          {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
          <SeverityBadge severity={f.severity} />
          <span className={`finding-title${struck ? " struck" : ""}`}>{f.title}</span>
        </button>
        <span className="row-meta small finding-meta">
          <span className="pill">{kindName(f.report_type)}</span>
          <Where ctx={ctx} f={f} />
          <span>{f.scanner}</span>
          {f.state === "dismissed" && <span className="faint">{f.dismissed_by ? t("row.dismissed_by", { name: f.dismissed_by }) : t("row.dismissed_by_someone")}</span>}
          {f.state === "resolved" && f.resolved_at && <span className="ok-text">{t("row.fixed", { when: ago(f.resolved_at) })}</span>}
          <span className="faint">{t("row.first_seen", { when: ago(f.first_seen_at) })}</span>
        </span>
        {block && (
          <span className="finding-block">
            <BlockName b={block} to={blockTo(ctx.web, block.id)} />
            <BlockFaces b={block} max={2} />
          </span>
        )}
      </div>
      {open && <FindingDetail ctx={ctx} id={f.id} />}
    </div>
  );
}

/** Where a finding is, as facts of its line (`.row-meta`): file and lines (linked to the code), or
 *  its package and the file or the image that names it. */
function Where({ ctx, f }: { ctx: Ctx; f: Finding }) {
  const { t } = useTranslation("security");
  const ref = ctx.p.default_branch ?? "main";
  if (f.report_type === "dependency_scanning" && f.package_name) {
    return (
      <>
        <span>
          <span className="mono">
            {f.package_name}@{f.package_version ?? "?"}
          </span>
          {f.fixed_version && <span className="ok-text"> {t("row.fixed_in", { version: f.fixed_version })}</span>}
        </span>
        {f.file && <span className="faint">{f.file}</span>}
      </>
    );
  }
  if (f.report_type === "container_scanning") {
    return (
      <>
        <span className="mono">{f.image}</span>
        <span className="mono">
          {f.package_name}@{f.package_version}
          {f.fixed_version && <span className="ok-text"> → {f.fixed_version}</span>}
        </span>
      </>
    );
  }
  if (!f.file) return null;
  const lines = f.start_line ? `#L${f.start_line}${f.end_line && f.end_line !== f.start_line ? `-${f.end_line}` : ""}` : "";
  // a narrow row breaks the path after a slash, not inside a name
  return (
    <Link to={`${refLink(ctx.web, "blob", ref, f.file)}${lines}`}>
      <PathCode text={`${f.file}${f.start_line ? `:${f.start_line}` : ""}`} />
    </Link>
  );
}

export function SecurityPage({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["security", "nav"]);
  // all it is filtered by but the search is in the address: a reload, Back or a link keeps it
  const [params, setParams] = useSearchParams();
  const state = STATES.find((s) => s === params.get("state")) ?? "detected";
  const severity = SEVERITIES.find((s) => s === params.get("severity")) ?? "";
  const kind = KINDS.find((k) => k === params.get("kind")) ?? "";
  const set = (what: "state" | "severity" | "kind", v: string) => {
    const next = new URLSearchParams(params);
    if (v) next.set(what, v);
    else next.delete(what);
    // the finding the page opened on is another list's
    next.delete("finding");
    setParams(next, { replace: true });
  };
  const [search, setSearch] = useState("");
  // a finding asked for by the address (the Overview's "Look at the first"): open, and gone to
  const asked = Number(params.get("finding")) || null;
  const [open, setOpen] = useState<number | null>(asked);
  // a finding picked in the card: shown open in the list, once it is there
  const [focus, setFocus] = useState<number | null>(asked);
  const term = useDebounced(search, 250);
  const q = useQuery({
    queryKey: ["security", ctx.p.id, state, severity, kind, term],
    queryFn: () => withLogos(api.get<S["SecurityOverview"]>(`/projects/${ctx.p.id}/security/findings${qs({ state, severity, report_type: kind, search: term, per_page: 100 })}`), (found) => found.blocks.length),
    // a filter keeps the list on screen until its own arrives: no spinner flashing in between
    placeholderData: keepPreviousData,
  });
  const found = useListed(q, { state, filtered: !!(severity || kind || term) });
  const all = found.state === "detected" && !found.filtered;
  const blockOf = useMemo(() => new Map(q.data?.blocks.flatMap((b) => b.findings.map((id) => [id, b.block]))), [q.data]);
  useEffect(() => {
    if (focus == null) return;
    const el = document.getElementById(`finding-${focus}`);
    if (!el) return;
    glideTo(el);
    setFocus(null);
  }, [focus, q.data]);
  const openFinding = (f: Finding) => {
    setParams({}, { replace: true });
    setSearch("");
    setOpen(f.id);
    setFocus(f.id);
  };
  return (
    <div className="stack">
      <ListHead
        title={t("nav:menu.security")}
        sub={
          q.data?.last_scan_pipeline_iid ? (
            <Trans t={t} i18nKey="page.sub_latest" values={{ pipeline: q.data.last_scan_pipeline_iid }} components={{ a: <Link to={`${ctx.web}/-/pipelines/${q.data.last_scan_pipeline_iid}`} /> }} />
          ) : (
            t("page.sub")
          )
        }
      />
      <Q q={q}>
        {(s) =>
          // never scanned: nothing to count or filter, only how findings come
          s.last_scan_pipeline_iid == null && s.findings.length === 0 && all ? (
            <NoScanYet ctx={ctx} />
          ) : (
            <>
              <Triage ctx={ctx} counts={s.counts} open={all ? s.findings : undefined} onOpen={openFinding} />
              <div className="sev-summary" role="group" aria-label={t("page.by_severity")}>
                {SEVERITIES.filter((sv) => sv !== "unknown" || s.counts.unknown > 0).map((sv) => (
                  <button
                    key={sv}
                    type="button"
                    className={`sev-count${severity === sv ? " active" : ""}`}
                    aria-pressed={severity === sv}
                    onClick={() => set("severity", severity === sv ? "" : sv)}
                  >
                    <SeverityBadge severity={sv} /> <strong>{s.counts[sv]}</strong>
                  </button>
                ))}
              </div>
              <div className="list-toolbar">
                <FilterTabs
                  label={t("page.state")}
                  value={state}
                  onChange={(v) => set("state", v === "detected" ? "" : v)}
                  options={[
                    // open: every severity's, as the other tabs count theirs
                    { value: "detected", label: t("page.open"), count: s.counts.critical + s.counts.high + s.counts.medium + s.counts.low + s.counts.info + s.counts.unknown },
                    { value: "dismissed", label: t("page.dismissed"), count: s.counts.dismissed },
                    { value: "resolved", label: t("page.fixed"), count: s.counts.resolved },
                    { value: "all", label: t("page.all") },
                  ]}
                />
                <div className="toolbar-end">
                  <Select
                    label={t("page.kind")}
                    style={{ width: 170 }}
                    value={kind}
                    onChange={(v) => set("kind", v)}
                    options={[{ value: "", label: t("page.every_kind") }, ...KINDS.map((value) => ({ value, label: kindName(value) }))]}
                  />
                  <SearchField value={search} onChange={setSearch} placeholder={t("page.filter")} />
                </div>
              </div>
              {s.findings.length === 0 ? (
                <Empty>
                  {found.state === "detected" ? (
                    <>
                      <ShieldCheck size={16} className="ic-ok" /> {t(found.filtered ? "page.none_match" : "page.none_open")}
                    </>
                  ) : (
                    t("page.nothing")
                  )}
                </Empty>
              ) : (
                <div className="list findings">
                  {s.findings.map((f) => (
                    <FindingRow key={f.id} ctx={ctx} f={f} block={blockOf.get(f.id)} open={open === f.id} onToggle={() => setOpen(open === f.id ? null : f.id)} />
                  ))}
                </div>
              )}
            </>
          )
        }
      </Q>
    </div>
  );
}

/** A finding: description, solution, identifiers, history; dismiss or reopen. */
export function FindingDetail({ ctx, id }: { ctx: Ctx; id: number }) {
  const { t } = useTranslation("security");
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["finding", ctx.p.id, id], queryFn: () => api.get<S["FindingDetail"]>(`/projects/${ctx.p.id}/security/findings/${id}`) });
  const [reason, setReason] = useState("false_positive");
  const [comment, setComment] = useState("");
  const run = useAct(() => {
    qc.invalidateQueries({ queryKey: ["security", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["finding", ctx.p.id, id] });
    qc.invalidateQueries({ queryKey: ["mr-security", ctx.p.id] });
    // the Smart View's open findings of each block
    qc.invalidateQueries({ queryKey: ["map-ci", ctx.p.id] });
  });
  const act = (path: string, body: unknown, done: string) => run(() => api.post(`/projects/${ctx.p.id}/security/findings/${id}/${path}`, body), done);
  return (
    <div className="finding-detail">
      <Q q={q}>
        {(f) => (
          <div className="stack" style={{ gap: 12 }}>
            {f.description && f.description !== f.title && <p className="pre-wrap small" style={{ margin: 0 }}>{f.description}</p>}
            {f.solution && (
              <p className="small" style={{ margin: 0 }}>
                <strong>{t("detail.solution")}</strong> <span className="pre-wrap">{f.solution}</span>
              </p>
            )}
            <div className="row wrap small" style={{ gap: 6 }}>
              {/* a dependency's or an image's advisories say more than the scanner's own id */}
              {f.report_type !== "dependency_scanning" && f.report_type !== "container_scanning" && (
                <>
                  <span className="muted">{t("detail.rule")}</span> <code>{f.rule_id}</code>
                </>
              )}
              {f.identifiers
                .filter((_, n) => n > 0 || f.report_type === "dependency_scanning" || f.report_type === "container_scanning")
                .filter((i) => !["gemnasium", "trivy"].includes(i.type))
                .map((i) =>
                  i.url && /^https?:\/\//.test(i.url) ? (
                    <a key={i.type + i.name} className="pill" href={i.url} target="_blank" rel="noreferrer noopener">
                      {i.name}
                    </a>
                  ) : (
                    <span key={i.type + i.name} className="pill">
                      {i.name}
                    </span>
                  ),
                )}
            </div>
            {f.fix_merge_requests.length > 0 && (
              <p className="small" style={{ margin: 0 }}>
                <strong>{t("detail.fix")}</strong>{" "}
                {f.fix_merge_requests.map((m, i) => (
                  <span key={m.iid}>
                    {i > 0 && ", "}
                    <Link to={`${ctx.web}/-/merge_requests/${m.iid}`}>
                      !{m.iid} {m.title}
                    </Link>
                    {m.state === "merged" && <span className="muted"> {t("detail.fix_merged")}</span>}
                  </span>
                ))}
              </p>
            )}
            <ol className="finding-history small">
              {f.events.map((e, i) => (
                <li key={i}>
                  <Trans
                    t={t}
                    i18nKey={e.username ? (e.pipeline_iid != null ? "event.by_in" : "event.by") : e.pipeline_iid != null ? "event.in" : "event.alone"}
                    values={{ name: e.username, pipeline: e.pipeline_iid }}
                    components={{
                      what: <strong>{t(`action.${e.action as "detected"}`, { defaultValue: e.action })}</strong>,
                      a: <Link to={`${ctx.web}/-/pipelines/${e.pipeline_iid}`} />,
                    }}
                  />{" "}
                  <span className="faint">{ago(e.created_at)}</span>
                  {e.note && <span className="muted">{t("event.note", { note: e.note })}</span>}
                </li>
              ))}
            </ol>
            {!ctx.p.archived &&
              (f.state === "dismissed" ? (
                <div>
                  <button
                    className="btn small"
                    onClick={() => act("reopen", {}, t("action.reopened"))} // not words: a path
                  >
                    {t("detail.reopen")}
                  </button>
                </div>
              ) : (
                <form
                  className="row wrap"
                  style={{ gap: 8, alignItems: "flex-end" }}
                  onSubmit={(e) => {
                    e.preventDefault();
                    act("dismiss", { reason, comment }, t("action.dismissed")); // not words: a path
                  }}
                >
                  <Select label={t("detail.reason")} value={reason} onChange={setReason} options={REASONS.map((value) => ({ value, label: t(`reason.${value}`) }))} />
                  <input className="grow" aria-label={t("detail.comment")} placeholder={t("detail.why")} value={comment} onChange={(e) => setComment(e.target.value)} />
                  <button className="btn small">{t("detail.dismiss")}</button>
                </form>
              ))}
          </div>
        )}
      </Q>
    </div>
  );
}

/** What a merge request's scanners found, asked with it (MergeRequestPage), for its developers. */
export const mrSecurity = (ctx: Ctx, iid: number) =>
  queryOptions({
    queryKey: ["mr-security", ctx.p.id, iid],
    queryFn: () => api.get<S["MrSecurity"]>(`/projects/${ctx.p.id}/merge_requests/${iid}/security`),
    enabled: ctx.p.can_push || ctx.p.can_admin || ["developer", "maintainer", "owner"].includes(ctx.p.access_level),
  });

/** A merge request's findings against the default branch: new and fixed ones. */
export function MrSecurity({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const { t } = useTranslation(["security", "nav"]);
  const q = useQuery(mrSecurity(ctx, iid));
  const [open, setOpen] = useState<number | null>(null);
  const s = q.data;
  if (!s?.head_pipeline_iid) return null;
  const high = s.new.filter((f) => (f.severity === "critical" || f.severity === "high") && f.state !== "dismissed").length;
  return (
    <section className="card test-report" aria-label={t("nav:settings_sections.security_scanning")}>
      <header className="row wrap" style={{ gap: 8 }}>
        {s.new.length > 0 ? <ShieldAlert size={16} className={high > 0 ? "ic-danger" : undefined} /> : <ShieldCheck size={16} className="ic-ok" />}
        <strong>{t("nav:settings_sections.security_scanning")}</strong>
        <span className="muted small">
          {t("mr.new", { count: s.new.length })}, {t("mr.fixed", { count: s.fixed.length })}
        </span>
        <Link className="small" to={`${ctx.web}/-/pipelines/${s.head_pipeline_iid}`}>
          {t("mr.pipeline", { pipeline: s.head_pipeline_iid })}
        </Link>
      </header>
      <p className="small muted" style={{ margin: 0 }}>
        {s.base_pipeline_iid != null
          ? t("mr.against", { pipeline: s.base_pipeline_iid, kinds: s.report_types.map((k) => t(`mr.kind.${k as "sast"}`, { defaultValue: k })).join(", ") })
          : t("mr.no_base")}
      </p>
      {(["new", "fixed"] as const).map(
        (k) =>
          s[k].length > 0 && (
            <div key={k}>
              <h3 className="small">{t(k === "new" ? "mr.new_title" : "mr.fixed_title")}</h3>
              <div className="list findings">
                {s[k].map((f) => (
                  <FindingRow key={f.id} ctx={ctx} f={f} struck={k === "fixed"} open={open === f.id} onToggle={() => setOpen(open === f.id ? null : f.id)} />
                ))}
              </div>
            </div>
          ),
      )}
    </section>
  );
}
