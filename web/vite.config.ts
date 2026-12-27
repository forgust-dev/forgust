import { defineConfig, type Plugin, type Rolldown } from "vite";
import react from "@vitejs/plugin-react";

// In dev, the API and git endpoints are served by `forgust serve`.
const backend = process.env.FORGUST_URL ?? "http://localhost:8080";

const src = `${import.meta.dirname}/src/`;
/** `fr`, `nav` of `src/locales/fr/nav.json`. */
const catalog = (id: string) => (id.startsWith(`${src}locales/`) ? id.slice(src.length).match(/^locales\/([^/]+)\/([^/]+)\.json$/)?.slice(1) : undefined);

/** Which file a module goes in. On HTTP/1.1 a browser asks for six files at a time: left to the bundler, a
 *  project's page asked for some forty, many of a few hundred bytes (an icon two pages share), each in line
 *  behind the others. */
function files(): Rolldown.CodeSplittingGroup[] {
  /** Of a source this long at most, what several pages share is in the main bundle (some 4 KB in all). */
  const SMALL = 4096;
  /** Words that load together, as a project's page needs them all: one file a language. */
  const PROJECT = new Set(["code", "mergeRequests", "milestones", "overview", "smartView"]);
  let first: Set<string> | undefined;
  /** What the app loads before any page of its own. */
  const always = (ctx: Rolldown.ChunkingContext) => {
    if (first) return first;
    first = new Set([`${src}main.tsx`]);
    // a set goes on through what is added to it meanwhile
    for (const id of first) for (const i of ctx.getModuleInfo(id)?.importedIds ?? []) first.add(i);
    return first;
  };
  const small = new Map<string, boolean>();
  const inMain = (id: string, ctx: Rolldown.ChunkingContext): boolean => {
    if (always(ctx).has(id)) return true;
    const known = small.get(id);
    if (known !== undefined) return known;
    // modules that import each other: neither is held back by the other
    small.set(id, true);
    const m = ctx.getModuleInfo(id);
    const ours = id.startsWith(src) ? /\.tsx?$/.test(id) : id.includes("/node_modules/lucide-react/");
    // with all it imports: a small module never brings a large one along
    const is = !!m && ours && (m.code?.length ?? 0) <= SMALL && m.importers.length > 1 && m.importedIds.every((i) => inMain(i, ctx));
    small.set(id, is);
    return is;
  };
  return [
    { name: (id, ctx) => (inMain(id, ctx) ? "main" : null), priority: 1 },
    {
      name: (id, ctx) => {
        const [lng, ns] = catalog(id) ?? [];
        if (!lng || !ns) return null;
        // those English has in the main bundle, in another language
        if (always(ctx).has(`${src}locales/en/${ns}.json`)) return `words-${lng}`;
        return PROJECT.has(ns) ? `project-words-${lng}` : null;
      },
    },
  ];
}

/** The words every page needs, in the language kept in this browser (src/i18n.ts), asked for with the main
 *  bundle rather than once it runs. Only a build knows their file's name; the server lets the script run by
 *  its hash (`csp`, crates/forgust-server/src/web.rs). */
const wordsFirst: Plugin = {
  name: "words-first",
  apply: "build",
  transformIndexHtml: {
    order: "post",
    handler(html, { bundle }) {
      const words: Record<string, string> = {};
      for (const c of Object.values(bundle ?? {})) if (c.type === "chunk" && c.name.startsWith("words-")) words[c.name.slice("words-".length)] = `/${c.fileName}`;
      const script = `try { var f = ${JSON.stringify(words)}[JSON.parse(localStorage.getItem("forgust.language"))]; if (typeof f === "string") { var l = document.createElement("link"); l.rel = "modulepreload"; l.crossOrigin = ""; l.href = f; document.head.appendChild(l); } } catch (e) {}`;
      // before the stylesheets: a script after one waits for it
      return html.replace(/<meta charset[^>]*>/, (m) => `${m}\n    <script>${script}</script>`);
    },
  },
};

export default defineConfig({
  plugins: [react(), wordsFirst],
  server: {
    proxy: {
      "/api": backend,
      "/health": backend,
      "/metrics": backend,
      // the files the server answers itself under /-/ (crates/forgust-server/src/web.rs):
      // raw files, uploads, release downloads, images from other sites, the workflows' schema. The app's own
      // pages under /-/ (issues, merge requests…) stay with Vite.
      "^/-/(project|image|schemas)/": backend,
      "^/[^?]+/-/(raw|uploads)/": backend,
      "^/[^?]+/-/releases/[^/?]+/downloads/": backend,
    },
  },
  build: {
    target: "es2022",
    sourcemap: false,
    chunkSizeWarningLimit: 200,
    rolldownOptions: { output: { codeSplitting: { groups: files() } } },
  },
});
