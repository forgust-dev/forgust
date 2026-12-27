import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";

// In dev, the API and git endpoints are served by `forgust serve`.
const backend = process.env.FORGUST_URL ?? "http://localhost:8080";

/** The words every page needs, in the language kept in this browser (src/i18n.ts), asked for with the main
 *  bundle rather than once it runs. Only a build knows their files' names; the server lets the script run by
 *  its hash (`csp`, crates/forgust-server/src/web.rs). */
const wordsFirst: Plugin = {
  name: "words-first",
  apply: "build",
  transformIndexHtml: {
    order: "post",
    handler(html, { bundle }) {
      const files = new Map<string, string>();
      for (const c of Object.values(bundle ?? {})) {
        const at = c.type === "chunk" && c.facadeModuleId?.match(/\/src\/locales\/([^/]+\/[^/]+)\.json$/)?.[1];
        if (at) files.set(at, c.fileName);
      }
      const words: Record<string, string[]> = {};
      for (const [at, file] of files) {
        const [lng, ns] = at.split("/");
        // a page's own have a file in English too: those every page needs are in the main bundle
        if (!files.has(`en/${ns}`)) (words[lng] ??= []).push(`/${file}`);
      }
      const script = `try { (${JSON.stringify(words)}[JSON.parse(localStorage.getItem("forgust.language"))] || []).forEach(function (f) { var l = document.createElement("link"); l.rel = "modulepreload"; l.crossOrigin = ""; l.href = f; document.head.appendChild(l); }); } catch (e) {}`;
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
  },
});
