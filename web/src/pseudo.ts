/* The test language: every string of the English catalogs in accents and brackets ("[Ḿéŕĝé]"), so
 * what is still in plain letters on a page is not in them, and a string cut or put together from
 * pieces shows. Not among the languages one chooses: `localStorage["forgust.language"] = '"en-XA"'`.
 * e2e/words.spec.ts reads the pages in it. */
export const PSEUDO = "en-XA";

const PLAIN = "abcdefghijklmnopqrstuvwxyz";
const ACCENTED = [..."áƀćďéƒĝĥíĵķĺḿńóṕɋŕśťúṽŵẋýž"];

const accent = (s: string) =>
  // a placeholder and a tag stay as they are
  `[${s.replace(/(\{\{.*?\}\}|<[^>]*>)|[a-z]/gi, (c: string, kept?: string) => {
    if (kept) return kept;
    const a = ACCENTED[PLAIN.indexOf(c.toLowerCase())];
    return c === c.toLowerCase() ? a : a.toUpperCase();
  })}]`;

export function pseudo(tree: object): Record<string, unknown> {
  return Object.fromEntries(Object.entries(tree).map(([k, v]) => [k, typeof v === "string" ? accent(v) : pseudo(v as object)]));
}
