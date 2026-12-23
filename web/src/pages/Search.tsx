import { useEffect, useState } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery } from "../api/query";
import { FolderGit2 } from "lucide-react";
import { api, qs, type S } from "../api/client";
import { ago } from "../words";
import { Empty, FilterTabs, ListHead, Q, SearchField, Pager, Spinner, useDebounced } from "../components/ui";
import { Segmented } from "../components/controls";
import { CodeSearch } from "./SearchCode";
import { StateMark, issueLook, mrLook } from "../components/states";
import { unlessLeft } from "../shell/arrive";

type Scope = "projects" | "issues" | "merge_requests" | "code";
const SCOPES: readonly Scope[] = ["issues", "merge_requests", "projects", "code"];
const PER_PAGE = 20;

/** `text` with what was searched for marked, as the code results mark theirs (the
 *  search ignores case). */
function Marked({ text, term }: { text: string; term: string }) {
  if (!term) return <>{text}</>;
  const parts = text.split(new RegExp(`(${term.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")})`, "gi"));
  // the separator is captured: every other part is a match
  return <>{parts.map((p, i) => (i % 2 ? <mark key={i}>{p}</mark> : p))}</>;
}

/** Projects, issues and merge requests across the instance, by title; code by its text. */
export function SearchPage() {
  const { t } = useTranslation(["search", "nav"]);
  const [params, setParams] = useSearchParams();
  const q = params.get("q") ?? "";
  // the tab picked; none: the first that finds something, as the server picks it
  const picked = SCOPES.find((s) => s === params.get("scope")) ?? null;
  const state = params.get("state") ?? "all";
  const page = Number(params.get("page") ?? "1");
  const [term, setTerm] = useState(q);
  useEffect(() => setTerm(q), [q]);
  // typing settles before it searches
  const settled = useDebounced(term.trim(), 300);
  useEffect(() => {
    if (settled === q) return;
    // the filters of a code search stay while its text changes, as a tab picked does;
    // else the new text opens on what it finds
    const next = new URLSearchParams(picked === "code" ? params : {});
    next.delete("page");
    if (settled) {
      next.set("q", settled);
      if (picked) next.set("scope", picked);
    } else next.delete("q");
    return unlessLeft(() => setParams(next, { replace: true }));
  }, [settled]);
  /** Change one parameter of the address ("" removes it). */
  const set = (k: string, v: string) => {
    const next = new URLSearchParams(params);
    if (v) next.set(k, v);
    else next.delete(k);
    next.delete("page");
    if (k === "scope") next.delete("state");
    // a state is the shown tab's: it stays on it
    else if (!picked) next.set("scope", scope);
    setParams(next, { replace: true });
  };
  // on the code tab this only fetches the counts of the other tabs (titles
  // hold 200 characters at most); the code itself is `CodeSearch`'s request.
  // None picked: one request, the server answers the first tab that finds something
  const titles = picked === "code" ? "all" : (picked ?? "first");
  const r = useQuery({
    queryKey: ["search", q, titles, state, page],
    queryFn: () => api.get<S["SearchResults"]>(`/search${qs({ q, scope: titles, state: titles === "projects" || titles === "all" ? undefined : state, page, per_page: PER_PAGE })}`),
    enabled: !!q && q.length <= 200,
    placeholderData: (prev) => prev,
  });
  // none picked: the tab answered, and while another term loads, the one shown (no
  // other tab lights up on the way)
  const scope: Scope = picked ?? SCOPES.find((s) => s === r.data?.scope) ?? "issues";
  const items = scope === "projects" ? (r.data?.projects.length ?? 0) : scope === "issues" ? (r.data?.issues.length ?? 0) : (r.data?.merge_requests.length ?? 0);
  // the list's sentences: one a tab, or one for each of its states
  const listed = scope === "projects" ? "projects" : scope === "merge_requests" ? (`merge_requests.${state === "opened" || state === "merged" || state === "closed" ? state : "all"}` as const) : (`issues.${state === "opened" || state === "closed" ? state : "all"}` as const);
  // what the list holds, in words, and so where the search looks
  const about = t(`page.about.${listed}`, { term: q });
  return (
    <div className="page">
      <div className="stack list-page">
        <ListHead title={t("page.title")} />
        <div className="search-page-field">
          <SearchField value={term} onChange={setTerm} placeholder={t("page.field")} autoFocus={!q} />
        </div>
        {!q ? (
          <Empty>{t("page.empty")}</Empty>
        ) : (
          <>
            <div className="list-toolbar">
              <FilterTabs
                label={t("page.what")}
                value={scope}
                onChange={(v) => set("scope", v)}
                options={[
                  { value: "issues", label: t("nav:menu.issues"), count: r.data?.counts.issues },
                  { value: "merge_requests", label: t("nav:menu.merge_requests"), count: r.data?.counts.merge_requests },
                  { value: "projects", label: t("nav:menu.projects"), count: r.data?.counts.projects },
                  { value: "code", label: t("nav:menu.code") },
                ]}
              />
            </div>
            {scope === "code" ? (
              <CodeSearch params={params} set={set} />
            ) : (
              <>
                {/* as tall on every tab as the code's filters are: the list stays put */}
                <div className="search-bar">
                  <span className={`search-about muted${scope === "projects" ? "" : " with-state"}`} title={about}>
                    {about}
                  </span>
                  {scope !== "projects" && (
                    <Segmented
                      label={t("page.state")}
                      value={state}
                      onChange={(v) => set("state", v === "all" ? "" : v)}
                      options={[
                        { value: "all", label: t(`page.filter.${scope}.all`) },
                        { value: "opened", label: t(`page.filter.${scope}.opened`) },
                        ...(scope === "merge_requests" ? [{ value: "merged", label: t("page.filter.merge_requests.merged") }] : []),
                        { value: "closed", label: t(`page.filter.${scope}.closed`) },
                      ]}
                    />
                  )}
                </div>
                <Q q={r}>
                  {(d) => {
                    const list = scope === "projects" ? d.projects : scope === "issues" ? d.issues : d.merge_requests;
                    // another tab's answer, shown while this one's comes: neither "nothing"
                    // nor its rows
                    if (r.isPlaceholderData && (list.length === 0 || (picked !== null && d.scope !== titles))) return <Spinner />;
                    if (list.length === 0) {
                      const none = d.counts.issues + d.counts.merge_requests + d.counts.projects === 0;
                      return none ? (
                        <Empty>
                          <Trans t={t} i18nKey="page.nothing" values={{ term: q }} components={{ a: <Link to={`/search${qs({ q, scope: "code" })}`} /> }} />
                        </Empty>
                      ) : (
                        <Empty>{t(`page.none.${listed}`, { term: q })}</Empty>
                      );
                    }
                    if (scope === "projects")
                      return (
                        <div className="list rows search-results">
                          {d.projects.map((p) => (
                            <div className="item" key={p.id}>
                              <span className="row-icon faint">
                                <FolderGit2 size={16} />
                              </span>
                              <div className="grow" style={{ minWidth: 0 }}>
                                <div className="row-title">
                                  <Link to={`/${p.full_path}`} className="ellipsis">
                                    <Marked text={p.full_path} term={q} />
                                  </Link>
                                </div>
                                {p.description && <div className="row-desc ellipsis">{p.description}</div>}
                              </div>
                              <span className="row-time">{ago(p.last_activity_at)}</span>
                            </div>
                          ))}
                        </div>
                      );
                    const kind = scope === "issues" ? "issues" : "merge_requests";
                    const sigil = scope === "issues" ? "#" : "!";
                    return (
                      <div className="list rows search-results">
                        {(scope === "issues" ? d.issues : d.merge_requests).map((i) => (
                          <div className="item" key={`${i.project_id}-${i.iid}`}>
                            {scope === "issues" ? (
                              <StateMark look={issueLook(i.state)} className="row-icon" />
                            ) : (
                              <StateMark look={mrLook(i.state)} className="row-icon" />
                            )}
                            <div className="grow" style={{ minWidth: 0 }}>
                              <div className="row-title">
                                <Link to={`/${i.project_path}/-/${kind}/${i.iid}`} className="ellipsis">
                                  <Marked text={i.title} term={q} />
                                </Link>
                              </div>
                              <div className="row-meta">
                                <span>
                                  {i.project_path}
                                  {sigil}
                                  {i.iid}
                                </span>
                                <span>{t(`page.is.${kind}.${i.state as "opened"}`, { defaultValue: i.state })}</span>
                                {i.author_username && <span>{t("page.by", { name: i.author_username })}</span>}
                              </div>
                            </div>
                            <span className="row-time">{ago(i.updated_at)}</span>
                          </div>
                        ))}
                      </div>
                    );
                  }}
                </Q>
                <Pager q={r} page={page} count={items} perPage={PER_PAGE} onPage={(n) => set("page", String(n))} />
              </>
            )}
          </>
        )}
      </div>
    </div>
  );
}
