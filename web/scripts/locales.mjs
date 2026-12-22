// The catalogs of src/locales, each language against English, the source (TRANSLATING.md): fails
// on what would show broken words, a placeholder or a tag that differs, a file that is no catalog,
// a plural form a language needs and English does not list. What is only not translated yet, or
// left over, is counted: the app shows English for the first and never reads the second. And each
// page against the catalogs it loads (graph.mjs).
import { readFileSync, readdirSync } from "node:fs";
import { unloaded } from "./graph.mjs";

const root = new URL("../src/locales/", import.meta.url);
const PLURAL = /_(zero|one|two|few|many|other)$/;
const errors = [];

/** `{a: {b: "x"}}` as `a.b` → `x`. */
function flat(tree, at, prefix = "", out = new Map()) {
  for (const [k, v] of Object.entries(tree)) {
    if (/[.:]/.test(k)) errors.push(`${at}: the key "${prefix}${k}" has a "." or a ":"`);
    if (typeof v === "string") out.set(prefix + k, v);
    else if (v && typeof v === "object" && !Array.isArray(v)) flat(v, at, `${prefix}${k}.`, out);
    else if (v !== null) errors.push(`${at}: "${prefix}${k}" is neither a string nor a group`);
  }
  return out;
}

function read(lng, file) {
  try {
    return flat(JSON.parse(readFileSync(new URL(`${lng}/${file}`, root), "utf8")), `${lng}/${file}`);
  } catch (e) {
    errors.push(`${lng}/${file}: ${e.message}`);
    return new Map();
  }
}

/** The placeholders and tags of a string, in no order. */
const marks = (s) => (s.match(/\{\{.*?\}\}|<\/?[a-zA-Z][^>]*>/g) ?? []).map((m) => m.replace(/\s/g, "")).sort().join(" ");

const files = readdirSync(new URL("en/", root)).sort();
const languages = readdirSync(root).filter((l) => l !== "en").sort();
const source = new Map(files.map((f) => [f, read("en", f)]));

for (const lng of languages) {
  const forms = new Intl.PluralRules(lng).resolvedOptions().pluralCategories;
  let missing = 0;
  let extra = 0;
  let total = 0;
  const has = new Set(readdirSync(new URL(`${lng}/`, root)));
  for (const f of has) if (!source.has(f)) errors.push(`${lng}/${f}: English has no such file`);
  for (const [f, en] of source) {
    const words = has.has(f) ? read(lng, f) : new Map();
    total += en.size;
    for (const [key, text] of en) {
      const ours = words.get(key);
      if (!ours) missing++;
      else if (marks(ours) !== marks(text)) errors.push(`${lng}/${f}: "${key}" must keep ${marks(text) || "no placeholder or tag"}, it has ${marks(ours) || "none"}`);
      // Accent only knows the keys English has
      if (key.endsWith("_other")) {
        for (const form of forms) {
          const needed = key.replace(PLURAL, `_${form}`);
          if (!en.has(needed)) errors.push(`en/${f}: "${needed}" is missing: ${lng} needs that plural form`);
        }
      }
    }
    for (const key of words.keys()) if (!en.has(key)) extra++;
  }
  console.log(`${lng}: ${total - missing} of ${total} strings${extra ? `, ${extra} no longer used` : ""}`);
}

errors.push(...unloaded());
for (const e of errors) console.error(e);
if (errors.length) process.exit(1);
