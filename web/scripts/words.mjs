// The words the app shows that are not in the catalogs (src/locales, TRANSLATING.md).
//   npm run words                   fails on one in a file that is translated (DONE), counts the rest
//   npm run words -- --list [path]  lists every one of them, of the files whose path holds `path`
// It reads the code, not the page: what it is sure of is where words show (between tags, a title, a
// label, a toast); elsewhere (a constant, what a function returns) what reads like words counts too.
// e2e/words.spec.ts looks at the pages.
import { readFileSync, readdirSync } from "node:fs";
import { parseSync } from "vite";

/** The files that are translated: add one here once all of its words are in the catalogs. */
const DONE = [
  "components/Inbox.tsx",
  "components/ResendLink.tsx",
  "components/states.tsx",
  "components/visibility.tsx",
  "pages/Auth.tsx",
  "pages/InstanceCard.tsx",
  "pages/Work.tsx",
  "shell/Shell.tsx",
  "shell/navItems.tsx",
  "shell/toast.tsx",
  "words.ts",
];

/** Said the same in every language: names, a key, the account a deleted person leaves. */
const SAME = new Set(["Forgust", "Ctrl K", "ghost"]);

/** What a page is found by in Ctrl+K besides its name, in English too: never shown. */
const FOUND_BY = /^shell\/navItems\.tsx$/;

/** Never shown to people: the catalogs, the API's types, the page of the components themselves,
 *  the endings of file names; and the names of products. */
const SKIP = /^locales\/|\.d\.ts$|^pages\/UiKit\.tsx$|^pseudo\.ts$|^components\/FileIcon\.tsx$|^pages\/project\/logos\.ts$/;

/** English whatever the language: a translated file has another way (src/words.ts, a plural string). */
const ENGLISH = /^(timeAgo|shortAgo|timeUntil|bytes|plural|listAnd)$/;

// where a string is always shown…
const SHOWN_ATTR = /^(title|aria-label|aria-description|aria-roledescription|aria-valuetext|placeholder|alt|label|sub|hint|text|empty|confirm|data-label|data-tip|says|short|heading|lead)$/;
const SHOWN_PROP = /^(label|title|text|hint|sub|why|cta|confirm|body|says|short|heading|description|detail|message|empty|desc|what|note|lead)$/;
const SHOWN_CALL = /^(plural|usePageTitle|confirm|toast|(.*\.)?(ok|notice|error|announce)|setErr(or)?|setMsg|setMessage|Error|ApiError|listAnd|act)$/;
// …and where it never is
const HIDDEN_ATTR =
  /^(className|cls|to|href|id|name|type|key|autoComplete|inputMode|d|viewBox|style|rel|target|src|htmlFor|role|side|align|value|method|kind|tone|variant|size|as|fill|path|lang|language|accept|i18nKey|components|form|pattern|transform|points|dir|loading|decoding|sandbox|allow|enterKeyHint|stroke\w*|aria-(hidden|live|current|haspopup|labelledby|controls|describedby|modal|orientation|autocomplete|activedescendant|expanded|pressed|checked|selected|sort|busy|relevant)|data-(?!label|tip$).*)$/;
const HIDDEN_PROP = /^(className|cls|to|href|id|type|key|path|kind|tone|queryKey|event|behavior|block|inline|slug|i18nKey|method|credentials|mode|headers|transform|transition|easing|fontFamily|fontVariantLigatures|position|display|color|background|border\w*|icon|to_path|weight|width|height|lang|ns|lng|cache|redirect|Accept|"?Content-Type"?)$/;
const HIDDEN_CALL =
  /^(t|tr|i18next\.\w+|i18n\.\w+|(.*\.)?t|useTranslation|named|qs|useMedia|matchMedia|usePref|readPref|writePref|chunk|useChunk|import|require|RegExp|URL|URLSearchParams|Worker|Event|CustomEvent|Intl\.\w+|refLink|filesLink|navigate|nav|at|sec|encodeURIComponent|decodeURIComponent|fetch|createContext|(api|console|document|window|localStorage|sessionStorage|location|history|navigator|performance|crypto|CSS|fetchers|keys|params|url|searchParams)(\.\w+)+|.*\.(startsWith|endsWith|includes|indexOf|lastIndexOf|split|join|test|exec|match|matchAll|search|replace|replaceAll|closest|matches|querySelector\w*|getItem|setItem|addEventListener|removeEventListener|setProperty|getPropertyValue|removeProperty|setAttribute|getAttribute|hasAttribute|removeAttribute|toggleAttribute|invalidateQueries|localeCompare|has|delete|createElement\w*|toggle|contains|getContext|postMessage|dispatchEvent|searchParams\.\w+|assign|trimEnd|padStart|padEnd))$/;

const LETTERS = /\p{L}{2}/u;
/** An address, a path, a file, a selector, a constant, a token: read by machines. */
const machine = (s) => /^(https?:|mailto:|data:|[/#?.&^[@-])\S*$/.test(s) || /^[\w{}~-]*[_/@:=.|](?=.*\w)[\w{}/@:=.|~?&*-]*$/.test(s) || /^[a-z]+[A-Z]\w*$/.test(s) || /^#?[\da-f]{6,}$/i.test(s);
/** Class names, or CSS: "row-icon bad", "0 1px", "1fr auto". */
const styling = (s) => /; *$|\{[^}]|\d(px|rem|em|fr|ms|vh|vw|deg|%)\b|var\(--|calc\(|^(\{\} ?)?[a-z\d{}-]*-[a-z\d{}-]+( [a-z\d{}-]+)*$/.test(s) || /^[a-z\d-]+( [a-z\d-]+)* \{\}$/.test(s) && /-/.test(s);
/** Reads like words, where nothing says it is shown. */
const reads = (s) => !styling(s) && (/\p{L}{2,}[,.:;!?…]? +[^\s\p{L}]*\p{L}|\p{L}{2,}…$/u.test(s) || /^\p{Lu}\p{Ll}+$/u.test(s) || /\p{L}{2,} \{\}|\{\} \p{L}{2,}/u.test(s));

const nameOf = (n) => (n.type === "MemberExpression" ? `${nameOf(n.object)}.${nameOf(n.property)}` : n.type === "JSXNamespacedName" ? `${n.namespace.name}:${n.name.name}` : n.type === "CallExpression" ? `${nameOf(n.callee)}()` : n.type === "ChainExpression" ? nameOf(n.expression) : String(n.name ?? n.value ?? ""));

/** Whether what `at` (the last of `up`, its parents) holds is shown: "yes", "no", or "?" where the code does not say. */
function shown(node, up, file) {
  let at = node;
  for (let i = up.length - 1; i >= 0; i--) {
    const p = up[i];
    switch (p.type) {
      case "JSXExpressionContainer": {
        const box = up[i - 1];
        if (box.type !== "JSXAttribute") return "yes";
        break;
      }
      case "JSXAttribute": {
        const name = nameOf(p.name);
        return SHOWN_ATTR.test(name) ? "yes" : HIDDEN_ATTR.test(name) ? "no" : "?";
      }
      case "ConditionalExpression":
        if (at === p.test) return "no";
        break;
      case "BinaryExpression":
        if (p.operator !== "+") return "no";
        break;
      case "SwitchCase":
        return at === p.test ? "no" : "?";
      case "MemberExpression":
        // "a b".split(" "), x["key"]
        if (at === p.property) return "no";
        if (up[i - 1]?.type === "CallExpression") return "no";
        break;
      case "Property":
        if (at === p.key) return "no";
        if (FOUND_BY.test(file) && (nameOf(p.key) === "words" || up.some((u) => u.type === "VariableDeclarator" && /_WORDS$/.test(nameOf(u.id))))) return "no";
        return SHOWN_PROP.test(nameOf(p.key)) ? "yes" : HIDDEN_PROP.test(nameOf(p.key)) ? "no" : "?";
      case "CallExpression":
      case "NewExpression": {
        const name = nameOf(p.callee);
        if (/\.setAttribute$/.test(name)) return at !== p.arguments[0] && SHOWN_ATTR.test(p.arguments[0].value) ? "yes" : "no";
        return SHOWN_CALL.test(name) ? "yes" : HIDDEN_CALL.test(name) ? "no" : "?";
      }
      case "TaggedTemplateExpression":
      case "ImportDeclaration":
      case "ExportAllDeclaration":
      case "ImportExpression":
      case "Directive":
        return "no";
      case "ExpressionStatement":
        return "no";
      case "ReturnStatement":
      case "ArrowFunctionExpression":
      case "VariableDeclarator":
      case "ArrayExpression":
      case "AssignmentExpression":
      case "AssignmentPattern":
      case "PropertyDefinition":
        return "?";
    }
    at = p;
  }
  return "?";
}

/** Every one of a file's words: its line, what it says, whether it is surely shown. */
function wordsOf(file, code) {
  const { program, errors } = parseSync(file, code);
  if (errors.length) throw new Error(`${file}: ${errors[0].message}`);
  const lines = [0];
  for (let i = 0; i < code.length; i++) if (code[i] === "\n") lines.push(i + 1);
  const lineAt = (o) => lines.findLastIndex((l) => l <= o) + 1;
  const found = [];
  const english = [];
  const take = (n, text, up) => {
    const s = text.replace(/\s+/g, " ").trim();
    if (!LETTERS.test(s.replaceAll("{}", " ")) || SAME.has(s.replace(/^[·\s]+|[·\s{}]+$/g, ""))) return;
    const at = n.type === "JSXText" ? "yes" : shown(n, up, file);
    if (at === "no" || (at === "yes" ? machine(s) : machine(s) || !reads(s))) return;
    found.push({ line: lineAt(n.type === "JSXText" ? n.start + n.value.search(/\S/) : n.start), text: s, sure: at === "yes" });
  };
  const walk = (n, up) => {
    if (!n || typeof n.type !== "string" || (n.type.startsWith("TS") && !n.expression)) return;
    if (n.type === "JSXText") take(n, n.value, up);
    else if (n.type === "Literal" && typeof n.value === "string") take(n, n.value, up);
    else if (n.type === "TemplateLiteral") take(n, n.quasis.map((q) => q.value.cooked ?? "").join("{}"), up);
    else if (n.type === "CallExpression") {
      const name = nameOf(n.callee);
      if ((ENGLISH.test(name) && file !== "words.ts") || (/\.toLocale(Date|Time)?String$/.test(name) && !n.arguments.length)) english.push({ line: lineAt(n.start), text: `${name}()` });
    }
    const under = [...up, n];
    for (const k in n) {
      const v = n[k];
      if (k === "typeAnnotation" || k === "typeArguments") continue;
      if (Array.isArray(v)) v.forEach((c) => walk(c, under));
      else if (v && typeof v === "object") walk(v, under);
    }
  };
  walk(program, []);
  return { found, english };
}

const root = new URL("../src/", import.meta.url);
const files = readdirSync(root, { recursive: true }).filter((f) => /\.tsx?$/.test(f) && !SKIP.test(f)).sort();
const all = new Map(files.map((f) => [f, wordsOf(f, readFileSync(new URL(f, root), "utf8"))]));
// words the style sheets write
for (const f of readdirSync(root, { recursive: true }).filter((f) => f.endsWith(".css"))) {
  const found = readFileSync(new URL(f, root), "utf8").split("\n").flatMap((l, i) => {
    const s = /\bcontent:\s*"([^"]*)"/.exec(l)?.[1];
    return s && LETTERS.test(s) ? [{ line: i + 1, text: s, sure: true }] : [];
  });
  all.set(f, { found, english: [] });
}

const [flag, under = ""] = process.argv.slice(2);
if (flag === "--list") {
  for (const [f, { found }] of all) if (f.includes(under)) for (const w of found) console.log(`src/${f}:${w.line}\t${w.sure ? "" : "? "}${w.text}`);
  process.exit();
}
const bad = [];
for (const f of DONE) {
  const it = all.get(f);
  if (!it) bad.push(`scripts/words.mjs: ${f} is in DONE and does not exist`);
  for (const w of it?.found ?? []) bad.push(`src/${f}:${w.line}: "${w.text}" is not in the catalogs`);
  for (const w of it?.english ?? []) bad.push(`src/${f}:${w.line}: ${w.text} speaks English, or the browser's language: see src/words.ts, or a plural string`);
}
const left = [...all].filter(([f]) => !DONE.includes(f)).map(([, w]) => w.found);
const count = (l) => l.reduce((n, w) => n + w.length, 0);
console.log(`${DONE.length} files translated; about ${count(left)} strings to go in ${left.filter((w) => w.length).length} others, ${count(left.map((l) => l.filter((w) => !w.sure)))} of them a guess (npm run words -- --list)`);
if (bad.length) {
  console.error(bad.join("\n"));
  process.exit(1);
}
