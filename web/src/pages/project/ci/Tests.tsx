import { useState } from "react";
import { Link } from "react-router-dom";
import i18next, { type TFunction } from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { queryOptions, useQuery } from "../../../api/query";
import { CheckCircle2, ChevronDown, ChevronRight, CircleSlash, FlaskConical, Gauge, XCircle } from "lucide-react";
import { api, type S } from "../../../api/client";
import type { Ctx } from "../Project";
import { Segmented } from "../../../components/controls";
import { took } from "../../../components/numbers";
import { share } from "./phases";

type Case = { suite?: string; classname?: string; name?: string; status?: string; message?: string; output?: string; time?: number };

function line(t: TFunction<"ci">, r: { total: number; failed: number; errored: number; skipped: number; success: number }) {
  const parts = [t("n.tests", { count: r.total }), t("n.failed", { count: r.failed + r.errored }), t("n.passed", { count: r.success })];
  if (r.skipped) parts.push(t("n.skipped", { count: r.skipped }));
  return parts.join(" · ");
}

/** One failing case, its message and output as text (never HTML). */
export function Failure({ c, job }: { c: Case; job?: string }) {
  const { t } = useTranslation("ci");
  const [open, setOpen] = useState(false);
  return (
    <li className="test-failure">
      <button type="button" className="link-btn" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        <XCircle size={14} className="ic-danger" />
        {/* one text: the job follows the name and wraps with it, as words do */}
        <span>
          <span className="mono-ish">
            {c.classname && <span className="test-class">{c.classname} › </span>}
            {c.name}
          </span>
          {job && (
            <>
              {" "}
              <span className="faint small">{t("tests.in_job", { job })}</span>
            </>
          )}
        </span>
      </button>
      {open && (
        <pre className="test-output">
          {c.message ? `${c.message}\n\n` : ""}
          {c.output || t("tests.no_output")}
        </pre>
      )}
    </li>
  );
}

/** Every test of a pipeline, by job and suite, filterable; a failing one opens
 *  on its message and output (from the report's failures). */
export function TestCaseList({ ctx, iid, label }: { ctx: Ctx; iid: number; label?: string }) {
  const { t } = useTranslation(["ci", "common"]);
  const [open, setOpen] = useState(false);
  const [show, setShow] = useState<"all" | "failed" | "skipped">("all");
  const [search, setSearch] = useState("");
  const cases = useQuery({
    queryKey: ["test-cases", ctx.p.id, iid],
    queryFn: () => api.get<S["JobTestCases"][]>(`/projects/${ctx.p.id}/pipelines/${iid}/test_cases`),
    enabled: open,
  });
  const report = useQuery({ ...testsOf(ctx, iid), enabled: open });
  const failureOf = (job: number, c: S["TestCaseBrief"]) =>
    ((report.data?.jobs.find((j) => j.build_id === job)?.failures as unknown as Case[]) ?? []).find((f) => f.classname === c.classname && f.name === c.name);
  const q = search.trim().toLowerCase();
  const keep = (c: S["TestCaseBrief"]) =>
    (show === "all" || (show === "failed" ? c.status === "failed" || c.status === "error" : c.status === "skipped")) &&
    (!q || `${c.classname} ${c.name}`.toLowerCase().includes(q));
  return (
    <div className="test-cases">
      <button type="button" className="link-btn small" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />} {label ? t(open ? "tests.hide_of" : "tests.show_of", { name: label }) : t(open ? "tests.hide" : "tests.show")}
      </button>
      {open && (
        <div className="stack" style={{ gap: 8, marginTop: 8 }}>
          <div className="row wrap" style={{ gap: 8 }}>
            <Segmented
              label={t("tests.show_label")}
              value={show}
              onChange={setShow}
              options={[
                { value: "all", label: t("filter.all") },
                { value: "failed", label: t("filter.failed") },
                { value: "skipped", label: t("filter.skipped") },
              ]}
            />
            <input className="small-input" placeholder={t("tests.filter")} aria-label={t("tests.filter_label")} value={search} onChange={(e) => setSearch(e.target.value)} />
          </div>
          {cases.isLoading && <p className="muted small">{t("common:loading")}</p>}
          {(cases.data ?? []).map((j) => {
            const rows = j.cases.filter(keep);
            if (rows.length === 0) return null;
            const suites = [...new Set(rows.map((c) => c.suite))];
            return (
              <div key={j.build_id} className="test-cases-job">
                <div className="small strong">
                  <Link to={`${ctx.web}/-/jobs/${j.build_id}`}>{j.job_name}</Link> <span className="muted">· {t("tests.shown", { count: rows.length })}</span>
                </div>
                {suites.map((s) => (
                  <div key={s}>
                    {s && <div className="test-suite small muted">{s}</div>}
                    <ul className="test-case-list">
                      {rows
                        .filter((c) => c.suite === s)
                        .map((c, i) => (
                          <CaseRowView key={i} c={c} failure={c.status === "failed" || c.status === "error" ? failureOf(j.build_id, c) : undefined} />
                        ))}
                    </ul>
                  </div>
                ))}
              </div>
            );
          })}
          {cases.data && cases.data.every((j) => j.cases.filter(keep).length === 0) && <p className="muted small">{t("tests.no_match")}</p>}
        </div>
      )}
    </div>
  );
}

function CaseRowView({ c, failure }: { c: S["TestCaseBrief"]; failure?: Case }) {
  const { t } = useTranslation("ci");
  const [open, setOpen] = useState(false);
  const failed = c.status === "failed" || c.status === "error";
  const icon = failed ? <XCircle size={14} className="ic-danger" /> : c.status === "skipped" ? <CircleSlash size={14} className="faint" /> : <CheckCircle2 size={14} className="ic-ok" />;
  const label = (
    <>
      {icon}
      <span className="grow mono-ish ellipsis">
        {c.classname ? <span className="faint">{c.classname} › </span> : null}
        {c.name}
      </span>
      <span className="mono small faint nowrap">{took(c.time)}</span>
    </>
  );
  return (
    <li>
      {failed ? (
        <button type="button" className="test-case-row" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          {label}
        </button>
      ) : (
        <div className="test-case-row">
          <span style={{ width: 13 }} />
          {label}
        </div>
      )}
      {open && (
        <pre className="test-output">
          {failure ? `${failure.message ? `${failure.message}\n\n` : ""}${failure.output || t("tests.no_output")}` : t("tests.no_details")}
        </pre>
      )}
    </li>
  );
}

/** A pipeline's test results (jobs with a JUnit report). */
export function PipelineTests({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const { t } = useTranslation("ci");
  const q = useQuery(testsOf(ctx, iid));
  const r = q.data;
  if (!r || r.jobs.length === 0) return null;
  return (
    <section className="card test-report" aria-label={t("tests_title")}>
      <header className="row" style={{ gap: 8 }}>
        <FlaskConical size={16} />
        <strong>{t("tests_title")}</strong>
        <span className="muted small">{line(t, r)}</span>
      </header>
      {r.jobs.map((j) => {
        const failures = (j.failures as unknown as Case[]) ?? [];
        return (
          <div key={j.build_id} className="test-job">
            <div className="row small" style={{ gap: 8 }}>
              {j.failed + j.errored > 0 ? <XCircle size={14} className="ic-danger" /> : <CheckCircle2 size={14} className="ic-ok" />}
              <Link to={`${ctx.web}/-/jobs/${j.build_id}`}>{j.job_name}</Link>
              <span className="muted">
                {t("n.tests", { count: j.total })} · {t("n.failed", { count: j.failed + j.errored })} · {took(j.duration)}
              </span>
              {j.error && <span className="error-text">{t("tests.unreadable", { error: j.error })}</span>}
            </div>
            {failures.length > 0 && (
              <ul className="test-failures">
                {failures.map((c, i) => (
                  <Failure key={i} c={c} />
                ))}
              </ul>
            )}
          </div>
        );
      })}
      <TestCaseList ctx={ctx} iid={iid} />
    </section>
  );
}

/** "pipeline #4" or "pipelines #4, #3". */
const pipelinesText = (t: TFunction<"ci">, iids: number[]) => t("tests.pipelines", { count: iids.length, list: iids.map((i) => `#${i}`).join(", ") });

/** Links to the pipelines a summary reads (one per workflow). */
function PipelineLinks({ ctx, iids }: { ctx: Ctx; iids: number[] }) {
  const { t } = useTranslation("ci");
  const links = iids.map((i, n) => (
    <span key={i}>
      {n > 0 && ", "}
      <Link to={`${ctx.web}/-/pipelines/${i}`}>#{i}</Link>
    </span>
  ));
  return (
    <span className="small">
      <Trans t={t} i18nKey="tests.pipeline_links" count={iids.length} components={{ links: <>{links}</> }} />
    </span>
  );
}

/** What a merge request's jobs found, asked with it (MergeRequestPage). */
export const mrTests = (ctx: Ctx, iid: number) =>
  queryOptions({ queryKey: ["mr-tests", ctx.p.id, iid], queryFn: () => api.get<S["MrTests"]>(`/projects/${ctx.p.id}/merge_requests/${iid}/test_summary`) });
export const mrCoverage = (ctx: Ctx, iid: number) =>
  queryOptions({ queryKey: ["mr-coverage-change", ctx.p.id, iid], queryFn: () => api.get<S["MrCoverageChange"]>(`/projects/${ctx.p.id}/merge_requests/${iid}/coverage_change`) });
/** A pipeline's test results, asked with it (PipelinePage). */
export const testsOf = (ctx: Ctx, iid: number) =>
  queryOptions({ queryKey: ["tests", ctx.p.id, iid], queryFn: () => api.get<S["PipelineTests"]>(`/projects/${ctx.p.id}/pipelines/${iid}/test_report`) });

/** A merge request's tests, compared with the target branch. */
export function MrTestSummary({ ctx, iid }: { ctx: Ctx; iid: number }) {
  const { t } = useTranslation("ci");
  const q = useQuery(mrTests(ctx, iid));
  const s = q.data;
  if (!s?.head) return null;
  const failing = s.new_failures.length + s.existing_failures.length;
  return (
    <section className="card test-report" aria-label={t("tests.summary")}>
      <header className="row wrap" style={{ gap: 8 }}>
        <FlaskConical size={16} />
        <strong>{t("tests.summary")}</strong>
        <span className="muted small">{line(t, s.head)}</span>
        <PipelineLinks ctx={ctx} iids={s.head_pipeline_iids} />
      </header>
      {s.base ? (
        <p className="small muted" style={{ margin: 0 }}>
          {t("tests.against", {
            pipelines: pipelinesText(t, s.base_pipeline_iids),
            new: t("tests.new", { count: s.new_failures.length }),
            already: t("tests.already", { count: s.existing_failures.length }),
            fixed: t("tests.fixed", { count: s.resolved.length }),
          })}
        </p>
      ) : (
        failing > 0 && <p className="small muted" style={{ margin: 0 }}>{t("tests.no_base")}</p>
      )}
      {s.new_failures.length > 0 && (
        <div>
          <h3 className="small">{t("tests.new_title")}</h3>
          <ul className="test-failures">
            {s.new_failures.map((f, i) => (
              <Failure key={i} c={f.case as unknown as Case} job={f.job} />
            ))}
          </ul>
        </div>
      )}
      {s.existing_failures.length > 0 && (
        <div>
          <h3 className="small">{t("tests.already_title")}</h3>
          <ul className="test-failures">
            {s.existing_failures.map((f, i) => (
              <Failure key={i} c={f.case as unknown as Case} job={f.job} />
            ))}
          </ul>
        </div>
      )}
      {s.resolved.length > 0 && (
        <div>
          <h3 className="small">{t("tests.fixed_title")}</h3>
          <ul className="test-failures">
            {s.resolved.map((k) => (
              <li key={k} className="small">
                <CheckCircle2 size={14} className="ic-ok" /> <span className="mono-ish">{k.replace("::", " › ")}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {/* one list per workflow's pipeline: each has its own tests */}
      {s.head_pipeline_iids.map((p) => (
        <TestCaseList key={p} ctx={ctx} iid={p} label={s.head_pipeline_iids.length > 1 ? t("pipeline_ref", { iid: p }) : undefined} />
      ))}
    </section>
  );
}

/** A change of coverage, in points: "+0.90", "−1.20", "no change". */
function points(t: TFunction<"ci">, d: number) {
  if (Math.abs(d) < 0.005) return t("coverage_change.same");
  return `${d > 0 ? "+" : "−"}${Number(Math.abs(d).toFixed(2)).toLocaleString(i18next.language, { minimumFractionDigits: 2, useGrouping: false })}`;
}

/** A merge request's coverage (read from its jobs' logs), against the target branch's. */
export function MrCoverage({ ctx, iid, target }: { ctx: Ctx; iid: number; target: string }) {
  const { t } = useTranslation("ci");
  const q = useQuery(mrCoverage(ctx, iid));
  const c = q.data;
  if (!c?.head) return null;
  return (
    <section className="card test-report" aria-label={t("coverage")}>
      <header className="row wrap" style={{ gap: 8 }}>
        <Gauge size={16} />
        <strong>{t("coverage")}</strong>
        <span className="mono">{share(c.head.coverage.toFixed(2))}</span>
        <Link className="small" to={`${ctx.web}/-/pipelines/${c.head.pipeline_iid}`}>
          {t("pipeline_ref", { iid: c.head.pipeline_iid })}
        </Link>
      </header>
      <p className="small muted" style={{ margin: 0 }}>
        {c.base ? (
          <Trans
            t={t}
            i18nKey="coverage_change.against"
            values={{ target, coverage: share(c.base.coverage.toFixed(2)), iid: c.base.pipeline_iid }}
            components={{ change: <span className="mono">{points(t, c.head.coverage - c.base.coverage)}</span>, a: <Link to={`${ctx.web}/-/pipelines/${c.base.pipeline_iid}`} /> }}
          />
        ) : (
          t("coverage_change.no_base", { target })
        )}
      </p>
    </section>
  );
}
