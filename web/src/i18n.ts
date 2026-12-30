/* The app's words, in the reader's language. English is the source: its catalogs
 * (locales/en) stand in for whatever a language does not have yet. Those every page needs ship
 * in the main bundle; a page's own load with its code (`withWords`). Another language's load
 * when it is the one chosen. Translators write them in Accent (TRANSLATING.md at the
 * repository's root), a catalog here being a document there. */
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import auth from "./locales/en/auth.json";
import blocks from "./locales/en/blocks.json";
import common from "./locales/en/common.json";
import dashboard from "./locales/en/dashboard.json";
import home from "./locales/en/home.json";
import nav from "./locales/en/nav.json";
import search from "./locales/en/search.json";
import shell from "./locales/en/shell.json";
import { PSEUDO, pseudo } from "./pseudo";
import { readPref, writePref } from "./shell/theme";

const en = { auth, blocks, common, dashboard, home, nav, search, shell };

/** The catalogs that load with the pages that need them. */
type PageWords = {
  account: typeof import("./locales/en/account.json");
  admin: typeof import("./locales/en/admin.json");
  analytics: typeof import("./locales/en/analytics.json");
  audit: typeof import("./locales/en/audit.json");
  ci: typeof import("./locales/en/ci.json");
  code: typeof import("./locales/en/code.json");
  commits: typeof import("./locales/en/commits.json");
  group: typeof import("./locales/en/group.json");
  ide: typeof import("./locales/en/ide.json");
  import: typeof import("./locales/en/import.json");
  issues: typeof import("./locales/en/issues.json");
  mergeRequests: typeof import("./locales/en/mergeRequests.json");
  milestones: typeof import("./locales/en/milestones.json");
  overview: typeof import("./locales/en/overview.json");
  project: typeof import("./locales/en/project.json");
  security: typeof import("./locales/en/security.json");
  settings: typeof import("./locales/en/settings.json");
  smartView: typeof import("./locales/en/smartView.json");
  turns: typeof import("./locales/en/turns.json");
};
type Namespace = keyof typeof en | keyof PageWords;

// `t("…")` only takes keys the English catalogs have: the typecheck finds the others
declare module "i18next" {
  interface CustomTypeOptions {
    defaultNS: "common";
    resources: typeof en & PageWords;
  }
}

/** The languages one can choose, each by its own name, in the order of those names. */
export const LANGUAGES = [
  { value: "en", label: "English" }, // not words: the language's own name
  { value: "es", label: "Español" }, // not words: the language's own name
  { value: "fr", label: "Français" }, // not words: the language's own name
] as const;
export type Language = (typeof LANGUAGES)[number]["value"];

const catalogs = import.meta.glob<Record<string, unknown>>(["./locales/*/*.json", "!./locales/en/{auth,blocks,common,dashboard,home,nav,search,shell}.json"], { import: "default" });

/** What the pages opened so far say, and every page: what a language chosen has to have. */
const used = new Set<Namespace>(Object.keys(en) as Namespace[]);

/** Added without a word: what says them is drawn once they are here (a page, a language chosen), and each
 *  catalog told of draws again everything on screen. `late`: once it shows in English for want of them. */
async function loadOne(lng: Language | typeof PSEUDO, ns: Namespace, late = () => false) {
  if (i18next.hasResourceBundle(lng, ns)) return;
  const add = (words: object) => void i18next.addResourceBundle(lng, ns, words, false, false, { silent: !late(), skipCopy: true });
  if (lng === PSEUDO) {
    await loadOne("en", ns);
    add(pseudo(i18next.getResourceBundle("en", ns)));
    return;
  }
  // a language that has not this catalog yet: English shows
  const words = await catalogs[`./locales/${lng}/${ns}.json`]?.();
  if (words) add(words);
}

const load = (lng: Language | typeof PSEUDO) => Promise.all([...used].map((ns) => loadOne(lng, ns)));

/** `p`, or 1.5 s at most: on a connection that stalls, English shows until the words come. */
export const soon = (p: Promise<unknown>) => Promise.race([p.catch(() => {}), new Promise((done) => setTimeout(done, 1500))]);

/** A page's code (`chunk`), with the catalogs it reads: `chunk(withWords(["issues"], () => import("./Issues")))`. */
export const withWords =
  <M>(names: (keyof PageWords)[], code: () => Promise<M>) =>
  async (): Promise<M> => {
    for (const ns of names) used.add(ns);
    let drawn = false;
    const [m] = await Promise.all([code(), ...names.map((ns) => loadOne("en", ns)), soon(Promise.all(names.map((ns) => loadOne(asked, ns, () => drawn))))]);
    drawn = true;
    return m;
  };

void i18next.use(initReactI18next).init({
  lng: "en",
  fallbackLng: "en",
  resources: { en },
  defaultNS: "common",
  // a string not translated yet may come empty: the English one shows
  returnEmptyString: false,
  // React escapes what it renders
  interpolation: { escapeValue: false },
  // words that come late (`soon`) show as they do
  react: { useSuspense: false, bindI18nStore: "added" },
});

i18next.on("languageChanged", (lng) => {
  document.documentElement.lang = lng;
});

let asked: Language | typeof PSEUDO = "en";
async function show(lng: Language | typeof PSEUDO) {
  asked = lng;
  await load(lng);
  // another one chosen while this one loaded: that one shows
  if (asked === lng) await i18next.changeLanguage(lng);
}

/** Change the language, kept in this browser. Rejects, the language as it was, when its catalogs cannot load. */
export async function setLanguage(lng: Language) {
  await show(lng);
  if (asked === lng) writePref("language", lng);
}

/** The language chosen in this browser, there before the first render. English until one is
 *  chosen, whatever the browser asks for. */
export const languageReady = (() => {
  const kept = readPref<string>("language", "en");
  const lng = kept === PSEUDO ? PSEUDO : LANGUAGES.find((l) => l.value === kept)?.value;
  return lng && lng !== "en" ? show(lng).catch(() => {}) : Promise.resolve();
})();
