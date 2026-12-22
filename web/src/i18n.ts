/* The app's words, in the reader's language. English is the source: its catalogs
 * (locales/en) ship in the main bundle and stand in for whatever a language does not have
 * yet; another language's load when it is the one chosen. Translators write them in Accent
 * (TRANSLATING.md at the repository's root), a catalog here being a document there. */
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import auth from "./locales/en/auth.json";
import common from "./locales/en/common.json";
import home from "./locales/en/home.json";
import nav from "./locales/en/nav.json";
import shell from "./locales/en/shell.json";
import { PSEUDO, pseudo } from "./pseudo";
import { readPref, writePref } from "./shell/theme";

const en = { auth, common, home, nav, shell };

// `t("…")` only takes keys the English catalogs have: the typecheck finds the others
declare module "i18next" {
  interface CustomTypeOptions {
    defaultNS: "common";
    resources: typeof en;
  }
}

/** The languages one can choose, each by its own name. */
export const LANGUAGES = [
  { value: "en", label: "English" },
  { value: "fr", label: "Français" },
] as const;
export type Language = (typeof LANGUAGES)[number]["value"];

const catalogs = import.meta.glob<Record<string, unknown>>(["./locales/*/*.json", "!./locales/en/*.json"], { import: "default" });

async function load(lng: Language | typeof PSEUDO) {
  if (lng === PSEUDO) {
    for (const [ns, words] of Object.entries(en)) i18next.addResourceBundle(lng, ns, pseudo(words));
    return;
  }
  await Promise.all(
    Object.entries(catalogs).map(async ([path, read]) => {
      const [, of, ns] = /\/([^/]+)\/([^/]+)\.json$/.exec(path)!;
      if (of === lng && !i18next.hasResourceBundle(lng, ns)) i18next.addResourceBundle(lng, ns, await read());
    }),
  );
}

void i18next.use(initReactI18next).init({
  lng: "en",
  fallbackLng: "en",
  resources: { en },
  defaultNS: "common",
  // a string not translated yet may come empty: the English one shows
  returnEmptyString: false,
  // React escapes what it renders
  interpolation: { escapeValue: false },
  react: { useSuspense: false },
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
 *  chosen, whatever the browser asks for: most pages are not translated yet. */
export const languageReady = (() => {
  const kept = readPref<string>("language", "en");
  const lng = kept === PSEUDO ? PSEUDO : LANGUAGES.find((l) => l.value === kept)?.value;
  return lng && lng !== "en" ? show(lng).catch(() => {}) : Promise.resolve();
})();
