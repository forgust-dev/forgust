import { createContext, useCallback, useContext, useEffect, useId, useMemo, useState, type ReactNode } from "react";
import { useLocation } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { useNav } from "./nav";

type Own = { key: string; title: string };

type Register = { set: (key: string, title: string) => void; drop: (key: string) => void };

const TitleCtx = createContext<Register>({ set: () => {}, drop: () => {} });

/**
 * The browser's tab names the page: what it shows first (the name a page gives itself,
 * else its breadcrumbs, the last first), then its project or group or the admin area, then the site. Tabs,
 * history and bookmarks are told apart by their start. While a page's context loads, the
 * last title stays.
 */
export function TitleProvider({ children }: { children: ReactNode }) {
  const nav = useNav();
  // the names given by the pages on screen (usePageTitle), in the order they first gave one: the
  // last is shown. A name that changes (its data refetched) keeps its place, so it never takes
  // the tab back from one given later (a form opened in the page, a "Not found")
  const [owns, setOwns] = useState<Own[]>([]);
  const set = useCallback((key: string, title: string) => {
    setOwns((o) => (o.some((x) => x.key === key) ? o.map((x) => (x.key === key ? { key, title } : x)) : [...o, { key, title }]));
  }, []);
  const drop = useCallback((key: string) => setOwns((o) => o.filter((x) => x.key !== key)), []);
  const register = useMemo(() => ({ set, drop }), [set, drop]);
  const own = owns.at(-1)?.title;
  const { t } = useTranslation("nav");
  const area = /^\/admin(\/|$)/.test(useLocation().pathname) ? t("menu.admin_area") : null;
  useEffect(() => {
    if (nav.kind === "pending") return;
    const at = nav.kind === "project" ? { path: nav.project.full_path, crumbs: nav.crumbs } : nav.kind === "group" ? { path: nav.group.full_path, crumbs: nav.crumbs } : null;
    const parts = own ? [own] : (at?.crumbs ?? []).map((c) => c.label).reverse();
    if (at) parts.push(at.path);
    else if (area && own !== area) parts.push(area);
    parts.push("Forgust");
    document.title = parts.join(" · ");
  }, [nav, own, area]);
  return <TitleCtx.Provider value={register}>{children}</TitleCtx.Provider>;
}

/**
 * The page's own name in the tab ("Fix the login · Issue #12"); its project or group and
 * the site follow. Nothing yet (its data still loading): the breadcrumbs stand in.
 */
export function usePageTitle(title: string | null | undefined) {
  const { set, drop } = useContext(TitleCtx);
  const key = useId();
  useEffect(() => {
    if (title) set(key, title);
    else drop(key);
  }, [set, drop, key, title]);
  useEffect(() => () => drop(key), [drop, key]);
}
