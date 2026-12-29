import en from "../locales/en/nav.json";

/** Your settings' pages, in the order the sidebar lists them when you are in them; each
 *  one takes its title from here (`label`: its English name, whatever the language). `path` is under /profile ("" is the profile itself). */
export const PROFILE_PAGES = [
  { path: "", label: en.profile.profile },
  { path: "keys", label: en.profile.keys },
  { path: "gpg_keys", label: en.profile.gpg_keys },
  { path: "tokens", label: en.profile.tokens },
  { path: "assistants", label: en.profile.assistants },
  { path: "security", label: en.profile.security },
  { path: "sessions", label: en.profile.sessions },
  { path: "notifications", label: en.profile.notifications },
  { path: "appearance", label: en.profile.appearance },
] as const satisfies readonly { path: string; label: string }[];

/** What your profile is called in its own address, `/profile/profile`: `/profile` alone is it too where the
 *  menu stands beside it; on a phone, the list of all the pages (shell/Phone.tsx). */
export const PROFILE_FIRST = "profile";

/** A page's `path`: each has its icon in the sidebar (Shell). */
export type ProfilePath = (typeof PROFILE_PAGES)[number]["path"];

/** The page of /profile/… a path is on (the profile itself for /profile). */
export function profilePage(pathname: string) {
  const rest = pathname.replace(/^\/profile\/?/, "").split("/")[0];
  return PROFILE_PAGES.find((p) => p.path === (rest === PROFILE_FIRST ? "" : rest));
}
