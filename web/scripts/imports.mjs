// What the web app does not take from its libraries: `npm run imports` fails on it.
import { readFileSync, readdirSync } from "node:fs";
import { parseSync } from "vite";

/** What a library keeps to itself: its next version may change it, or lose it, without a word. */
const PRIVATE = /\b(UNSAFE|unstable)_\w+|\b__\w*(INTERNALS|DO_NOT_USE)\w*/g;

/** What the app has its own of: the one file that takes the library's, and why. */
const OURS = [
  { names: /^use(Infinite)?Quer(y|ies)$/, from: /^@tanstack\/react-query$/, own: "api/query.ts", why: "a page on its way asks as it is drawn, and waits" },
];

const root = new URL("../src/", import.meta.url);
const bad = [];
for (const file of readdirSync(root, { recursive: true }).filter((f) => /\.tsx?$/.test(f) && !f.endsWith(".d.ts")).sort()) {
  const code = readFileSync(new URL(file, root), "utf8");
  const say = (at, what) => bad.push(`src/${file}:${code.slice(0, at).split("\n").length}: ${what}`);
  for (const m of code.matchAll(PRIVATE)) say(m.index, `${m[0]} is private to its library`);
  const { staticImports, staticExports } = parseSync(file, code).module;
  // `import { … } from`, and `export { … } from`, whose entries each say from where
  const taken = [...staticImports.flatMap((i) => i.entries.map((e) => ({ ...e, moduleRequest: i.moduleRequest }))), ...staticExports.flatMap((e) => e.entries)];
  for (const { importName, moduleRequest, isType } of taken) {
    const ours = !isType && moduleRequest && OURS.find((o) => o.own !== file && o.from.test(moduleRequest.value) && o.names.test(importName.name ?? ""));
    if (ours) say(importName.start, `${importName.name} comes from ${ours.own.replace(/\.tsx?$/, "")}, not from ${moduleRequest.value}: ${ours.why}`);
  }
}
if (bad.length) {
  console.error(bad.join("\n"));
  process.exit(1);
}
