// The words the app shows that are not in the catalogs (src/locales, TRANSLATING.md).
//   npm run words                   fails on one, but in the files still to translate (words-left.txt)
//   npm run words -- --list [path]  lists every one of them, of the files whose path holds `path`
// It reads the code, not the page: what it is sure of is where words show (between tags, a title, a
// label, a toast); elsewhere (a constant, what a function returns) what reads like words counts too.
// e2e/words.spec.ts looks at the pages.
import { readFileSync, readdirSync } from "node:fs";
import { parseSync } from "vite";

/** The files not translated yet, one a line: a line goes with a file's last word, and none comes. */
const LEFT = new URL("words-left.txt", import.meta.url);

/** On a line whose words nobody sees, or on the one before, with what they are: `// not words: a query`. */
const NOT_WORDS = /\/\/ not words: \S/;

/** Said the same in every language: names, a key, the account a deleted person leaves. */
const SAME = new Set(["Forgust", "Ctrl K", "ghost"]);

/** What a page is found by in Ctrl+K besides its name, in English too: never shown. */
const FOUND_BY = /^(shell\/navItems\.tsx|pages\/project\/settingsPages\.ts)$/;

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
// (only what would be taken for words: add one when it is)
const HIDDEN_ATTR = /^(className|value|rel)$/;
const HIDDEN_PROP = /^(key|cache|transform)$/;
const HIDDEN_CALL = /^(RegExp|useMedia|matchMedia|(document|window)(\.\w+)+|.*\.(startsWith|includes|split|closest|matches|querySelector\w*))$/;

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
  const src = code.split("\n");
  const lineAt = (o) => lines.findLastIndex((l) => l <= o) + 1;
  const found = [];
  const english = [];
  const take = (n, text, up) => {
    const s = text.replace(/\s+/g, " ").trim();
    if (!LETTERS.test(s.replaceAll("{}", " ")) || SAME.has(s.replace(/^[·\s]+|[·\s{}]+$/g, ""))) return;
    const at = n.type === "JSXText" ? "yes" : shown(n, up, file);
    if (at === "no" || (at === "yes" ? machine(s) : machine(s) || !reads(s))) return;
    const line = lineAt(n.type === "JSXText" ? n.start + n.value.search(/\S/) : n.start);
    if (NOT_WORDS.test(src[line - 1]) || NOT_WORDS.test(src[line - 2] ?? "")) return;
    found.push({ line, text: s, sure: at === "yes" });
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
const waiting = new Set(readFileSync(LEFT, "utf8").split("\n").filter(Boolean));
const bad = [];
for (const f of waiting) {
  const it = all.get(f);
  if (!it?.found.length && !it?.english.length) bad.push(`scripts/words-left.txt: ${f} ${it ? "has no words left in it" : "does not exist"}: take its line out`);
}
let words = 0;
let guesses = 0;
for (const [f, { found, english }] of all) {
  if (waiting.has(f)) {
    words += found.length;
    guesses += found.filter((w) => !w.sure).length;
    continue;
  }
  for (const w of found) bad.push(`src/${f}:${w.line}: "${w.text}" is not in the catalogs`);
  for (const w of english) bad.push(`src/${f}:${w.line}: ${w.text} speaks English, or the browser's language: see src/words.ts, or a plural string`);
}
console.log(`about ${words} strings to go in ${waiting.size} files, ${guesses} of them a guess (npm run words -- --list)`);
if (bad.length) {
  console.error(`${bad.join("\n")}\nWords go in src/locales/en, their French may come later: "In the code" in TRANSLATING.md. Not words? End the line with "// not words: what it is".`);
  process.exit(1);
}
