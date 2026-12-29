import { useEffect, useState } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useQuery } from "../api/query";
import { api, enc, isRefusal, qs, type S } from "../api/client";
import { ago } from "../words";
import { Empty, FilterTabs, ListHead, Marked, Q, SearchField, Pager, Spinner, useDebounced } from "../components/ui";
import { Segmented } from "../components/controls";
import { ProjectRow } from "./Dashboard";
import { CodeSearch } from "./SearchCode";
import { StateMark, issueLook, mrLook } from "../components/states";
import { unlessLeft } from "../shell/arrive";
import { pathFrom, placesFrom, type Origin } from "../shell/places";

type Scope = "projects" | "issues" | "merge_requests" | "code";
const SCOPES: readonly Scope[] = ["issues", "merge_requests", "projects", "code"];
const PER_PAGE = 20;
/** What says where the search looks, in the address of its page (`shell/places.ts`). */
const WHERE = ["project_id", "group_id", "in"];

/** The project or the group the search started from (`project_id` or `group_id` in the address): whoever
 *  comes from its pages has it already, by its id. A link from before may hold a project's path. */
function useOrigin(params: URLSearchParams) {
  const project = params.get("project_id");
  const said = project || params.get("group_id") || "";
  const id = /^\d+$/.test(said) ? Number(said) : enc(said);
  const kind = project ? "project" : "group"; // not words: a kind
  const read = useQuery({
    queryKey: [kind, id],
    queryFn: () => api.get<Origin["it"]>(`/${kind}s/${id}`),
    enabled: !!said,
    staleTime: 60_000,
  });
  const origin = said && read.data ? ({ kind, it: read.data } as Origin) : null;
  return { origin, kind, read, asked: !!said } as const;
}

/** Projects, issues and merge requests by title, code by its text: across the instance, or in the
 *  project, the group or the organization the search started from. */
export function SearchPage() {
  const { t } = useTranslation(["search", "nav"]);
  const [params, setParams] = useSearchParams();
  const q = params.get("q") ?? "";
  const { origin, kind, read, asked } = useOrigin(params);
  const places = placesFrom(origin);
  const place = places.find((p) => p.at.in === (params.get("in") ?? undefined)) ?? places[0];
  // everywhere needs to know nothing of where it started
  const unknown = asked && !origin && params.get("in") !== "everywhere";
  // a project holds no other, and its code may not be for whoever searches
  const scopes = SCOPES.filter((s) => (s !== "projects" || !place.asks.project_id) && (s !== "code" || place.code));
  // the tab picked; none: the first that finds something, as the server picks it
  const picked = scopes.find((s) => s === params.get("scope")) ?? null;
  const state = params.get("state") ?? "all";
  const page = Number(params.get("page") ?? "1");
  const [term, setTerm] = useState(q);
  useEffect(() => setTerm(q), [q]);
  // typing settles before it searches
  const settled = useDebounced(term.trim(), 300);
  useEffect(() => {
    if (settled === q) return;
    // where it looks stays, and the filters of a code search, while its text changes, as a tab
    // picked does; else the new text opens on what it finds
    const next = new URLSearchParams(params);
    next.delete("page");
    if (picked !== "code") for (const k of [...next.keys()]) if (!WHERE.includes(k)) next.delete(k);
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
    // a state is the shown tab's: it stays on it; so does another place, unless this one had nothing
    else if (!picked && (k !== "in" || items)) next.set("scope", scope);
    setParams(next, { replace: true });
  };
  // on the code tab this only fetches the counts of the other tabs (titles
  // hold 200 characters at most); the code itself is `CodeSearch`'s request.
  // None picked: one request, the server answers the first tab that finds something
  const titles = picked === "code" ? "all" : (picked ?? "first");
  const r = useQuery({
    queryKey: ["search", q, place.asks, titles, state, page],
    queryFn: () => api.get<S["SearchResults"]>(`/search${qs({ q, ...place.asks, scope: titles, state: titles === "projects" || titles === "all" ? undefined : state, page, per_page: PER_PAGE })}`),
    enabled: !!q && q.length <= 200 && !unknown,
    placeholderData: (prev) => prev,
  });
  // none picked: the tab answered, and while another term loads, the one shown (no
  // other tab lights up on the way)
  const scope: Scope = picked ?? SCOPES.find((s) => s === r.data?.scope) ?? "issues";
  const items = scope === "projects" ? r.data?.projects.length : scope === "issues" ? r.data?.issues.length : r.data?.merge_requests.length;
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
          {places.length > 1 && (
            <nav className="scope-chips" aria-label={t("page.where")}>
              {places.map((p) => (
                <button key={p.at.in ?? "here"} type="button" aria-pressed={p === place} title={p.name} onClick={() => set("in", p.at.in ?? "")}>
                  <span className="ellipsis">{p.name ? t("place.in", { place: p.name }) : t("place.everywhere")}</span>
                </button>
              ))}
            </nav>
          )}
        </div>
        {unknown ? (
          isRefusal(read.error) ? (
            <Empty>
              <Trans t={t} i18nKey={`page.gone.${kind}`} components={{ a: <Link to={`/search${qs({ q, scope: picked })}`} /> }} />
            </Empty>
          ) : (
            <Q q={read}>{() => null}</Q>
          )
        ) : !q ? (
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
                  ...(scopes.includes("projects") ? [{ value: "projects" as const, label: t("nav:menu.projects"), count: r.data?.counts.projects }] : []),
                  ...(scopes.includes("code") ? [{ value: "code" as const, label: t("nav:menu.code") }] : []),
                ]}
              />
            </div>
            {scope === "code" ? (
              <CodeSearch params={params} place={place} set={set} />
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
                          <Trans t={t} i18nKey={!place.name ? "page.nothing" : place.code ? "page.nothing_in" : "page.nothing_in_titles"} values={{ term: q, place: place.name }} components={{ a: <Link to={`/search${qs({ q, ...place.at, scope: "code" })}`} /> }} />
                        </Empty>
                      ) : (
                        <Empty>{t(`page.none.${listed}`, { term: q })}</Empty>
                      );
                    }
                    if (scope === "projects")
                      return (
                        <div className="list rows search-results">
                          {d.projects.map((p) => (
                            <ProjectRow key={p.id} p={p} term={q} />
                          ))}
                        </div>
                      );
                    const kind = scope === "issues" ? "issues" : "merge_requests";
                    const sigil = scope === "issues" ? "#" : "!";
                    return (
                      <div className="list rows search-results">
                        {(scope === "issues" ? d.issues : d.merge_requests).map((i) => (
                          <div className="item whole-title" key={`${i.project_id}-${i.iid}`}>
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
                                  {pathFrom(place.path, i.project_path)}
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
