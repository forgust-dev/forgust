//! npm: a `package.json` is a block (its folder), but a workspace's root, which only gathers
//! packages; a dependency on another package of the repository is a link.

use serde_json::Value;

use super::{Ctx, Draft, To, described, dir_of, join};
use crate::model::{Certainty, Kind, LinkKind, Role};
use crate::yaml;

/// Packages a web front end is built with.
const FRONTENDS: &[&str] = &[
    "react",
    "react-dom",
    "vue",
    "svelte",
    "@sveltejs/kit",
    "@angular/core",
    "solid-js",
    "preact",
    "next",
    "nuxt",
    "astro",
    "lit",
    "@remix-run/react",
    "vite",
];
/// Packages that serve HTTP.
const SERVERS: &[&str] = &["express", "fastify", "koa", "@nestjs/core", "hono", "@hapi/hapi", "restify", "@trpc/server", "elysia"];
const SECTIONS: &[&str] = &["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"];
/// The fields that say what another package imports from it.
const ENTRIES: &[&str] = &["main", "module", "exports", "types", "typings"];

/// Whether a pnpm-workspace.yaml gathers packages other than the one in its folder: its `packages`,
/// unless they name that folder, `.` (saleor-dashboard lists only `.`, its app at the top). Without
/// `packages` it holds only pnpm's settings, which pnpm 10 keeps there. One that does not parse is
/// taken to gather, as before.
fn pnpm_gathers(text: &str) -> bool {
    match yaml::parse(text) {
        Ok(v) => v.get("packages").is_some_and(|ps| !yaml::strings(Some(ps)).iter().any(|p| matches!(p.as_str(), "." | "./"))),
        Err(_) => true,
    }
}

pub(super) fn detect(cx: &mut Ctx) {
    for path in cx.named("package.json") {
        let Some(text) = cx.read(path) else { continue };
        let pkg: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                cx.warn(path, format!("invalid JSON: {e}"));
                continue;
            }
        };
        // a workspace's root (npm, Yarn, pnpm, Lerna): it gathers packages, it is none, unless
        // it says it is published, is one of pnpm's (one it cannot read is taken to gather), or
        // has code of its own (an app at the top, its packages beside it)
        let dir = dir_of(path);
        let pnpm = join(&dir, "pnpm-workspace.yaml");
        let gathers = pkg.get("workspaces").is_some()
            || (cx.exists(&pnpm) && cx.read(&pnpm).is_none_or(|t| pnpm_gathers(&t)))
            || cx.exists(&join(&dir, "lerna.json"));
        let published = pkg.get("private").and_then(Value::as_bool) == Some(false);
        let key = format!("node:{dir}");
        let mut d = match pkg.get("name").and_then(Value::as_str) {
            Some(name) => Draft::new(key.clone(), name, Kind::Node),
            None => Draft::unnamed(key.clone(), cx, &dir, Kind::Node),
        };
        d.roots.push(dir);
        d.manifests.push(path.to_string());
        d.package = Some(d.name.clone());
        d.gathers = gathers && !published;
        d.published = published;
        d.description = described(pkg.get("description").and_then(Value::as_str));
        let deps: Vec<&str> =
            SECTIONS.iter().filter_map(|s| pkg.get(*s).and_then(Value::as_object)).flat_map(|m| m.keys().map(String::as_str)).collect();
        d.role = if deps.iter().any(|d| FRONTENDS.contains(d)) {
            Some(Role::Web)
        } else if deps.iter().any(|d| SERVERS.contains(d)) {
            Some(Role::Api)
        } else if pkg.get("bin").is_some() {
            Some(Role::Cli)
        } else if ENTRIES.iter().any(|e| pkg.get(*e).is_some()) {
            Some(Role::Library)
        } else {
            // an app, or a tool its scripts run
            None
        };
        cx.add(d);
        // most name packages from npm: only those of the repository make links
        for dep in deps {
            cx.link(&key, To::Npm(dep.to_string()), LinkKind::Uses, Certainty::Declared, path);
        }
    }
}
