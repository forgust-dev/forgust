import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { useInfiniteQuery, useQuery } from "../api/query";
import { CaseSensitive, FileCode, Regex, X } from "lucide-react";
import { api, qs, refLink, type S } from "../api/client";
import { Empty, ErrorBox, MoreFailed, readError, Spinner, useDebounced } from "../components/ui";
import { Combobox } from "../components/controls";
import { unlessLeft } from "../shell/arrive";

const PER_PAGE = 20;

/** The lines of one file that match, with their real numbers, linked to the file. */
function FileHit({ f }: { f: S["CodeHit"] }) {
  const { t } = useTranslation("search");
  const blob = refLink(`/${f.project_path}`, "blob", f.ref, f.path);
  const shown = f.chunks.reduce((n, c) => n + c.lines.filter((l) => l.includes("<mark>")).length, 0);
  return (
    <section className="code-hit" aria-label={`${f.project_path}: ${f.path}`}>
      <header className="code-hit-head">
        <FileCode size={15} className="faint" />
        <span className="code-hit-path">
          <Link to={`/${f.project_path}`} className="muted">
            {f.project_path}
          </Link>
          <span className="faint"> / </span>
          <Link to={blob}>{f.path}</Link>
        </span>
        {f.language && <span className="badge">{f.language}</span>}
        <span className="faint small code-hit-count">{f.matches > shown ? t("code.lines_shown", { shown, count: f.matches }) : t("code.lines", { count: f.matches })}</span>
      </header>
      {f.chunks.map((c) => (
        <div className="code code-wrap code-hit-chunk" key={c.start}>
          {c.lines.map((html, i) => (
            <div className="code-line" key={i}>
              <span className="ln">
                <Link to={`${blob}#L${c.start + i}`}>{c.start + i}</Link>
              </span>
              <span className="src" dangerouslySetInnerHTML={{ __html: html || " " }} />
            </div>
          ))}
        </div>
      ))}
    </section>
  );
}

/** A filter typed into the toolbar: it settles before it is put in the address. */
function FilterInput({ value, onChange, placeholder, width }: { value: string; onChange: (v: string) => void; placeholder: string; width: number }) {
  const [text, setText] = useState(value);
  useEffect(() => setText(value), [value]);
  const settled = useDebounced(text.trim(), 300);
  useEffect(() => {
    if (settled !== value) return unlessLeft(() => onChange(settled));
  }, [settled]);
  return <input type="search" value={text} placeholder={placeholder} aria-label={placeholder} style={{ width }} onChange={(e) => setText(e.target.value)} />;
}

/**
 * Text inside the files of default branches. `params` is the address: `q`,
 * `regex`, `case`, `path`, `file`, `lang`, and `project_id` or `group_id` to search one
 * place. `set` changes one of them ("" removes it).
 */
export function CodeSearch({ params, set }: { params: URLSearchParams; set: (k: string, v: string) => void }) {
  const { t } = useTranslation(["search", "common"]);
  const q = params.get("q") ?? "";
  const regex = params.get("regex") === "1";
  const exact = params.get("case") === "1";
  const path = params.get("path") ?? "";
  const file = params.get("file") ?? "";
  const lang = params.get("lang") ?? "";
  const project = params.get("project_id") ?? "";
  const group = params.get("group_id") ?? "";
  const r = useInfiniteQuery({
    queryKey: ["search-code", q, regex, exact, path, file, lang, project, group],
    queryFn: ({ pageParam }) =>
      api.get<S["CodeResults"]>(
        `/search/code${qs({ q, regex: regex || undefined, case_sensitive: exact || undefined, path, filename: file, language: lang, project_id: project, group_id: group, after: pageParam, per_page: PER_PAGE })}`,
      ),
    initialPageParam: "",
    getNextPageParam: (last) => last.next ?? undefined,
    enabled: !!q,
    retry: false,
  });
  // a file's language comes from its extension: the list is what the server knows
  const languages = useQuery({ queryKey: ["search-code-languages"], queryFn: () => api.get<string[]>("/search/code/languages"), staleTime: Infinity });
  const files = r.data?.pages.flatMap((p) => p.files) ?? [];
  const partial = r.data?.pages.some((p) => p.partial) ?? false;
  const notIndexed = r.data?.pages[0]?.not_indexed ?? 0;
  return (
    // spaced as the page's other tabs: their results start where these do
    <div className="stack" style={{ gap: 14 }}>
      <div className="row wrap code-search-filters">
        <button type="button" className="btn" aria-pressed={exact} onClick={() => set("case", exact ? "" : "1")} title={t("code.case_hint")}>
          <CaseSensitive size={15} /> {t("code.case")}
        </button>
        <button type="button" className="btn" aria-pressed={regex} onClick={() => set("regex", regex ? "" : "1")} title={t("code.regex_hint")}>
          <Regex size={14} /> {t("code.regex")}
        </button>
        <FilterInput value={path} onChange={(v) => set("path", v)} placeholder={t("code.path")} width={170} />
        <FilterInput value={file} onChange={(v) => set("file", v)} placeholder={t("code.file")} width={130} />
        <Combobox
          label={t("code.language")}
          value={lang}
          onChange={(v) => set("lang", v)}
          style={{ width: 170 }}
          options={[{ value: "", label: t("code.any_language") }, ...(languages.data ?? []).map((l) => ({ value: l.toLowerCase(), label: l }))]}
        />
        {(project || group) && (
          <span className="pill">
            {t("code.in", { place: project || group })}
            <button type="button" className="icon-btn" aria-label={t("code.everywhere")} title={t("code.everywhere")} onClick={() => set(project ? "project_id" : "group_id", "")}>
              <X size={12} />
            </button>
          </span>
        )}
      </div>
      {notIndexed > 0 && (
        <p className="small muted" style={{ margin: 0 }}>
          {t("code.not_indexed", { count: notIndexed })}
        </p>
      )}
      {r.isLoading ? (
        <Spinner />
      ) : readError(r) ? (
        <ErrorBox error={r.error} />
      ) : files.length === 0 ? (
        <Empty>{t(partial ? "code.none_so_far" : "code.none", { term: q })}</Empty>
      ) : (
        <>
          {files.map((f) => (
            <FileHit key={`${f.project_id}:${f.path}`} f={f} />
          ))}
          {partial && <p className="small muted">{t("code.partial")}</p>}
          <MoreFailed q={r} />
          {r.hasNextPage && (
            <div className="pager">
              <button className="btn" disabled={r.isFetchingNextPage} onClick={() => r.fetchNextPage()}>
                {r.isFetchingNextPage ? t("common:select.searching") : t("code.more")}
              </button>
            </div>
          )}
        </>
      )}
    </div>
  );
}
