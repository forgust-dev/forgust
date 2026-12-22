// The catalogs each part of the app reads against those it loads (`withWords`, src/i18n.ts):
// a key whose catalog is not there would show as it is. Read by scripts/locales.mjs.
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { parseSync } from "vite";

const root = fileURLToPath(new URL("../src", import.meta.url));

/** The file of ours an import names. */
function target(from, spec) {
  if (!spec.startsWith(".")) return;
  const at = join(dirname(from), spec);
  return [at, `${at}.ts`, `${at}.tsx`].find((f) => /\.tsx?$/.test(f) && existsSync(f));
}

const read = new Map();
/** What a file imports as it loads, its `chunk`s with what they load, and the catalogs it reads. */
function parts(file) {
  if (read.has(file)) return read.get(file);
  const code = readFileSync(file, "utf8");
  const own = { imports: [], chunks: [], reads: new Set() };
  read.set(file, own);
  const walk = (n) => {
    if (!n || typeof n !== "object") return;
    if (Array.isArray(n)) return n.forEach(walk);
    if (n.type === "ImportDeclaration" || ((n.type === "ExportNamedDeclaration" || n.type === "ExportAllDeclaration") && n.source)) {
      const types = n.importKind === "type" || n.exportKind === "type" || (n.specifiers?.length && n.specifiers.every((s) => s.importKind === "type" || s.exportKind === "type"));
      const f = !types && target(file, n.source.value);
      if (f) own.imports.push(f);
      return;
    }
    if (n.type === "CallExpression") {
      const name = n.callee.name ?? n.callee.property?.name;
      if (name === "chunk") {
        const text = code.slice(n.start, n.end);
        const f = target(file, /import\("([^"]+)"\)/.exec(text)?.[1] ?? "");
        const loads = /withWords\(\[([^\]]*)\]/.exec(text)?.[1].match(/\w+/g) ?? [];
        if (f) own.chunks.push({ file: f, loads });
        return;
      }
      const names = name === "useTranslation" ? n.arguments[0] : name === "getFixedT" ? n.arguments[1] : undefined;
      for (const a of names?.type === "ArrayExpression" ? names.elements : names ? [names] : []) if (typeof a.value === "string") own.reads.add(a.value);
    }
    // t("ci:job.title"), { ns: "ci" }
    if (n.type === "Literal" && typeof n.value === "string") {
      const ns = /^(\w+):\w[\w.]*$/.exec(n.value)?.[1];
      if (ns && catalogs.has(ns)) own.reads.add(ns);
    }
    if (n.type === "TemplateLiteral") {
      const ns = /^(\w+):/.exec(n.quasis[0].value.cooked ?? "")?.[1];
      if (ns && catalogs.has(ns)) own.reads.add(ns);
    }
    if (n.type === "Property" && n.key.name === "ns" && typeof n.value.value === "string") own.reads.add(n.value.value);
    for (const k in n) if (k !== "typeAnnotation" && k !== "typeArguments") walk(n[k]);
  };
  walk(parseSync(file, code).program);
  return own;
}

const catalogs = new Set(readdirSync(join(root, "locales/en")).map((f) => f.replace(".json", "")));

/** Everything that loads with `file`. */
function together(file) {
  const all = new Set();
  const left = [file];
  while (left.length) {
    const f = left.pop();
    if (all.has(f)) continue;
    all.add(f);
    left.push(...parts(f).imports);
  }
  return all;
}

/** What is wrong, a line each. */
export function unloaded() {
  const always = new Set(/const en = \{([^}]*)\}/.exec(readFileSync(join(root, "i18n.ts"), "utf8"))[1].match(/\w+/g));
  const bad = [];
  const seen = new Set();
  const check = (file, has, how) => {
    const readers = new Map();
    const files = together(file);
    for (const f of files) for (const ns of parts(f).reads) if (!has.has(ns) && !readers.has(ns)) readers.set(ns, f);
    for (const [ns, f] of readers) bad.push(`${how} needs the catalog "${ns}": ${relative(root, f)} reads it`);
    for (const f of files) {
      for (const c of parts(f).chunks) {
        const key = `${f} ${c.file}`;
        if (seen.has(key)) continue;
        seen.add(key);
        // what the code around it loaded is there already
        check(c.file, new Set([...has, ...c.loads]), `src/${relative(root, f)}: withWords for ${relative(root, c.file)}`);
      }
    }
  };
  check(join(root, "main.tsx"), always, "the main bundle (`en` in src/i18n.ts)");
  return bad;
}
