//! Links a project's texts make to itself, at the address it was imported from
//! (`https://github.com/acme/shop/issues/12`): where what they name is here too, they lead to it
//! here. The texts are never rewritten: each link is read as its page is shown, for whoever reads
//! it, so a project imported long ago has them as well, and what is not here, or not theirs to
//! see, keeps the address its author wrote.

use std::collections::HashMap;
use std::sync::LazyLock;

use forgust_db::projects::Project;
use forgust_db::search::Viewer;
use forgust_storage::EntryKind;
use percent_encoding::percent_decode_str;
use url::Url;

use crate::blob::encode_segment;
use crate::import::model::Kind;
use crate::render::{HereLink, escape_html};
use crate::state::AppState;

/// Links of one page read this way, each address once: those after them stay as written.
const MAX_LINKS: usize = 200;
/// The most parts of a branch's name (`feature/login/form`).
const MAX_REF_PARTS: usize = 8;

/// Where a project was on the forge it came from.
#[derive(Debug, Clone)]
pub struct Origin {
    kind: Kind,
    host: String,
    port: Option<u16>,
    /// Its path there, lowercase (an instance under a sub-path included).
    path: Vec<String>,
}

/// What an address of the project names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Named {
    Project,
    /// One of its lists, or the page that starts an issue.
    Page(&'static str),
    /// An issue or a merge request, as the address says, and the tab of it (`/diffs`).
    Numbered {
        issue: bool,
        iid: i64,
        tab: &'static str,
    },
    Commit(String),
    Compare(String, String),
    /// A file or a folder, `<ref>/<path>` (none: the default branch), in one of the views of it.
    File {
        view: &'static str,
        at: String,
    },
    Release(String),
    /// A tag: its release, else its files.
    Tag(String),
}

/// An address read: what it names, then its `#…`, a file's lines as they are written here (`L10-20`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Read {
    named: Named,
    fragment: String,
}

fn host_of(u: &Url) -> Option<String> {
    let host = u.host_str()?;
    Some(host.trim_prefix("www.").to_ascii_lowercase())
}

/// The parts of an address's path, decoded.
fn parts_of(u: &Url) -> Option<Vec<String>> {
    let parts = u.path_segments()?.filter(|s| !s.is_empty());
    parts.map(|s| Some(percent_decode_str(s).decode_utf8().ok()?.into_owned())).collect()
}

fn is_sha(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The lines a fragment names, as written: `L10-L20`, `L10C5-L20C3`, GitLab's `L10-20`; one alone
/// is both ends.
pub(super) fn line_range(fragment: &str) -> Option<(usize, usize)> {
    static LINES: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^L(\d{1,9})(?:C\d+)?(?:-L?(\d{1,9})(?:C\d+)?)?$").expect("a valid pattern"));
    let c = LINES.captures(fragment)?;
    let from = c[1].parse().ok()?;
    Some((from, c.get(2).map_or(Some(from), |to| to.as_str().parse().ok())?))
}

/// `L10-L20` → `L10-20`, as the lines are written here.
fn lines_of(fragment: &str) -> Option<String> {
    line_range(fragment).map(|(from, to)| if from == to { format!("L{from}") } else { format!("L{from}-{to}") })
}

impl Origin {
    /// `url`: the project's address on a forge of this `kind`.
    pub fn new(kind: Kind, url: &str) -> Option<Origin> {
        let u = Url::parse(url).ok()?;
        let path: Vec<String> = parts_of(&u)?.into_iter().map(|s| s.to_lowercase()).collect();
        (path.len() >= 2).then_some(Origin { kind, host: host_of(&u)?, port: u.port(), path })
    }

    /// What `address` names of the project; none for any other address, and for what stays on the
    /// forge (its Actions, attachments, wiki, searches…).
    fn read(&self, address: &str) -> Option<Read> {
        let u = Url::parse(address).ok()?;
        // http or https, its own port when it has one
        let ours = matches!(u.scheme(), "http" | "https") && u.username().is_empty() && u.port() == self.port;
        if !ours || host_of(&u)? != self.host {
            return None;
        }
        let parts = parts_of(&u)?;
        let (project, rest) = parts.split_at_checked(self.path.len())?;
        let last = project.len() - 1;
        let same = |(i, (part, own)): (usize, (&String, &String))| {
            let part = part.to_lowercase();
            part == *own || (i == last && rest.is_empty() && part.strip_suffix(".git") == Some(own))
        };
        if !project.iter().zip(&self.path).enumerate().all(same) {
            return None;
        }
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        let named = self.named(&rest, u.query())?;
        let fragment = match (&named, u.fragment()) {
            (Named::File { .. }, Some(f)) => lines_of(f).unwrap_or_else(|| f.to_string()),
            (Named::Project, Some(f)) => f.to_string(),
            // a comment's: which it became is not kept
            _ => String::new(),
        };
        Some(Read { named, fragment })
    }

    fn named(&self, rest: &[&str], query: Option<&str>) -> Option<Named> {
        let number = |n: &str| n.parse::<i64>().ok().filter(|i| *i > 0 && n.len() <= 9);
        // GitLab's pages are under `/-/`, its older addresses without it
        let rest = match rest {
            ["-", rest @ ..] if self.kind == Kind::Gitlab => rest,
            rest => rest,
        };
        Some(match *rest {
            [] => Named::Project,
            ["issues", "new"] | ["issues", "new", "choose"] => Named::Page("issues/new"),
            // a list as it opens; a search in it stays there
            ["issues"] if query.is_none() => Named::Page("issues"),
            ["pulls" | "merge_requests"] if query.is_none() => Named::Page("merge_requests"),
            ["tags"] if query.is_none() => Named::Page("tags"),
            ["branches"] if query.is_none() => Named::Page("branches"),
            ["issues" | "work_items", n] => Named::Numbered { issue: true, iid: number(n)?, tab: "" },
            ["pull" | "pulls" | "merge_requests", n] => Named::Numbered { issue: false, iid: number(n)?, tab: "" },
            ["pull" | "pulls" | "merge_requests", n, tab] => {
                let tab = match tab {
                    "files" | "changes" | "diffs" => "/diffs",
                    "commits" => "/commits",
                    _ => return None,
                };
                Named::Numbered { issue: false, iid: number(n)?, tab }
            }
            ["commit", sha] | ["pull" | "pulls", _, "commits", sha] if is_sha(sha) => Named::Commit(sha.to_ascii_lowercase()),
            ["compare", ref spec @ ..] => {
                let spec = spec.join("/");
                let (from, to) = spec.split_once("...").filter(|(a, b)| !a.is_empty() && !b.is_empty())?;
                Named::Compare(from.to_string(), to.to_string())
            }
            ["releases", "tag", ref tag @ ..] if !tag.is_empty() => Named::Release(tag.join("/")),
            ["releases", tag] if self.kind == Kind::Gitlab => Named::Release(tag.to_string()),
            ["tags", ref tag @ ..] if self.kind == Kind::Gitlab => Named::Tag(tag.join("/")),
            [view @ ("blob" | "tree" | "src" | "raw" | "media" | "blame" | "commits"), ref at @ ..] => {
                let at = match *at {
                    // Gitea and Forgejo say what the ref is, GitHub at times
                    ["branch" | "tag" | "commit", ref at @ ..] if matches!(self.kind, Kind::Gitea | Kind::Forgejo) => at,
                    ["refs", "heads" | "tags", ref at @ ..] => at,
                    ref at => at,
                };
                let here = match view {
                    // of the default branch when none is said; filtered (by an author), another one
                    "commits" => query.is_none(),
                    _ => !at.is_empty(),
                };
                if !here {
                    return None;
                }
                let raw = query.is_some_and(|q| q.split('&').any(|p| matches!(p, "raw=true" | "raw=1")));
                let view = match view {
                    "raw" | "media" => "raw",
                    "blame" => "blame",
                    "commits" => "commits",
                    _ if raw => "raw",
                    // the entry says which it is, a file or a folder
                    _ => "blob",
                };
                Named::File { view, at: at.join("/") }
            }
            _ => return None,
        })
    }
}

/// The forges the project was imported from.
pub async fn origins(state: &AppState, p: &Project) -> Vec<Origin> {
    let list = forgust_db::imports::origins(&state.db, p.id).await.unwrap_or_else(|e| {
        tracing::warn!(error = %e, "the project's origins not read");
        Vec::new()
    });
    list.iter().filter_map(|o| Origin::new(Kind::parse(&o.source)?, &o.url)).collect()
}

/// Whether `#12` may name a merge request here: written on a forge where issues and pull requests
/// share their numbers.
pub fn shared_numbers(origins: &[Origin]) -> bool {
    origins.iter().any(|o| o.kind.shares_numbers())
}

/// Whether `text`, JSON or HTML, may hold an address of one of `origins`: asked before it is read.
pub fn may_link(text: &[u8], origins: &[Origin]) -> bool {
    origins.iter().any(|o| {
        let own = format!("{}/{}", o.port.map_or(o.host.clone(), |p| format!("{}:{p}", o.host)), o.path.join("/"));
        text.windows(own.len()).any(|w| w.eq_ignore_ascii_case(own.as_bytes()))
    })
}

/// Where each of `addresses` leads here, for `v`, who reads the code or not (`code`): those of the
/// project itself whose place is here, and theirs to see.
pub async fn find(
    state: &AppState,
    p: &Project,
    origins: &[Origin],
    addresses: &[String],
    code: bool,
    v: Viewer,
) -> HashMap<String, HereLink> {
    let links: Vec<(&String, Kind, Read)> =
        addresses.iter().filter_map(|a| origins.iter().find_map(|o| Some((a, o.kind, o.read(a)?)))).take(MAX_LINKS).collect();
    let mut found = HashMap::new();
    if links.is_empty() {
        return found;
    }
    // issues and merge requests, by their numbers there: those the import brought, never one made
    // here since
    let (mut issues, mut mrs, mut tags) = (Vec::new(), Vec::new(), Vec::new());
    for (_, kind, link) in &links {
        match &link.named {
            Named::Numbered { issue, iid, .. } => {
                if *issue || kind.shares_numbers() {
                    issues.push(*iid);
                }
                if !*issue || kind.shares_numbers() {
                    mrs.push(*iid);
                }
            }
            Named::Release(tag) | Named::Tag(tag) => tags.push(tag.clone()),
            _ => {}
        }
    }
    type Titles = HashMap<i64, (String, String)>;
    let titles = |list: Vec<(i64, String, String)>| list.into_iter().map(|(iid, title, st)| (iid, (title, st))).collect::<Titles>();
    let issues = match issues.is_empty() {
        true => Titles::new(),
        false => titles(forgust_db::imports::issue_titles(&state.db, p.id, &issues, v).await.unwrap_or_default()),
    };
    let mrs = match mrs.is_empty() || !code {
        true => Titles::new(),
        false => titles(forgust_db::imports::merge_request_titles(&state.db, p.id, &mrs).await.unwrap_or_default()),
    };
    let released: Vec<String> = match tags.is_empty() {
        true => Vec::new(),
        false => {
            let list = forgust_db::releases::for_tags(&state.db, p.id, &tags).await.unwrap_or_default();
            list.into_iter().map(|r| r.tag_name).collect()
        }
    };
    let mut repo = Repo { state, p, refs: HashMap::new(), folders: HashMap::new() };
    let page = |section: &str| format!("/{}/-/{section}", p.full_path);
    for (address, kind, link) in links {
        let fragment = &link.fragment;
        let here = match &link.named {
            Named::Project => Some(home(p, fragment)),
            Named::Page(list) => {
                (code || list.starts_with("issues")).then(|| plain(page(list), escape_html(&format!("{}/-/{list}", p.full_path))))
            }
            Named::Numbered { issue, iid, tab } => {
                let (as_issue, as_mr) = (issues.get(iid).map(|t| (true, t)), mrs.get(iid).map(|t| (false, t)));
                let either = kind.shares_numbers();
                // GitHub leads `/issues/12` to pull request 12, and the other way round
                let what = if *issue { as_issue.or(as_mr.filter(|_| either)) } else { as_mr.or(as_issue.filter(|_| either)) };
                what.map(|(issue, (title, st))| {
                    let (href, text, class) = match issue {
                        true => (page(&format!("issues/{iid}")), format!("#{iid}"), "ref-issue"),
                        false => (page(&format!("merge_requests/{iid}{tab}")), format!("!{iid}"), "ref-mr"),
                    };
                    HereLink { href, text, class: Some(format!("gfm-ref {class} {st}")), title: Some(title.clone()) }
                })
            }
            Named::Release(tag) | Named::Tag(tag) if released.contains(tag) => {
                Some(plain(page(&format!("releases/{}", encoded(tag))), format!("<code>{}</code>", escape_html(tag))))
            }
            Named::Release(_) => None,
            _ if !code => None,
            Named::Tag(tag) => repo
                .rev(&format!("refs/tags/{tag}"))
                .await
                .map(|_| plain(page(&format!("tree/{}", encoded(tag))), format!("<code>{}</code>", escape_html(tag)))),
            Named::Commit(sha) => {
                repo.rev(sha).await.map(|full| plain(page(&format!("commit/{full}")), format!("<code>{}</code>", short(&full))))
            }
            Named::Compare(from, to) => match (repo.named(from).await, repo.named(to).await) {
                (Some((from, _)), Some((to, _))) => Some(plain(
                    page(&format!("compare/{}...{}", encoded(&from), encoded(&to))),
                    format!("<code>{}...{}</code>", escape_html(short(&from)), escape_html(short(&to))),
                )),
                _ => None,
            },
            Named::File { view, at } => repo.file(at).await.map(|f| match *view {
                // a section of the README: here, the project's page shows it
                "blob" if f.path.is_empty() && f.is_main(p) && !fragment.is_empty() => home(p, fragment),
                view => f.link(view, fragment, p),
            }),
        };
        if let Some(here) = here {
            found.insert(address.clone(), here);
        }
    }
    found
}

/// The project's own page, or a section of its README there.
fn home(p: &Project, section: &str) -> HereLink {
    let hash = if section.is_empty() { "" } else { "#" };
    plain(format!("/{}{hash}{section}", p.full_path), escape_html(&format!("{}{hash}{}", p.full_path, shown(section))))
}

fn plain(href: String, text: String) -> HereLink {
    HereLink { href, text, class: None, title: None }
}

pub(super) fn encoded(path: &str) -> String {
    path.split('/').map(encode_segment).collect::<Vec<_>>().join("/")
}

fn shown(fragment: &str) -> String {
    percent_decode_str(fragment).decode_utf8_lossy().into_owned()
}

/// A commit's id as pages show it; a name as it is.
fn short(name: &str) -> &str {
    if name.len() >= 40 && is_sha(name) { &name[..8] } else { name }
}

/// The repository, as the links of one page ask about it: each ref and each folder read once.
struct Repo<'a> {
    state: &'a AppState,
    p: &'a Project,
    refs: HashMap<String, Option<String>>,
    /// (commit, folder) → its entries, folders or not.
    folders: HashMap<(String, String), HashMap<String, bool>>,
}

/// A file or a folder of the repository.
struct Place {
    git_ref: String,
    path: String,
    folder: bool,
}

impl Repo<'_> {
    /// The commit `rev` names, a full ref or a commit's id.
    async fn rev(&mut self, rev: &str) -> Option<String> {
        if !forgust_storage::validate_rev(rev) {
            return None;
        }
        if let Some(known) = self.refs.get(rev) {
            return known.clone();
        }
        let commit = self.state.storage.resolve(self.p.id, rev).await.ok().flatten();
        self.refs.insert(rev.to_string(), commit.clone());
        commit
    }

    /// A branch, a tag or a commit by the name an address gives it: its name here, and its commit.
    async fn named(&mut self, name: &str) -> Option<(String, String)> {
        let name = match name {
            "HEAD" => self.p.default_branch.clone()?,
            name => name.to_string(),
        };
        for full in [format!("refs/heads/{name}"), format!("refs/tags/{name}")] {
            if let Some(commit) = self.rev(&full).await {
                return Some((name, commit));
            }
        }
        match is_sha(&name) {
            true => self.rev(&name).await.map(|commit| (name, commit)),
            false => None,
        }
    }

    /// `<ref>/<path>`, where the ref may hold slashes too: the first that names a file or a folder.
    async fn file(&mut self, at: &str) -> Option<Place> {
        let parts: Vec<&str> = at.split('/').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return Some(Place { git_ref: self.p.default_branch.clone()?, path: String::new(), folder: true });
        }
        for n in 1..=parts.len().min(MAX_REF_PARTS) {
            let Some((git_ref, commit)) = self.named(&parts[..n].join("/")).await else { continue };
            let path = parts[n..].join("/");
            if let Some(folder) = self.folder(&commit, &path).await {
                return Some(Place { git_ref, path, folder });
            }
        }
        None
    }

    /// Whether `path` is a folder of that commit, or a file; none when it is neither.
    async fn folder(&mut self, commit: &str, path: &str) -> Option<bool> {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        if name.is_empty() {
            return Some(true);
        }
        if !forgust_storage::validate_path(path) {
            return None;
        }
        let key = (commit.to_string(), dir.to_string());
        if !self.folders.contains_key(&key) {
            let entries = self.state.storage.tree(self.p.id, commit, dir).await.unwrap_or_default();
            // a submodule's files are another repository's
            let entries = entries.into_iter().filter(|e| e.kind != EntryKind::Submodule);
            self.folders.insert(key.clone(), entries.map(|e| (e.name, e.kind == EntryKind::Tree)).collect());
        }
        self.folders.get(&key)?.get(name).copied()
    }
}

impl Place {
    /// On the default branch, by its name.
    fn is_main(&self, p: &Project) -> bool {
        p.default_branch.as_deref() == Some(self.git_ref.as_str())
    }

    fn link(&self, view: &str, fragment: &str, p: &Project) -> HereLink {
        let view = match (view, self.folder) {
            ("commits", _) => "commits",
            (_, true) => "tree",
            (view, false) => view,
        };
        let at = if self.path.is_empty() { encoded(&self.git_ref) } else { format!("{}/{}", encoded(&self.git_ref), encoded(&self.path)) };
        let (hash, mut text) = if fragment.is_empty() {
            Default::default()
        } else {
            let lines = fragment.strip_prefix('L').filter(|_| line_range(fragment).is_some());
            (format!("#{fragment}"), lines.map_or_else(|| format!("#{}", shown(fragment)), |l| format!(":{l}")))
        };
        text = match (self.path.as_str(), self.is_main(p)) {
            ("", _) => format!("{}{text}", short(&self.git_ref)),
            (path, true) => format!("{path}{text}"),
            (path, false) => format!("{}:{path}{text}", short(&self.git_ref)),
        };
        plain(format!("/{}/-/{view}/{at}{hash}", p.full_path), format!("<code>{}</code>", escape_html(&text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(kind: Kind, own: &str, address: &str) -> Option<Read> {
        Origin::new(kind, own).unwrap().read(address)
    }

    /// What an address names on GitHub, its fragment after a space.
    fn github(rest: &str) -> Option<(Named, String)> {
        let own = "https://github.com/Acme/shop";
        read(Kind::Github, own, &format!("{own}{rest}")).map(|r| (r.named, r.fragment))
    }

    fn numbered(issue: bool, iid: i64, tab: &'static str) -> Named {
        Named::Numbered { issue, iid, tab }
    }

    fn file(view: &'static str, at: &str) -> Named {
        Named::File { view, at: at.into() }
    }

    #[test]
    fn the_same_project_however_its_address_is_written() {
        let own = "https://github.com/Acme/shop";
        for address in [
            "https://github.com/acme/shop",
            "http://www.GitHub.com/ACME/Shop/",
            "https://github.com/acme/shop.git",
            "https://github.com/acme/shop?tab=readme-ov-file",
        ] {
            assert_eq!(read(Kind::Github, own, address).map(|r| r.named), Some(Named::Project), "{address}");
        }
        for address in [
            "https://github.com/acme/shop-api",
            "https://github.com/acme",
            "https://github.com/acme/shop.git/issues/1",
            "https://api.github.com/acme/shop",
            "https://github.com:8443/acme/shop",
            "https://someone@github.com/acme/shop",
            "https://evil.example/github.com/acme/shop",
            "ssh://github.com/acme/shop",
            "/acme/shop/issues/1",
        ] {
            assert_eq!(read(Kind::Github, own, address), None, "{address}");
        }
        // an instance under a sub-path, on a port of its own
        let own = "http://git.example.com:3000/code/acme/shop";
        assert_eq!(
            read(Kind::Forgejo, own, "http://git.example.com:3000/code/acme/shop/pulls/4").map(|r| r.named),
            Some(numbered(false, 4, ""))
        );
        assert_eq!(read(Kind::Forgejo, own, "http://git.example.com:3000/acme/shop/pulls/4"), None);
    }

    #[test]
    fn github_addresses() {
        let named = |rest: &str| github(rest).map(|(n, _)| n);
        assert_eq!(named("/issues/12"), Some(numbered(true, 12, "")));
        assert_eq!(named("/issues/12#issuecomment-99"), Some(numbered(true, 12, "")));
        assert_eq!(named("/pull/45/files#diff-3"), Some(numbered(false, 45, "/diffs")));
        assert_eq!(named("/pull/45/commits"), Some(numbered(false, 45, "/commits")));
        let sha = "4a5f7c0de1b2a3948576a1b2c3d4e5f60718293a";
        assert_eq!(named(&format!("/pull/45/commits/{sha}")), Some(Named::Commit(sha.into())));
        assert_eq!(named("/commit/4A5F7C0"), Some(Named::Commit("4a5f7c0".into())));
        assert_eq!(named("/compare/v1.0...feature/x"), Some(Named::Compare("v1.0".into(), "feature/x".into())));
        assert_eq!(named("/blob/main/docs/a%20b.md"), Some(file("blob", "main/docs/a b.md")));
        assert_eq!(named("/blob/refs/heads/main/a.md"), Some(file("blob", "main/a.md")));
        assert_eq!(named("/blob/main/logo.png?raw=true"), Some(file("raw", "main/logo.png")));
        assert_eq!(named("/tree/main"), Some(file("blob", "main")));
        assert_eq!(named("/commits"), Some(file("commits", "")));
        assert_eq!(named("/releases/tag/v1.0"), Some(Named::Release("v1.0".into())));
        assert_eq!(named("/issues"), Some(Named::Page("issues")));
        assert_eq!(named("/issues/new/choose"), Some(Named::Page("issues/new")));
        assert_eq!(named("/pulls"), Some(Named::Page("merge_requests")));
        // what has no place here
        for rest in [
            "/issues?q=is%3Aopen",
            "/issues/0",
            "/issues/x",
            "/pull/45.diff",
            "/pull/45/checks",
            "/actions/runs/1",
            "/security/code-scanning/3",
            "/assets/1/2",
            "/files/1/log.txt",
            "/releases",
            "/releases/latest",
            "/releases/download/v1/a.zip",
            "/wiki",
            "/milestone/2",
            "/blob",
            "/compare/main",
            "/commits/main?author=octocat",
        ] {
            assert_eq!(named(rest), None, "{rest}");
        }
    }

    #[test]
    fn a_file_s_lines_and_a_section() {
        let fragment = |rest: &str| github(rest).map(|(_, f)| f).unwrap();
        assert_eq!(fragment("/blob/main/a.rs#L10-L20"), "L10-20");
        assert_eq!(fragment("/blob/main/a.rs#L10C5-L20C3"), "L10-20");
        assert_eq!(fragment("/blob/main/a.rs#L7"), "L7");
        assert_eq!(fragment("/blob/main/a.rs#L7-L7"), "L7");
        assert_eq!(fragment("/blob/main/README.md#usage"), "usage");
        assert_eq!(fragment("#install"), "install");
        assert_eq!(fragment("/issues/12#issuecomment-99"), "");
    }

    #[test]
    fn gitlab_and_gitea_addresses() {
        let own = "https://gitlab.com/acme/tools/cli";
        let named = |rest: &str| read(Kind::Gitlab, own, &format!("{own}{rest}")).map(|r| r.named);
        assert_eq!(named("/-/issues/1"), Some(numbered(true, 1, "")));
        assert_eq!(named("/-/work_items/1"), Some(numbered(true, 1, "")));
        assert_eq!(named("/issues/1"), Some(numbered(true, 1, "")), "as before GitLab 13");
        assert_eq!(named("/-/merge_requests/2/diffs?commit_id=1"), Some(numbered(false, 2, "/diffs")));
        assert_eq!(named("/-/blob/main/a.rb"), Some(file("blob", "main/a.rb")));
        assert_eq!(named("/-/releases/v1"), Some(Named::Release("v1".into())));
        assert_eq!(named("/-/tags/v1"), Some(Named::Tag("v1".into())));
        assert_eq!(named("/-/pipelines/3"), None);

        let own = "https://codeberg.org/acme/shop";
        let named = |rest: &str| read(Kind::Forgejo, own, &format!("{own}{rest}")).map(|r| r.named);
        assert_eq!(named("/pulls/4/files"), Some(numbered(false, 4, "/diffs")));
        assert_eq!(named("/src/branch/main/a.go"), Some(file("blob", "main/a.go")));
        assert_eq!(named("/src/tag/v1/a.go"), Some(file("blob", "v1/a.go")));
        assert_eq!(named("/raw/branch/main/a.go"), Some(file("raw", "main/a.go")));
        assert_eq!(named("/media/branch/main/a.png"), Some(file("raw", "main/a.png")));
        assert_eq!(named("/commits/branch/main"), Some(file("commits", "main")));
        assert_eq!(named("/releases/tag/v1"), Some(Named::Release("v1".into())));
    }

    #[test]
    fn a_text_that_may_name_the_project() {
        let origins = [Origin::new(Kind::Github, "https://github.com/Acme/shop").unwrap()];
        assert!(may_link(br#"{"html":"<a href=\"https://www.github.com/acme/Shop/issues/1\">"}"#, &origins));
        assert!(!may_link(br#"<a href="https://github.com/acme/api">"#, &origins));
        assert!(!may_link(b"", &origins));
    }
}
