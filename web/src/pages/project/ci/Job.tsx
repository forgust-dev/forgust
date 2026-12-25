import { useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { Link, useLocation, useNavigate, useNavigationType } from "react-router-dom";
import type { TFunction } from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, queryOptions, useQuery, useQueryClient } from "../../../api/query";
import { useWindowVirtualizer } from "@tanstack/react-virtual";
import { ArrowDownToLine, ChevronDown, ChevronRight, Clock, Download, FileText, FolderOpen, Play, RotateCcw, Square, WrapText } from "lucide-react";
import { SPINNER_DELAY, useArriving } from "../../../shell/arrive";
import { api, nameOf, type S } from "../../../api/client";
import { ago, inLocale, moment, size, until } from "../../../words";
import { CopyCommand, Q, useWaiting } from "../../../components/ui";
import { partOf, platformsText, registryLink, TagChips, takeCommand, takenBy } from "../../../components/registry";
import { columns, remeasure, useCharWidth, useWidth } from "../../../components/hscroll";
import { useProjectEvents } from "../../../shell/live";
import { useMedia } from "../../../shell/media";
import { topbarHeight, windowStart } from "../../../shell/scroll";
import { useAct } from "../../../shell/toast";
import { usePref } from "../../../shell/theme";
import type { Ctx } from "../Project";
import { LogParser, sectionDuration, type LogLine, type Parsed, type Span } from "./log";
import { share, whyFailed } from "./phases";
import { Lasted, RETRYABLE, StatusIcon, duration, isActive, statusWord } from "./Status";
import { TimeBar, TimeStrip, Took, partsOf, stepsOf, type Part } from "./TimeStrip";
import { PipelineHeader, pipelineQuery, usePipeline } from "./Pipelines";
import { useConfirmRun } from "../decisions";
import { brokenBy } from "../broken";
import { usePageTitle } from "../../../shell/title";

const jobQuery = (pid: number, jobId: number) => queryOptions({ queryKey: ["job", pid, jobId], queryFn: () => api.get<S["JobDetail"]>(`/projects/${pid}/jobs/${jobId}`) });

/** The start of a job's log, read before its page shows; kept a minute for coming back to it. */
const logStartQuery = (pid: number, jobId: number) =>
  queryOptions({ queryKey: ["job-log", pid, jobId], queryFn: () => api.get<S["TraceChunk"]>(`/projects/${pid}/jobs/${jobId}/trace?offset=0`), staleTime: Infinity, gcTime: 60_000 });

/**
 * What a job's page comes with (shell/arrive.ts), as one thing to wait for: the job and its pipeline as
 * they are now (a job that ran on since it was last seen), what it broke, and the start of its log.
 * Opened by its address, with no page to stay meanwhile, it holds for them itself (`true`): as long as a
 * loader waits before it shows, no longer.
 */
function useJobReady(pid: number, jobId: number) {
  const qc = useQueryClient();
  // once per visit (each navigation has its own key): what it waits for has its own cache
  const visit = useLocation().key;
  const opening = useRef(!useArriving());
  const ready = useQuery({
    queryKey: ["job-ready", pid, jobId, visit],
    queryFn: async () => {
      const ready = (async () => {
        // its log's start: kept when it is the whole log, read again when it may have grown
        const kept = qc.getQueryData(logStartQuery(pid, jobId).queryKey);
        const start = kept?.complete && !kept.more ? kept : qc.fetchQuery({ ...logStartQuery(pid, jobId), staleTime: 0 }).catch(() => null);
        // the pipeline as soon as the job names it, not after the log
        const job = qc.fetchQuery(jobQuery(pid, jobId)).then((j) => Promise.all([qc.fetchQuery(pipelineQuery(pid, j.pipeline_iid)), qc.prefetchQuery(brokenBy(pid, j.pipeline_iid))]));
        await Promise.all([job, start]);
      })().catch(() => {
        // the page says what went wrong, as it did without waiting
      });
      await Promise.race([ready, new Promise((done) => window.setTimeout(done, SPINNER_DELAY))]);
      return true;
    },
    staleTime: Infinity,
  });
  useEffect(() => {
    if (!ready.isLoading) opening.current = false;
  });
  return opening.current && ready.isLoading;
}

/**
 * The job log: its start, which its page waited for (logStartQuery), then what follows, fetched
 * while the job runs. Another job keeps this one's log on screen until the other's start is here,
 * so the pane never goes blank in between; and a log says it is empty only once it knows.
 */
function useTrace(pid: number, jobId: number, status: string | undefined) {
  // the same query its page waited for: no second request when the start comes after the page
  const startQ = useQuery(logStartQuery(pid, jobId));
  const start = startQ.data;
  const begin = (s: S["TraceChunk"]) => ({ job: jobId, text: s.content, complete: s.complete, loaded: true, failed: false });
  const [log, setLog] = useState(() => (start ? begin(start) : { job: jobId, text: "", complete: false, loaded: false, failed: false }));
  // another job whose start is here: shown from this very render, not the frame after
  const shown = log.job !== jobId && start ? begin(start) : log;
  const job = useRef(jobId);
  // the job whose log is read on from its start (until its start is here, nothing to read on from)
  const reading = useRef<number | null>(null);
  const offset = useRef(0);
  const busy = useRef(false);
  const want = useRef(false);

  const pull = async () => {
    if (reading.current !== job.current) return;
    if (busy.current) {
      want.current = true;
      return;
    }
    busy.current = true;
    try {
      for (;;) {
        want.current = false;
        const id = job.current;
        // another job was opened, its start not here yet: reading goes on from it once it is
        if (reading.current !== id) break;
        const c = await api.get<S["TraceChunk"]>(`/projects/${pid}/jobs/${id}/trace?offset=${offset.current}`);
        // another job was opened meanwhile: start over, for it
        if (job.current !== id) continue;
        if (c.offset !== offset.current) break;
        // sizes are in bytes; keep our own byte offset from the server's answer
        if (c.content) offset.current = c.size;
        setLog((l) => ({ job: id, text: (l.job === id ? l.text : "") + (c.content ?? ""), complete: c.complete, loaded: true, failed: false }));
        if (!want.current && !c.more) break;
      }
    } catch {
      // the next event or poll retries; meanwhile no other job's log stands in for this one
      setLog((l) => ({ ...(l.job === job.current ? l : { job: job.current, text: "", complete: false }), loaded: true, failed: true }));
    } finally {
      busy.current = false;
    }
  };

  useEffect(() => {
    job.current = jobId;
    if (reading.current === jobId) return;
    if (start) {
      // its start is here: what follows it
      reading.current = jobId;
      offset.current = start.content ? start.size : 0;
      setLog((l) => (l.job === jobId && l.loaded ? l : begin(start)));
      if (start.more || !start.complete) pull();
    } else if (startQ.isError) {
      // no start to be had: the whole log, from its first byte
      reading.current = jobId;
      offset.current = 0;
      pull();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pid, jobId, start, startQ.isError]);
  useProjectEvents(pid, (ev) => {
    if (ev.job_id !== jobId) return;
    // new bytes, or the job ended (its last bytes may have come with that)
    if ((ev.type === "job_trace" && (ev.trace_size ?? 0) > offset.current) || (ev.type === "job" && ev.status && !isActive(ev.status))) pull();
  });
  // fallback poll while running (events are hints)
  useEffect(() => {
    if (shown.complete || (status && !isActive(status))) return;
    const t = window.setInterval(pull, 5000);
    return () => window.clearInterval(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shown.complete, status, jobId]);
  return shown;
}

function SpanView({ s }: { s: Span }) {
  const st = s.style;
  if (!st.fg && !st.bg && !st.bold && !st.italic && !st.underline && !st.faint) return <>{s.text}</>;
  return (
    <span
      style={{
        color: st.fg,
        background: st.bg,
        fontWeight: st.bold ? 700 : undefined,
        fontStyle: st.italic ? "italic" : undefined,
        textDecoration: st.underline ? "underline" : undefined,
        opacity: st.faint ? 0.7 : undefined,
      }}
    >
      {s.text}
    </span>
  );
}

/** A job's log, parsed: its text only grows, so just what is new each time. */
function useParsed(job: number, text: string): Parsed {
  const parser = useRef({ job, p: new LogParser(), fed: 0 });
  return useMemo(() => {
    if (parser.current.job !== job || text.length < parser.current.fed) parser.current = { job, p: new LogParser(), fed: 0 };
    const now = parser.current;
    now.p.feed(text.slice(now.fed));
    now.fed = text.length;
    return now.p.snapshot();
  }, [job, text]);
}

/** The line an address names: `#L12`. */
const lineOf = (hash: string) => Number(/^#L([1-9]\d*)$/.exec(hash)?.[1]) || null;

const NO_LOG: Parsed = { lines: [], sections: new Map() };

/** What a line of a log has before its text, in pixels: its number and its arrow (then its time), and
 *  what is kept clear after it (styles.css). */
const LOG_GUTTER = 52 + 18 + 16;
const LOG_TIME = 70;

/** What a job made or ran, a button each in its log's bar, opened under it. */
type More = { key: string; label: string; body: ReactNode };

/** `times`: how long the parts of the job took, said beside their sections; `to`: the one to go to;
 *  `cut`: the job ended, and its log could not be read to its end (one that runs is read again as it goes). */
function LogView({ parsed, live, loading, cut, times, to, more }: { parsed: Parsed; live: boolean; loading: boolean; cut: boolean; times: Map<string, Part>; to: { section: string } | null; more: More[] }) {
  const { t } = useTranslation("ci");
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const [showTime, setShowTime] = usePref("log.timestamps", false);
  const [wrap, setWrap] = usePref("log.wrap", true);
  const [shown, setShown] = useState<string | null>(null);
  const [line, setLine] = useState(() => lineOf(window.location.hash));
  // the line gone to already: a log that grows does not go back to it
  const reached = useRef<number | null>(null);
  // a line asked for comes before the end
  const [follow, setFollow] = useState(line == null);
  const ref = useRef<HTMLDivElement>(null);
  const width = useWidth(ref);
  const ch = useCharWidth();

  const isOpen = (name: string) => {
    const h = parsed.sections.get(name);
    return open[name] ?? !h?.header?.collapsed;
  };
  // hidden when any enclosing section is collapsed
  const visible = useMemo(() => {
    const hidden = (l: LogLine) => {
      let s = l.section;
      while (s) {
        if (!isOpen(s)) return true;
        s = parsed.sections.get(s)?.section;
      }
      return false;
    };
    return parsed.lines.filter((l) => !hidden(l));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [parsed, open]);

  const virtual = visible.length > 1500;
  // how many characters of text a row holds: about how tall a line is, until it is measured
  const perRow = Math.max(8, Math.floor((width - LOG_GUTTER - (showTime ? LOG_TIME : 0)) / ch));
  const v = useWindowVirtualizer({
    initialOffset: windowStart,
    count: visible.length,
    estimateSize: (i) => (wrap ? 20 * Math.max(1, Math.ceil(visible[i].spans.reduce((n, s) => n + s.text.length, 0) / perRow)) : 20),
    overscan: 50,
    scrollMargin: ref.current?.offsetTop ?? 0,
  });
  useEffect(() => remeasure(v, ref.current), [wrap, perRow]);

  // a step chosen in the job's times: open, under the top bar, the keyboard on it
  useEffect(() => {
    const i = to ? visible.findIndex((l) => l.header?.name === to.section) : -1;
    if (!to || i < 0) return;
    setFollow(false);
    setOpen((o) => ({ ...o, [to.section]: true }));
    if (virtual) v.scrollToIndex(i, { align: "start" });
    const show = window.requestAnimationFrame(() => {
      const row = ref.current?.querySelector(`[data-n="${visible[i].n}"]`);
      row?.scrollIntoView({ block: "start" });
      row?.querySelector("button")?.focus({ preventScroll: true });
    });
    return () => window.cancelAnimationFrame(show);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [to]);

  // follow the end while the job runs, until the reader scrolls up
  useEffect(() => {
    // nothing written yet: the page stays at its head
    if (!live || !follow || visible.length === 0) return;
    if (virtual) v.scrollToIndex(visible.length - 1, { align: "end" });
    else window.scrollTo({ top: document.body.scrollHeight });
    // eslint-disable-next-line react-hooks/exhaustive-deps
    // the lines written, not those shown: a section opened or closed moves nothing
  }, [parsed.lines.length, live, follow]);
  // whatever scrolls (a wheel, a finger, a key, the scrollbar): up leaves the end, down to it follows again
  useEffect(() => {
    if (!live) return;
    let last = window.scrollY;
    const onScroll = () => {
      const y = window.scrollY;
      const atEnd = window.innerHeight + y >= document.body.scrollHeight - 80;
      if (y < last && !atEnd) setFollow(false);
      else if (y > last && atEnd) setFollow(true);
      last = y;
    };
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => window.removeEventListener("scroll", onScroll);
  }, [live]);

  // the line its address names (`#L12`): its sections open, in the middle of the screen
  useEffect(() => {
    if (!line || reached.current === line) return;
    const l = parsed.lines[line - 1];
    if (!l) return;
    const closed: string[] = [];
    for (let s = l.section; s; s = parsed.sections.get(s)?.section) if (!isOpen(s)) closed.push(s);
    if (closed.length) {
      // seen once they are open
      setOpen((o) => ({ ...o, ...Object.fromEntries(closed.map((s) => [s, true])) }));
      return;
    }
    reached.current = line;
    setFollow(false);
    if (virtual) v.scrollToIndex(visible.indexOf(l), { align: "center" });
    window.requestAnimationFrame(() => ref.current?.querySelector(`[data-n="${line}"]`)?.scrollIntoView({ block: "center" }));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [line, parsed, open]);
  useEffect(() => {
    const onHash = () => setLine(lineOf(window.location.hash));
    window.addEventListener("hashchange", onHash);
    return () => window.removeEventListener("hashchange", onHash);
  }, []);
  const choose = (n: number) => {
    const to = n === line ? null : n;
    // it is on screen already: nothing to go to
    reached.current = to;
    setLine(to);
    // not a navigation, which would read the job again
    window.history.replaceState(window.history.state, "", to ? `#L${to}` : window.location.pathname + window.location.search);
  };

  const row = (l: LogLine, i?: number, style?: CSSProperties) => {
    const h = l.header;
    const part = h && times.get(h.name);
    const dur = sectionDuration(h);
    // how far it is indented: wrapped, it goes on under its own text (styles.css)
    const indent = wrap ? Math.min(columns(/^[\t ]*/.exec(l.spans[0]?.text ?? "")![0]), Math.floor(perRow / 2)) : 0;
    return (
      <div
        key={l.n}
        className={`log-line ${l.stderr ? "stderr" : ""} ${h ? "log-header" : ""} ${l.n === line ? "chosen" : ""}`}
        style={style}
        data-n={l.n}
        data-index={i}
        ref={wrap && i != null ? v.measureElement : undefined}
        // a section's whole line opens and closes it, unless its words are being selected
        onClick={h && (() => window.getSelection()?.isCollapsed !== false && setOpen({ ...open, [h.name]: !isOpen(h.name) }))}
      >
        <a
          className="log-n"
          href={`#L${l.n}`}
          tabIndex={-1}
          aria-label={t("log.line", { n: l.n })}
          onClick={(e) => {
            e.stopPropagation();
            // a new tab, a new window: the browser's
            if (e.metaKey || e.ctrlKey || e.shiftKey) return;
            e.preventDefault();
            choose(l.n);
          }}
        >
          {l.n}
        </a>
        {showTime && <span className="log-time">{l.time ? l.time.slice(11, 19) : ""}</span>}
        {h ? (
          // named after its section, as the line reads (its state is aria-expanded's)
          <button
            className="log-toggle"
            aria-expanded={isOpen(h.name)}
            aria-label={l.spans.map((s) => s.text).join("").trim() || h.name}
          >
            {isOpen(h.name) ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </button>
        ) : (
          <span className="log-indent" />
        )}
        <span className="log-text" style={indent ? ({ "--indent": indent } as CSSProperties) : undefined}>
          {l.spans.map((s, k) => (
            <SpanView key={k} s={s} />
          ))}
          {!l.spans.length && " "}
        </span>
        {(part || dur != null) && <span className="log-took">{part ? <Took part={part} /> : duration(dur)}</span>}
      </div>
    );
  };

  return (
    <div className={`log${wrap ? " log-wrap" : ""}`}>
      <div className="log-bar">
        <button className="btn small" onClick={() => setShowTime(!showTime)} aria-pressed={showTime}>
          <Clock size={14} /> {t("log.timestamps")}
        </button>
        <button className="btn small" onClick={() => setWrap(!wrap)} aria-pressed={wrap} title={t("log.wrap_hint")}>
          <WrapText size={15} /> {t("log.wrap")}
        </button>
        <span className="grow" />
        {live && !follow && (
          <button className="btn small" onClick={() => setFollow(true)}>
            <ArrowDownToLine size={14} /> {t("log.follow")}
          </button>
        )}
        {more.map((m) => (
          <button key={m.key} className="log-more-btn" onClick={() => setShown(shown === m.key ? null : m.key)} aria-expanded={shown === m.key}>
            {m.label} {shown === m.key ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </button>
        ))}
      </div>
      {more.map((m) => shown === m.key && <div key={m.key} className="log-more small" role="region" aria-label={m.label}>{m.body}</div>)}
      <div className="log-body" ref={ref}>
        {visible.length === 0 ? (
          !cut && (
            <div className="log-line faint">
              <span className="log-n" />
              {t(loading ? "log.loading" : live ? "log.waiting" : "log.none")}
            </div>
          )
        ) : virtual ? (
          <div style={{ height: v.getTotalSize(), position: "relative" }}>
            {v.getVirtualItems().map((vi) => row(visible[vi.index], vi.index, { position: "absolute", top: 0, left: 0, right: 0, transform: `translateY(${vi.start - v.options.scrollMargin}px)` }))}
          </div>
        ) : (
          <div className="log-rows">{visible.map((l) => row(l))}</div>
        )}
        {cut && (
          <div className="log-line">
            <span className="log-n" />
            {t("log.cut")}
          </div>
        )}
      </div>
    </div>
  );
}

/** What the `uses:` of a workflow's job run is called, and how many are pinned. */
function pinsLabel(t: TFunction<"ci">, j: S["JobDetail"]) {
  const nested = j.actions.filter((a) => a.nested).length;
  const actions = j.actions.filter((a) => a.kind === "action").length;
  const title = t(actions === 0 ? "pins.functions" : actions === j.actions.length ? "pins.actions" : "pins.both");
  const pinned = t("pins.count", { count: j.actions.length });
  return `${title} · ${nested > 0 ? t("pins.as_ran", { pinned, count: nested }) : pinned}`;
}

/** What a workflow job's `uses:` run, pinned: functions from registries and Docker actions' images
 *  to their digest, actions from git repositories to their commit; when the pipeline was created,
 *  or as the job ran for one a function or an action called by tag. */
function Pins({ j }: { j: S["JobDetail"] }) {
  const { t } = useTranslation("ci");
  return (
      <dl className="pins">
        {j.actions.map((a) => {
          // a commit reads best short, a digest after its `sha256:`
          const short = a.digest.startsWith("sha256:") ? a.digest.slice(0, 19) : a.digest.slice(0, 12);
          const from = (name: string) => (a.url ? t("pins.from", { name, url: a.url }) : name);
          return (
            <div key={`${a.nested}-${a.reference}`}>
              <dt className="ellipsis mono" title={from(a.reference)}>
                {a.reference}
              </dt>
              <dd className="mono" title={a.nested ? t("pins.called", { name: from(a.digest) }) : from(a.digest)}>
                {short}
                {a.nested && <span className="muted"> · {t("pins.nested")}</span>}
              </dd>
            </div>
          );
        })}
      </dl>
  );
}

/** The files a job kept: what each is, its size, until when. */
function Kept({ j }: { j: S["JobDetail"] }) {
  const { t } = useTranslation("ci");
  return (
    <div className="stack" style={{ gap: 4 }}>
      {j.artifacts.map((a) => (
        <span key={a.id}>
          {a.file_type} · {a.filename} · {size(a.size)}
          {a.expire_at && <span className="faint"> · {t("job.kept_until", { date: inLocale(new Date(a.expire_at), {}) })}</span>}
        </span>
      ))}
    </div>
  );
}

/** The images, or the charts, it pushed to the project's registry: those a tag of its own still leads to. */
function Pushed({ ctx, images }: { ctx: Ctx; images: S["PushedImage"][] }) {
  return (
    <ul className="pushed-images">
      {images.map((i) => {
        const part = partOf(i.kind);
        const name = i.repository || nameOf(i.location);
        const to = (tag: string) => registryLink(ctx.web, part, i.repository_id, tag);
        const tag = takenBy(i);
        return (
          <li key={`${i.repository_id}:${i.digest}`}>
            <div className="grow">
              <div className="row wrap">
                <Link to={registryLink(ctx.web, part, i.repository_id)}>
                  <strong>{name}</strong>
                </Link>
                <TagChips to={to} tags={i.names} />
                <TagChips to={to} tags={i.shas} sha />
              </div>
              <div className="row-meta">
                <span>{size(i.total_size)}</span>
                {!!i.platforms?.length && <span title={i.platforms.join(", ")}>{platformsText(i.platforms)}</span>}
              </div>
            </div>
            <CopyCommand text={takeCommand(part, i.location, tag)} of={`${name}:${tag}`} />
          </li>
        );
      })}
    </ul>
  );
}

/** A job's state, beside its name: its word, or why it failed. */
function JobState({ j }: { j: S["JobDetail"] }) {
  const { t } = useTranslation("ci");
  if (j.status !== "failed") return <span className="job-state">{statusWord(j.status)}</span>;
  const reason = j.failure_reason ? whyFailed(j.failure_reason) : statusWord("failed");
  const why = j.exit_code != null ? t("job.with_code", { reason, code: j.exit_code }) : reason;
  return <span className={`job-state ${j.allow_failure ? "warn-text" : "danger-text"}`}>{j.allow_failure ? t("job.allowed", { why }) : why}</span>;
}

/** What a job ran on, how long and when, then where its time went. On a phone they fold onto that, a
 *  line over its log that opens them. */
function JobFacts({ ctx, j, parts, onStep }: { ctx: Ctx; j: S["JobDetail"]; parts: Part[]; onStep: (section: string) => void }) {
  const { t } = useTranslation("ci");
  const phone = useMedia("(max-width: 760px)");
  const [open, setOpen] = useState(false);
  const facts: { key: string; name: string; says: ReactNode; className?: string; title?: string }[] = [];
  if (j.runner_description) facts.push({ key: "runner", name: t("job.runner"), says: j.runner_description });
  if (j.image) facts.push({ key: "image", name: t("image"), says: j.image, className: "mono" });
  if (j.duration != null) facts.push({ key: "duration", name: t("duration"), says: <Lasted of={j} />, className: "timed" });
  // until a runner takes it, the wait counts as a job does
  if (j.queued_duration != null && parts.length === 0)
    facts.push({ key: "queued", name: t("job.queued"), says: <Lasted of={{ status: j.started_at ? "" : j.status, started_at: j.queued_at, duration: j.queued_duration }} />, className: "timed" });
  if (j.finished_at) facts.push({ key: "finished", name: t("job.finished"), says: ago(j.finished_at), title: moment(j.finished_at) });
  // each leads to the others, the first one first
  if (j.attempts.length > 1)
    facts.push({
      key: "attempt",
      name: t("job.attempt"),
      className: "attempts",
      says: [...j.attempts].reverse().map((id, i) =>
        id === j.id ? (
          <b key={id} aria-current="page">
            {i + 1}
          </b>
        ) : (
          <Link key={id} to={`${ctx.web}/-/jobs/${id}`} aria-label={t("job.attempt_n", { n: i + 1 })}>
            {i + 1}
          </Link>
        ),
      ),
    });
  if (j.coverage != null) facts.push({ key: "coverage", name: t("coverage"), says: share(j.coverage.toFixed(2)) });
  if (j.environment)
    facts.push({
      key: "environment",
      name: t(j.environment.action === "stop" ? "job.stops" : "job.deploys_to"),
      says: <Link to={`${ctx.web}/-/environments${j.environment.id != null ? `/${j.environment.id}` : ""}`}>{j.environment.name}</Link>,
    });
  if (!facts.length && !parts.length && !j.coverage_report) return null;
  const all = (
    <dl className="facts-bar">
      {facts.map((f) => (
        <div key={f.key}>
          <dt>{f.name}</dt>
          <dd className={f.className} title={f.title}>
            {f.says}
          </dd>
        </div>
      ))}
      {j.coverage_report && <CoverageReport r={j.coverage_report} />}
      {parts.length > 0 && <TimeStrip parts={parts} allowed={j.allow_failure} onStep={onStep} />}
    </dl>
  );
  if (!phone) return all;
  return (
    <div className="job-facts">
      <button type="button" className="job-facts-line" aria-expanded={open} aria-label={t("job.facts")} onClick={() => setOpen(!open)}>
        {!open && parts.length > 0 ? <TimeBar parts={parts} allowed={j.allow_failure} /> : <span className="grow">{t("job.facts")}</span>}
        {!open && j.duration != null && (
          <span className="mono">
            <Lasted of={j} />
          </span>
        )}
        {open ? <ChevronDown size={15} aria-hidden /> : <ChevronRight size={15} aria-hidden />}
      </button>
      {open && all}
    </div>
  );
}

/** The jobs of a pipeline beside the open job's log, in its order, each with its own time (the
 *  pipeline's is its Duration): one job after another reads on as a list, a column of several
 *  jobs is set apart by a rule. */
function JobList({ ctx, p, current }: { ctx: Ctx; p: S["PipelineDetail"]; current: number }) {
  const { t } = useTranslation("ci");
  const live = p.jobs.filter((j) => !j.retried);
  const columns = p.columns.map((depth) => ({ depth, jobs: live.filter((j) => j.depth === depth) })).filter((c) => c.jobs.length);
  return (
    <nav className="job-list" aria-label={t("jobs_title")}>
      {columns.map(({ depth, jobs }, i) => (
        <div key={depth} className={`job-list-column ${i > 0 && (jobs.length > 1 || columns[i - 1].jobs.length > 1) ? "apart" : ""}`}>
          {jobs.map((j) => (
            <Link key={j.id} to={`${ctx.web}/-/jobs/${j.id}`} className={`job-list-item ${j.id === current ? "active" : ""}`} aria-current={j.id === current ? "page" : undefined}>
              <StatusIcon status={j.status} allowFailure={j.allow_failure} size={14} />
              <span className="grow ellipsis">{j.name}</span>
              <span className="mono faint small">{j.status === "manual" ? statusWord("manual") : j.duration != null && <Lasted of={j} />}</span>
            </Link>
          ))}
        </div>
      ))}
    </nav>
  );
}

export function JobPage({ ctx, jobId }: { ctx: Ctx; jobId: number }) {
  const { t } = useTranslation(["ci", "common"]);
  const opening = useJobReady(ctx.p.id, jobId);
  const qc = useQueryClient();
  const confirmRun = useConfirmRun();
  const nav = useNavigate();
  // a job that came after the wait: the last one stays on screen until it arrives
  const q = useQuery({ ...jobQuery(ctx.p.id, jobId), placeholderData: keepPreviousData });
  usePageTitle(q.data?.id === jobId ? t("job.page_title", { name: q.data.name, id: jobId }) : null);
  // status changes: through usePipeline's live updates (the "job" queries too)
  const pipeline = usePipeline(ctx, q.data?.pipeline_iid);
  // what its pipeline broke, over the log: the page comes with it
  const waiting = useWaiting(useQuery({ ...brokenBy(ctx.p.id, q.data?.pipeline_iid ?? 0), enabled: !!q.data }));
  const trace = useTrace(ctx.p.id, jobId, q.data?.status);
  const parsed = useParsed(trace.job, trace.text);
  // its next step: the server counts each one as it starts
  useProjectEvents(ctx.p.id, (ev) => {
    if (ev.type === "job_phase" && ev.job_id === jobId) qc.invalidateQueries({ queryKey: jobQuery(ctx.p.id, jobId).queryKey });
  });
  // a step chosen in its times
  const [to, setTo] = useState<{ job: number; section: string } | null>(null);
  // a job opened from further down: its pane starts at its top, as a page of its own would (Back
  // finds the place it was read at)
  const pane = useRef<HTMLElement>(null);
  const shown = useRef(trace.job);
  const how = useNavigationType();
  useEffect(() => {
    if (shown.current === trace.job) return;
    shown.current = trace.job;
    if (how === "POP") return;
    const top = pane.current?.getBoundingClientRect().top;
    const bar = topbarHeight();
    if (top != null && top < bar) window.scrollTo({ top: window.scrollY + top - bar - 16 });
  }, [trace.job]);
  const run = useAct(() => {
    qc.invalidateQueries({ queryKey: ["job", ctx.p.id] });
    qc.invalidateQueries({ queryKey: ["pipeline", ctx.p.id] });
  });
  // one at a time: a second click would be refused
  const [busy, setBusy] = useState(false);
  // the job on screen, which is the one left while the next one comes (keepPreviousData)
  const send = async (j: S["JobDto"], what: "retry" | "play" | "cancel" | "unschedule") => {
    if (what === "play" && !(await confirmRun(j))) return;
    let retried: number | null = null;
    const done = t(what === "retry" ? "job.retrying" : what === "play" ? "job.started" : what === "unschedule" ? "job.unscheduled" : "job.canceling");
    setBusy(true);
    const worked = await run(async () => (retried = (await api.post<S["JobDto"]>(`/projects/${ctx.p.id}/jobs/${j.id}/${what}`)).id), done);
    setBusy(false);
    if (worked && what === "retry" && retried != null) {
      nav(`${ctx.web}/-/jobs/${retried}`);
    }
  };
  return (
    <Q q={q} hold={waiting || opening}>
      {(j) => {
        const live = isActive(j.status);
        // the log under the job's own header: another job's, while this one's start comes, says it loads
        const log = trace.job === j.id ? { ...trace, parsed } : { job: j.id, parsed: NO_LOG, complete: false, loaded: false, failed: false };
        const parts = j.phases.length > 0 ? partsOf(j, stepsOf(log.parsed, j)) : [];
        const more: More[] = [];
        if (j.actions.length > 0) more.push({ key: "pins", label: pinsLabel(t, j), body: <Pins j={j} /> });
        if (j.artifacts.length > 0) more.push({ key: "artifacts", label: t("job.artifacts", { count: j.artifacts.length }), body: <Kept j={j} /> });
        const images = j.pushed_images.filter((i) => partOf(i.kind) === "containers");
        const charts = j.pushed_images.filter((i) => partOf(i.kind) === "helm");
        if (images.length > 0) more.push({ key: "images", label: t("job.images", { count: images.length }), body: <Pushed ctx={ctx} images={images} /> });
        if (charts.length > 0) more.push({ key: "charts", label: t("job.charts", { count: charts.length }), body: <Pushed ctx={ctx} images={charts} /> });
        return (
          <div className="stack" style={{ gap: 18 }}>
            {pipeline.data && <PipelineHeader ctx={ctx} p={pipeline.data} tab="jobs" />}
            <div className="jobs-split">
              {pipeline.data && <JobList ctx={ctx} p={pipeline.data} current={jobId} />}
              <section ref={pane} className="job-pane" aria-label={t("job.label", { name: j.name })}>
                <div className="job-pane-head">
                  <StatusIcon status={j.status} allowFailure={j.allow_failure} size={18} />
                  <div className="grow job-pane-name">
                    <h2>{j.name}</h2>
                    <JobState j={j} />
                  </div>
                  {j.can_run && (j.status === "manual" || j.status === "scheduled") && (
                    <button className="btn primary small" disabled={busy} aria-busy={busy} onClick={() => send(j, "play")}>
                      <Play size={14} /> {t(j.status === "scheduled" ? "run_now" : "job.run")}
                    </button>
                  )}
                  {j.can_run && j.status === "scheduled" && (
                    <button className="btn small" disabled={busy} aria-busy={busy} onClick={() => send(j, "unschedule")}>
                      {t("job.unschedule")}
                    </button>
                  )}
                  {j.can_run && live && j.status !== "canceling" && (
                    <button className="btn small" disabled={busy} aria-busy={busy} onClick={() => send(j, "cancel")}>
                      <Square size={13} /> {t("common:actions.cancel")}
                    </button>
                  )}
                  {j.can_run && !j.retried && RETRYABLE.includes(j.status) && (
                    <button className="btn small" disabled={busy} aria-busy={busy} onClick={() => send(j, "retry")}>
                      <RotateCcw size={13} /> {t("retry")}
                    </button>
                  )}
                  {j.artifacts.some((a) => a.file_type === "archive") && (
                    <>
                      <Link className="btn small" to={`${ctx.web}/-/jobs/${j.id}/artifacts`}>
                        <FolderOpen size={13} /> {t("job.browse")}
                      </Link>
                      <a className="btn small" href={`/api/v1/projects/${ctx.p.id}/jobs/${j.id}/artifacts`}>
                        <Download size={13} /> {t("artifacts_title")}
                      </a>
                    </>
                  )}
                  {(j.trace_size > 0 || log.parsed.lines.length > 0) && (
                    <a className="btn small" href={`/api/v1/projects/${ctx.p.id}/jobs/${j.id}/raw`} target="_blank" rel="noreferrer">
                      <FileText size={13} /> {t("job.raw")}
                    </a>
                  )}
                </div>
                <JobFacts ctx={ctx} j={j} parts={parts} onStep={(section) => setTo({ job: j.id, section })} />
                {j.retried && j.attempts[0] !== j.id && (
                  <p className="small" style={{ margin: 0 }}>
                    <Link to={`${ctx.web}/-/jobs/${j.attempts[0]}`}>{t("job.newer")}</Link>
                  </p>
                )}
                {j.status === "scheduled" && j.scheduled_at && (
                  <div className="alert">{t("job.delayed", { date: moment(j.scheduled_at), when: until(j.scheduled_at) })}</div>
                )}
                {j.status === "waiting_for_resource" && <div className="alert">{t("job.resource_group")}</div>}
                {j.status === "pending" && (
                  <div className={j.pending_reason ? "alert warn" : "alert"}>
                    {j.pending_reason ? <WhyPending reason={j.pending_reason} tags={j.tags} /> : t(j.builtin ? "pending.builtin" : "pending.waiting")}{" "}
                    {/* the runners are in the settings: the way there for those who open them */}
                    {ctx.p.can_admin ? (
                      <Trans
                        t={t}
                        i18nKey={j.pending_reason ? "pending.see" : j.tags.length ? "pending.with_tags" : "pending.any"}
                        values={{ tags: j.tags.map((tag) => t("pending.tag", { tag })).join(", ") }}
                        components={{ a: <Link to={`${ctx.web}/-/settings/ci_cd`} /> }}
                      />
                    ) : (
                      t("pending.maintainer")
                    )}
                  </div>
                )}
                <LogView key={log.job} parsed={log.parsed} live={live && !log.complete} loading={!log.loaded} cut={!live && log.failed} times={new Map(parts.flatMap((p) => (p.section ? [[p.section, p]] : [])))} to={to?.job === log.job ? to : null} more={more} />
              </section>
            </div>
          </div>
        );
      }}
    </Q>
  );
}

/** What a job's coverage report held: its files, those the repository lacks, and what went wrong. */
function CoverageReport({ r }: { r: S["CoverageReportInfo"] }) {
  const { t } = useTranslation("ci");
  const files = t("coverage_report.files", { count: r.files });
  return (
    <div>
      <dt>{t("coverage_report.title")}</dt>
      <dd>
        {r.unresolved > 0 ? t("coverage_report.unresolved", { files, count: r.unresolved }) : files}
        {r.truncated && <div className="small muted">{t("coverage_report.truncated")}</div>}
        {r.error && <div className="small muted">{r.error}</div>}
      </dd>
    </div>
  );
}

/** Why no runner takes a pending job, in words: the server's reason, with the job's tags. */
function WhyPending({ reason, tags }: { reason: NonNullable<S["JobDetail"]["pending_reason"]>; tags: string[] }) {
  const { t } = useTranslation("ci");
  const named = tags.map((tag, i) => (
    <span key={tag}>
      {i > 0 && ", "}
      <code>{tag}</code>
    </span>
  ));
  switch (reason) {
    case "no_tags":
    case "no_host_executor":
      return <Trans t={t} i18nKey={`pending.${reason}`} components={{ tags: <>{named}</> }} />;
    case "untagged_not_taken":
    case "no_image_executor":
    case "offline":
      return t(`pending.${reason}`);
  }
}
