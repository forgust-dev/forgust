//! `forgust_assay::history` over a small repository whose history is written here: a Cargo
//! workspace and its image, a web app added then reverted, a crate renamed, a tool rewritten in
//! another language, a branch merged with two commits of its own, and commits that cannot
//! change the map. Then the history read after a commit, and cut short. Then an API's
//! description and the web app reading it, through the same history and against a base.

use std::path::{Path, PathBuf};
use std::process::Command;

use forgust_assay::{Changes, Chapter, ContractChange, ContractHow, ElementKind, History, HistoryOptions, Kind, Options};
use serde_json::json;

const ADA: (&str, &str) = ("Ada", "ada@example.com");
const BOB: (&str, &str) = ("Bob", "bob@example.com");

fn git(dir: &Path, args: &[&str], author: (&str, &str)) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", author.0)
        .env("GIT_AUTHOR_EMAIL", author.1)
        .env("GIT_COMMITTER_NAME", author.0)
        .env("GIT_COMMITTER_EMAIL", author.1)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

/// Writes `files`, removes `gone`, and commits it all as `author`: the new commit.
fn commit(dir: &Path, message: &str, files: &[(&str, &str)], gone: &[&str], author: (&str, &str)) -> String {
    write(dir, files);
    for g in gone {
        std::fs::remove_file(dir.join(g)).unwrap();
    }
    git(dir, &["add", "-A"], author);
    git(dir, &["commit", "-q", "--allow-empty", "-m", message], author);
    git(dir, &["rev-parse", "HEAD"], author)
}

fn ids(list: &[forgust_assay::BlockRef]) -> Vec<&str> {
    list.iter().map(|b| b.id.as_str()).collect()
}

fn links(list: &[forgust_assay::Link]) -> Vec<String> {
    list.iter().map(|l| format!("{} {:?} {}", l.from, l.kind, l.to)).collect()
}

fn titled<'a>(h: &'a History, title: &str) -> &'a Chapter {
    h.chapters
        .iter()
        .find(|c| c.title == title)
        .unwrap_or_else(|| panic!("no chapter {title:?} in {:?}", h.chapters.iter().map(|c| &c.title).collect::<Vec<_>>()))
}

struct Repo {
    dir: PathBuf,
    first: String,
    web: String,
    merge: String,
}

/// A new repository, in a folder of its own for each test (`name`): they run at once.
fn fresh(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"], ADA);
    dir
}

/// The repository.
fn repo(name: &str) -> Repo {
    let dir = fresh(name);
    let first = commit(
        &dir,
        "an api on a core",
        &[
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
            ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n\n[dependencies]\ncore = { path = \"../core\" }\n"),
            ("crates/api/src/main.rs", "fn main() {}\n"),
            ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
            ("crates/core/src/lib.rs", "\n"),
            ("Dockerfile", "FROM rust\nCOPY crates crates\nRUN cargo build -p api\n"),
        ],
        &[],
        ADA,
    );
    // nothing assay reads, and no file added: not even mapped
    commit(&dir, "words", &[("crates/api/src/main.rs", "fn main() { println!(\"hi\"); }\n")], &[], ADA);
    // a file added, but an example's: the map stays as it was
    commit(
        &dir,
        "an example",
        &[("examples/demo/Cargo.toml", "[package]\nname = \"demo\"\n"), ("examples/demo/src/main.rs", "fn main() {}\n")],
        &[],
        ADA,
    );
    let web = commit(&dir, "a web app", &[("web/package.json", "{\"name\": \"web\", \"dependencies\": {\"react\": \"19\"}}\n")], &[], BOB);
    commit(
        &dir,
        "a tool",
        &[("tools/tool/package.json", "{\"name\": \"tool\", \"bin\": \"index.js\"}\n"), ("tools/tool/index.js", "\n")],
        &[],
        ADA,
    );
    commit(
        &dir,
        "rename core to base",
        &[
            ("crates/core/Cargo.toml", "[package]\nname = \"base\"\n"),
            ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n\n[dependencies]\nbase = { path = \"../core\" }\n"),
        ],
        &[],
        ADA,
    );
    commit(
        &dir,
        "the tool in Rust",
        &[("tools/tool/Cargo.toml", "[package]\nname = \"tool\"\n"), ("tools/tool/src/main.rs", "fn main() {}\n")],
        &["tools/tool/package.json", "tools/tool/index.js"],
        ADA,
    );
    // a branch of two commits, merged after one more on main
    git(&dir, &["checkout", "-q", "-b", "worker"], BOB);
    commit(
        &dir,
        "a worker",
        &[("crates/worker/Cargo.toml", "[package]\nname = \"worker\"\n"), ("crates/worker/src/main.rs", "fn main() {}\n")],
        &[],
        BOB,
    );
    commit(
        &dir,
        "the worker uses base",
        &[("crates/worker/Cargo.toml", "[package]\nname = \"worker\"\n\n[dependencies]\nbase = { path = \"../core\" }\n")],
        &[],
        BOB,
    );
    git(&dir, &["checkout", "-q", "main"], ADA);
    commit(&dir, "a readme", &[("README.md", "# Shop\n")], &[], ADA);
    git(&dir, &["merge", "-q", "--no-ff", "worker", "-m", "Merge branch 'worker'"], ADA);
    let merge = git(&dir, &["rev-parse", "HEAD"], ADA);
    git(&dir, &["revert", "--no-edit", &web], BOB);
    Repo { dir, first, web, merge }
}

/// Each commit that changed the map, with what it changed: blocks and links come and go, a
/// renamed crate keeps its links, a tool rewritten changes kind, and a merge's changes are told
/// by the commits of its branch.
#[test]
fn tells_what_each_commit_changed() {
    let r = repo("history-told");
    let h = forgust_assay::history(&r.dir, &Options::default(), &HistoryOptions::default()).unwrap();
    assert_eq!(h.since, None);
    assert_eq!(h.start, None, "from the first commit");
    let titles: Vec<&str> = h.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "an api on a core",
            "a web app",
            "a tool",
            "rename core to base",
            "the tool in Rust",
            "a worker",
            "the worker uses base",
            "Revert \"a web app\""
        ],
        "no chapter for what changed nothing: words, an example, a readme"
    );

    let first = &h.chapters[0];
    assert_eq!(first.commit, r.first);
    assert_eq!((first.author.as_str(), first.email.as_str()), ADA);
    assert_eq!(ids(&first.changes.blocks_added), ["api", "core", "image"]);
    assert_eq!(links(&first.changes.links_added), ["api Uses core", "image Builds api"]);

    let web = titled(&h, "a web app");
    assert_eq!(web.commit, r.web);
    assert_eq!((web.author.as_str(), ids(&web.changes.blocks_added)), ("Bob", vec!["web"]));

    // the crate keeps its manifest under another name: renamed, its link with it
    let renamed = &titled(&h, "rename core to base").changes;
    assert_eq!(renamed.blocks_renamed.iter().map(|r| (r.from.id.as_str(), r.to.id.as_str())).collect::<Vec<_>>(), [("core", "base")]);
    assert!(renamed.blocks_added.is_empty() && renamed.blocks_removed.is_empty());
    assert!(renamed.links_added.is_empty() && renamed.links_removed.is_empty(), "api uses base as it used core: {renamed:?}");

    let rewritten = &titled(&h, "the tool in Rust").changes;
    assert_eq!(
        rewritten.kinds_changed.iter().map(|k| (k.id.as_str(), k.from, k.to)).collect::<Vec<_>>(),
        [("tool", Kind::Node, Kind::Rust)]
    );
    assert!(rewritten.blocks_added.is_empty() && rewritten.blocks_removed.is_empty());

    // the merge brought them, made by the commits of its branch: theirs, at the merge's time
    let worker = titled(&h, "a worker");
    assert_eq!((worker.merge.as_deref(), worker.author.as_str()), (Some(r.merge.as_str()), "Bob"));
    assert_eq!(ids(&worker.changes.blocks_added), ["worker"]);
    let uses = titled(&h, "the worker uses base");
    assert_eq!(uses.merge.as_deref(), Some(r.merge.as_str()));
    assert_eq!(links(&uses.changes.links_added), ["worker Uses base"]);
    assert_eq!(worker.at, uses.at, "both reached main with the merge");

    // the revert undoes the web app, and nothing else does
    let revert = titled(&h, "Revert \"a web app\"");
    assert_eq!(ids(&revert.changes.blocks_removed), ["web"]);
    assert!(revert.changes.undoes(&web.changes));
    assert!(!web.changes.undoes(&titled(&h, "a tool").changes));
    assert!(!Changes::default().undoes(&Changes::default()), "nothing undoes nothing");

    let story = h.story();
    assert!(story.contains("  » core is now base\n"), "{story}");
    assert!(story.contains("  ~ tool: node -> rust\n"), "{story}");
    assert!(story.contains("  + worker uses base\n"), "{story}");
}

/// After `since`, only what came after it; with too few maps to go back to the first commit, the
/// history starts from the map as it was before the commits mapped.
#[test]
fn reads_after_a_commit_and_cuts_short() {
    let r = repo("history-after");
    let after = |since: &str, max| {
        forgust_assay::history(&r.dir, &Options::default(), &HistoryOptions { since: Some(since.to_string()), max }).unwrap()
    };

    let h = after(&r.merge, 100);
    assert_eq!(h.since.as_deref(), Some(r.merge.as_str()));
    assert_eq!(h.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Revert \"a web app\""]);

    // a commit the branch does not have: the whole history
    let h = after("0000000000000000000000000000000000000000", 100);
    assert_eq!((h.since, h.chapters.len()), (None, 8));

    // two maps: the revert and the merge's; what came before them is the map at its first parent
    let h = forgust_assay::history(&r.dir, &Options::default(), &HistoryOptions { since: None, max: 2 }).unwrap();
    let start = h.start.expect("cut short");
    assert_eq!(start.commit, git(&r.dir, &["rev-parse", &format!("{}^1", r.merge)], ADA));
    assert_eq!(
        h.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(),
        ["a worker", "the worker uses base", "Revert \"a web app\""]
    );

    // cut short after `since`: the history read replaces the forge's
    let h = after(&r.first, 2);
    assert!(h.since.is_none() && h.start.is_some());
}

/// An OpenAPI description of a pets' API: its version and words change, what it describes not.
fn description(version: &str, paths: serde_json::Value, schemas: serde_json::Value) -> String {
    let doc = json!({
        "openapi": "3.1.0",
        "info": { "title": "Pets", "version": version, "description": format!("The pets, as of {version}") },
        "paths": paths,
        "components": { "schemas": schemas },
    });
    serde_json::to_string_pretty(&doc).unwrap()
}

struct Api {
    dir: PathBuf,
    first: String,
}

/// An API keeping its description beside its code, a web app generating its client from it, and
/// the description's changes: its words, a branch adding owners in two commits, an operation
/// removed, a commit that breaks the file and one that mends it, and the removal reverted.
fn api_repo(name: &str) -> Api {
    const FILE: &str = "crates/api/openapi.json";
    let dir = fresh(name);
    let pets = json!({ "/pets": { "get": {} }, "/pets/{id}": { "get": {}, "delete": {} } });
    let pet = json!({ "Pet": { "type": "object", "properties": { "id": {}, "name": {} } } });
    let first = commit(
        &dir,
        "an api and its web app",
        &[
            ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n"),
            ("crates/api/src/main.rs", "fn main() {}\n"),
            (FILE, &description("1.0", pets.clone(), pet.clone())),
            (
                "web/package.json",
                "{\"name\": \"web\", \"scripts\": {\"gen\": \"openapi-typescript ../crates/api/openapi.json -o src/api.d.ts\"}}\n",
            ),
        ],
        &[],
        ADA,
    );
    commit(&dir, "its words", &[(FILE, &description("1.1", pets.clone(), pet.clone()))], &[], ADA);
    git(&dir, &["checkout", "-q", "-b", "owners"], BOB);
    let mut paths = pets.clone();
    paths["/owners"] = json!({ "get": {} });
    let mut schemas = pet.clone();
    schemas["Owner"] = json!({ "type": "object", "properties": { "id": {} } });
    commit(&dir, "owners", &[(FILE, &description("1.2", paths.clone(), schemas.clone()))], &[], BOB);
    schemas["Pet"]["properties"]["owner"] = json!({ "$ref": "#/components/schemas/Owner" });
    commit(&dir, "a pet's owner", &[(FILE, &description("1.2", paths.clone(), schemas.clone()))], &[], BOB);
    commit(
        &dir,
        "the owners' service",
        &[("crates/owners/Cargo.toml", "[package]\nname = \"owners\"\n"), ("crates/owners/src/main.rs", "fn main() {}\n")],
        &[],
        BOB,
    );
    git(&dir, &["checkout", "-q", "main"], ADA);
    commit(&dir, "a readme", &[("README.md", "# Pets\n")], &[], ADA);
    git(&dir, &["merge", "-q", "--no-ff", "owners", "-m", "Merge branch 'owners'"], ADA);
    git(&dir, &["checkout", "-q", "-b", "ages"], BOB);
    schemas["Pet"]["properties"]["age"] = json!({ "type": "integer" });
    commit(&dir, "a pet's age", &[(FILE, &description("1.2", paths.clone(), schemas.clone()))], &[], BOB);
    git(&dir, &["checkout", "-q", "main"], ADA);
    git(&dir, &["merge", "-q", "--no-ff", "ages", "-m", "Merge branch 'ages'"], ADA);
    paths["/pets/{id}"] = json!({ "get": {} });
    let kept = description("1.3", paths, schemas);
    let stay = commit(&dir, "pets stay", &[(FILE, &kept)], &[], ADA);
    commit(&dir, "a broken description", &[(FILE, "{ \"openapi\": ")], &[], BOB);
    commit(&dir, "mended", &[(FILE, &kept)], &[], BOB);
    git(&dir, &["revert", "--no-edit", &stay], BOB);
    Api { dir, first }
}

fn elements(c: &ContractChange, added: bool) -> Vec<String> {
    let list = if added { &c.added } else { &c.removed };
    list.iter()
        .map(|e| match (&e.kind, &e.schema) {
            (ElementKind::Schema, _) => format!("schema {}", e.name),
            (_, Some(s)) => format!("{s}.{}", e.name),
            (_, None) => e.name.clone(),
        })
        .collect()
}

/// A contract's history: added whole with its file, each change by the commit that made it (a
/// merge's by the commits of its branch when the merge changes the map too, else by the merge
/// itself), its words and a file that does not parse for a while telling nothing. Only the map's
/// changes undo others: a contract's are not drawn.
#[test]
fn tells_what_each_commit_changed_to_a_contract() {
    let r = api_repo("history-contracts");
    let h = forgust_assay::history(&r.dir, &Options::default(), &HistoryOptions::default()).unwrap();
    let titles: Vec<&str> = h.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "an api and its web app",
            "owners",
            "a pet's owner",
            "the owners' service",
            "Merge branch 'ages'",
            "pets stay",
            "Revert \"pets stay\""
        ],
        "no chapter for its words, a readme, the owners' merge (its branch made it all), nor the broken file and its mending"
    );

    let first = &titled(&h, "an api and its web app").changes;
    assert_eq!(ids(&first.blocks_added), ["api", "web"]);
    let [added] = &first.contracts[..] else { panic!("{:?}", first.contracts) };
    assert_eq!(
        (added.path.as_str(), added.how, added.readers.as_slice()),
        ("crates/api/openapi.json", ContractHow::Added, &["web".to_string()][..])
    );
    assert!(added.added.is_empty(), "added whole: not each of its elements");

    let one = |title: &str| -> ContractChange {
        let c = titled(&h, title);
        assert!(!c.changes.changes_the_map(), "{title}: the map stays");
        let [k] = &c.changes.contracts[..] else { panic!("{title}: {:?}", c.changes.contracts) };
        assert_eq!((k.how, k.readers.as_slice()), (ContractHow::Changed, &["web".to_string()][..]), "{title}");
        k.clone()
    };
    let owners = one("owners");
    assert_eq!(elements(&owners, true), ["GET /owners", "schema Owner"], "an Owner's fields come with it");
    assert!(owners.removed.is_empty());
    assert_eq!(elements(&one("a pet's owner"), true), ["Pet.owner"]);
    let merge = git(&r.dir, &["rev-parse", "HEAD~5"], ADA);
    for title in ["owners", "a pet's owner", "the owners' service"] {
        assert_eq!(titled(&h, title).merge.as_deref(), Some(merge.as_str()), "{title}");
    }
    assert_eq!(ids(&titled(&h, "the owners' service").changes.blocks_added), ["owners"]);
    // a merge that changes only the contract: its branch is not mapped again
    let ages = titled(&h, "Merge branch 'ages'");
    assert_eq!((ages.commit.as_str(), ages.merge.as_deref()), (git(&r.dir, &["rev-parse", "HEAD~4"], ADA).as_str(), None));
    assert_eq!(elements(&one("Merge branch 'ages'"), true), ["Pet.age"]);
    let stay = one("pets stay");
    assert_eq!((elements(&stay, false), elements(&stay, true)), (vec!["DELETE /pets/{id}".to_string()], vec![]));
    assert_eq!(elements(&one("Revert \"pets stay\""), true), ["DELETE /pets/{id}"]);
    assert!(
        !titled(&h, "Revert \"pets stay\"").changes.undoes(&titled(&h, "pets stay").changes),
        "the map shows no contract: nothing there to undo"
    );

    let story = h.story();
    assert!(story.contains("  ~ the API crates/api/openapi.json: adds GET /owners, schema Owner (read by web)\n"), "{story}");
    assert!(story.contains("  ~ the API crates/api/openapi.json: removes DELETE /pets/{id} (read by web)\n"), "{story}");
}

/// A report against a merge request's base: what its commits changed to the contracts, net, and
/// the map keeping a contract's counts and readers, not its elements.
#[test]
fn compares_the_contracts_with_a_base() {
    let r = api_repo("history-base");
    let opts = Options::default();
    let mut report = forgust_assay::report::report(&r.dir, &opts).unwrap();
    report.compare_with(&r.dir, &opts, "HEAD~8").unwrap();
    let base = report.base.clone().expect("compared");
    assert_eq!(base.commit, r.first, "the base in full");
    let [k] = &base.contracts[..] else { panic!("{:?}", base.contracts) };
    assert_eq!(k.how, ContractHow::Changed);
    assert_eq!(elements(k, true), ["GET /owners", "schema Owner", "Pet.age", "Pet.owner"], "the removal reverted is no change");
    assert!(k.removed.is_empty());

    let written = serde_json::to_value(&report).unwrap();
    assert_eq!(
        written["map"]["contracts"],
        json!([{ "path": "crates/api/openapi.json", "kind": "openapi", "readers": ["web"], "operations": 4, "schemas": 2 }])
    );
    assert_eq!(written["base"]["contracts"][0]["added"][3], json!({ "kind": "field", "schema": "Pet", "name": "owner" }));

    let mut gone = report.clone();
    assert!(gone.compare_with(&r.dir, &opts, "0000000000000000000000000000000000000000").is_err(), "a base the clone lacks");
}

/// A merge request's commits told as one: per contract, what one gained and the next lost is no
/// change, and a contract it added is added whatever came after.
#[test]
fn a_merge_requests_contract_changes_net() {
    let r = api_repo("history-net");
    let h = forgust_assay::history(&r.dir, &Options::default(), &HistoryOptions::default()).unwrap();
    let of = |titles: &[&str]| {
        forgust_assay::net_contracts(
            h.chapters.iter().filter(|c| titles.contains(&c.title.as_str())).flat_map(|c| c.changes.contracts.clone()).collect::<Vec<_>>(),
        )
    };
    let [k] = &of(&["owners", "a pet's owner"])[..] else { panic!() };
    assert_eq!((k.how, elements(k, true)), (ContractHow::Changed, vec!["GET /owners".into(), "schema Owner".into(), "Pet.owner".into()]));
    assert!(of(&["pets stay", "Revert \"pets stay\""]).is_empty(), "removed, then back");
    let [k] = &of(&["an api and its web app", "owners", "pets stay"])[..] else { panic!() };
    assert_eq!((k.how, k.added.len()), (ContractHow::Added, 0), "new: told whole");
}

/// A migration reached through a link: git keeps the link as no text, and so does the clone's
/// reader for a migration, so that a merge request that does not touch it does not change it.
#[cfg(unix)]
#[test]
fn a_linked_migration_is_not_told_changed() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("history-linked-migration");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("migrations")).unwrap();
    git(&dir, &["init", "-q", "-b", "main"], ADA);
    std::os::unix::fs::symlink("../shared/2_b.sql", dir.join("migrations/2_b.sql")).unwrap();
    let files = [
        ("Cargo.toml", "[package]\nname = \"store\"\n"),
        ("src/lib.rs", ""),
        ("migrations/1_a.sql", "CREATE TABLE a (id int);\n"),
        ("shared/2_b.sql", "CREATE TABLE b (id int);\n"),
    ];
    commit(&dir, "a database, a migration linked", &files, &[], ADA);
    commit(&dir, "code", &[("src/lib.rs", "pub fn f() {}\n")], &[], ADA);

    let opts = Options::default();
    let mut report = forgust_assay::report::report(&dir, &opts).unwrap();
    report.compare_with(&dir, &opts, "HEAD~1").unwrap();
    assert_eq!(report.base.unwrap().migrations, [], "the link is not changed");
    // added, it is said not read
    let h = forgust_assay::history(&dir, &opts, &HistoryOptions::default()).unwrap();
    let [m] = &titled(&h, "a database, a migration linked").changes.migrations[..] else { panic!() };
    assert_eq!((m.added.len(), m.unread), (2, 1));
}

/// A description reached through a link: git keeps the link as no text while a clone's reader
/// follows it, so the link is compared with nothing, rather than told new at every merge request.
#[cfg(unix)]
/// A description that does not parse for a while, its mending changing it: what changed is told
/// by the mending, whether the history is read at once or again from the broken commit (as the
/// forge reads it after each push).
#[test]
fn a_mended_description_is_compared_with_its_last_reading() {
    const FILE: &str = "crates/api/openapi.json";
    let dir = fresh("history-mended");
    let spec = |paths: serde_json::Value| description("1", paths, json!({}));
    let api = ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n");
    commit(&dir, "an api", &[api, (FILE, &spec(json!({ "/pets": { "get": {} } })))], &[], ADA);
    let broken = commit(&dir, "a broken description", &[(FILE, "{ \"openapi\": ")], &[], BOB);
    commit(&dir, "mended, with owners", &[(FILE, &spec(json!({ "/pets": { "get": {} }, "/owners": { "get": {} } })))], &[], BOB);
    let told = |since: Option<&str>| {
        let h = forgust_assay::history(&dir, &Options::default(), &HistoryOptions { since: since.map(str::to_string), max: 100 }).unwrap();
        h.chapters
            .iter()
            .flat_map(|c| c.changes.contracts.iter().map(move |k| (c.title.clone(), k.how, elements(k, true))))
            .collect::<Vec<_>>()
    };
    let mended = ("mended, with owners".to_string(), ContractHow::Changed, vec!["GET /owners".to_string()]);
    assert_eq!(told(None), [("an api".to_string(), ContractHow::Added, Vec::new()), mended.clone()]);
    assert_eq!(told(Some(&broken)), [mended]);
}

#[test]
fn a_linked_description_is_compared_with_nothing() {
    let dir = fresh("history-link");
    std::fs::create_dir_all(dir.join("web")).unwrap();
    let spec = |paths: serde_json::Value| description("1", paths, json!({}));
    let api = [("crates/api/Cargo.toml", "[package]\nname = \"api\"\n".to_string())];
    commit(&dir, "an api", &[(api[0].0, &api[0].1), ("crates/api/openapi.json", &spec(json!({ "/pets": { "get": {} } })))], &[], ADA);
    std::os::unix::fs::symlink("../crates/api/openapi.json", dir.join("web/openapi.json")).unwrap();
    let web = "{\"name\": \"web\", \"scripts\": {\"gen\": \"openapi-typescript openapi.json\"}}\n";
    commit(&dir, "a web app, linked to it", &[("web/package.json", web)], &[], ADA);
    commit(&dir, "owners", &[("crates/api/openapi.json", &spec(json!({ "/pets": { "get": {} }, "/owners": { "get": {} } })))], &[], ADA);

    let opts = Options::default();
    let mut report = forgust_assay::report::report(&dir, &opts).unwrap();
    report.compare_with(&dir, &opts, "HEAD~1").unwrap();
    let told: Vec<(&str, ContractHow)> = report.base.as_ref().unwrap().contracts.iter().map(|c| (c.path.as_str(), c.how)).collect();
    assert_eq!(told, [("crates/api/openapi.json", ContractHow::Changed)], "the link is not new");

    let h = forgust_assay::history(&dir, &opts, &HistoryOptions::default()).unwrap();
    let told: Vec<(&str, &str, ContractHow)> =
        h.chapters.iter().flat_map(|c| c.changes.contracts.iter().map(move |k| (c.title.as_str(), k.path.as_str(), k.how))).collect();
    assert_eq!(
        told,
        [("an api", "crates/api/openapi.json", ContractHow::Added), ("owners", "crates/api/openapi.json", ContractHow::Changed)]
    );
}

/// A `.proto` and a GraphQL schema through the same history, read by the crate whose build.rs
/// compiles the one and the web app whose codegen.yml names the other: a message removed takes
/// its fields and the types nested in it, a field numbered again is one removed and one added,
/// and a client's queries tell nothing.
#[test]
fn tells_what_each_commit_changed_to_a_proto_file_and_a_graphql_schema() {
    const PROTO: &str = "proto/shop.proto";
    const SCHEMA: &str = "schema.graphql";
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("history-proto-graphql");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"], ADA);
    let proto = |payment: &str, more: &str| {
        format!(
            "syntax = \"proto3\";\npackage shop.v1;\nservice Shop {{\n  rpc Pay(Payment) returns (Payment);\n}}\nmessage Payment {{\n{payment}}}\n{more}"
        )
    };
    let refund = "message Refund {\n  string id = 1;\n  message Reason { string text = 1; }\n  enum Kind { KIND_UNSPECIFIED = 0; }\n}\n";
    commit(
        &dir,
        "a shop",
        &[
            ("crates/api/Cargo.toml", "[package]\nname = \"api\"\n"),
            ("crates/api/src/main.rs", "fn main() {}\n"),
            ("crates/api/build.rs", "fn main() {\n    tonic_build::compile_protos(\"../../proto/shop.proto\").unwrap();\n}\n"),
            (PROTO, &proto("  string id = 1;\n  int64 amount = 2;\n", refund)),
            (SCHEMA, "type Query { orders: [Order] }\ntype Order { id: ID! }\n"),
            ("web/package.json", "{\"name\": \"web\"}\n"),
            ("web/codegen.yml", "schema: ../schema.graphql\ndocuments: src/**/*.graphql\n"),
        ],
        &[],
        ADA,
    );
    commit(&dir, "refunds go", &[(PROTO, &proto("  string id = 1;\n  int64 amount = 3;\n", ""))], &[], ADA);
    commit(&dir, "the web app's queries", &[("web/src/orders.graphql", "query Orders { orders { id } }\n")], &[], BOB);
    commit(
        &dir,
        "an order's total",
        &[(SCHEMA, "type Query { orders: [Order] order(id: ID!): Order }\ntype Order { id: ID! total: Int }\n")],
        &[],
        BOB,
    );

    let h = forgust_assay::history(&dir, &Options::default(), &HistoryOptions::default()).unwrap();
    let titles: Vec<&str> = h.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["a shop", "refunds go", "an order's total"], "nothing for the queries");
    let added: Vec<(&str, ContractHow, &[String])> =
        titled(&h, "a shop").changes.contracts.iter().map(|k| (k.path.as_str(), k.how, k.readers.as_slice())).collect();
    assert_eq!(added, [(PROTO, ContractHow::Added, &["api".to_string()][..]), (SCHEMA, ContractHow::Added, &["web".to_string()][..])]);
    let story = h.story();
    assert!(
        story.contains(
            "  ~ the API proto/shop.proto: removes type Refund, field Payment.amount = 2; adds field Payment.amount = 3 (read by api)\n"
        ),
        "{story}"
    );
    assert!(story.contains("  ~ the API schema.graphql: adds query order, field Order.total (read by web)\n"), "{story}");
}

/// What each commit did to a database, by the migrations it adds: net (a table a merge request
/// creates is created, whatever its next commit drops of it); nothing for an index alone; a
/// migration already there changed; and against a merge request's base.
#[test]
fn tells_what_each_commit_did_to_a_database() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("history-migrations");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"], ADA);
    let users = "migrations/20260101000000_users.sql";
    let first = commit(
        &dir,
        "a database",
        &[
            ("Cargo.toml", "[package]\nname = \"store\"\nversion = \"0.1.0\"\n"),
            ("src/lib.rs", ""),
            (users, "CREATE TABLE users (id bigint PRIMARY KEY, email text);\n"),
        ],
        &[],
        ADA,
    );
    commit(&dir, "an index", &[("migrations/20260102000000_users_email.sql", "CREATE INDEX users_email ON users (email);\n")], &[], ADA);
    commit(&dir, "no more emails", &[("migrations/20260103000000_no_email.sql", "ALTER TABLE users DROP COLUMN email;\n")], &[], BOB);
    commit(&dir, "spaces", &[(users, "-- the users\nCREATE TABLE users (\n  id bigint PRIMARY KEY,\n  email text\n);\n")], &[], ADA);
    commit(&dir, "fix the first", &[(users, "CREATE TABLE users (id bigint PRIMARY KEY, email text NOT NULL);\n")], &[], ADA);
    git(&dir, &["checkout", "-q", "-b", "jobs"], BOB);
    commit(&dir, "jobs", &[("migrations/20260104000000_jobs.sql", "CREATE TABLE jobs (id bigint, tmp int);\n")], &[], BOB);
    commit(
        &dir,
        "no tmp",
        &[("migrations/20260105000000_no_tmp.sql", "ALTER TABLE jobs DROP COLUMN tmp;\nDO $$ BEGIN END $$;\n")],
        &[],
        BOB,
    );
    git(&dir, &["checkout", "-q", "main"], ADA);
    git(&dir, &["merge", "-q", "--no-ff", "-m", "Merge jobs", "jobs"], ADA);

    let h = forgust_assay::history(&dir, &Options::default(), &HistoryOptions::default()).unwrap();
    let said = |c: &Chapter| -> Vec<String> { c.changes.migrations.iter().flat_map(|m| m.done.iter().map(|d| d.text())).collect() };
    let made = titled(&h, "a database");
    assert_eq!(ids(&made.changes.blocks_added), ["store", "migrations"]);
    let [m] = &made.changes.migrations[..] else { panic!("{:?}", made.changes.migrations) };
    assert_eq!((m.path.as_str(), m.how, m.readers.clone()), ("migrations", ContractHow::Added, vec!["store".to_string()]));
    assert_eq!(said(made), ["creates the table users"]);
    assert!(h.chapters.iter().all(|c| c.title != "an index" && c.title != "spaces"), "an index alone, spaces: nothing");
    assert_eq!(said(titled(&h, "no more emails")), ["drops the column users.email"]);
    let fixed = titled(&h, "fix the first");
    assert_eq!(fixed.changes.migrations[0].edited, [users]);
    assert!(said(fixed).is_empty());
    // the branch's commits told as one, on its merge
    let merged = titled(&h, "Merge jobs");
    assert_eq!(said(merged), ["creates the table jobs"]);
    assert_eq!(merged.changes.migrations[0].unread, 1);
    assert!(h.chapters.iter().all(|c| c.title != "jobs" && c.title != "no tmp"));
    assert!(h.story().contains("~ the migrations migrations: creates the table jobs; 1 statement not read (run by store)"));

    // a merge request's: since its base, the first commit
    let opts = Options::default();
    let mut report = forgust_assay::report::report(&dir, &opts).unwrap();
    report.compare_with(&dir, &opts, &first).unwrap();
    let base = report.base.clone().expect("compared");
    let [m] = &base.migrations[..] else { panic!("{:?}", base.migrations) };
    assert_eq!(m.done.iter().map(|d| d.text()).collect::<Vec<_>>(), ["drops the column users.email", "creates the table jobs"]);
    assert_eq!((m.edited.clone(), m.unread), (vec![users.to_string()], 1));
    let written = serde_json::to_value(&report).unwrap();
    assert_eq!(written["base"]["migrations"][0]["done"][0], json!({ "what": "drop_column", "name": "users", "column": "email" }));
    assert!(written["map"].get("migrations").is_none(), "the map keeps none");

    // saved by other tools: in Latin-1, in UTF-16 (SQL Server's), with a byte order mark
    let merged = git(&dir, &["rev-parse", "HEAD"], ADA);
    std::fs::write(dir.join("migrations/20260106000000_names.sql"), b"-- pr\xe9noms\nALTER TABLE users ADD COLUMN name text;\n").unwrap();
    commit(&dir, "names", &[], &[], ADA);
    let utf16: Vec<u8> =
        [0xff, 0xfe].into_iter().chain("CREATE TABLE logs (id int);\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
    std::fs::write(dir.join("migrations/20260107000000_logs.sql"), utf16).unwrap();
    std::fs::write(dir.join("migrations/20260108000000_tags.sql"), "\u{feff}CREATE TABLE tags (id int);\n").unwrap();
    commit(&dir, "logs and tags", &[], &[], ADA);
    let h = forgust_assay::history(&dir, &Options::default(), &HistoryOptions::default()).unwrap();
    let names = titled(&h, "names");
    assert_eq!((said(names), names.changes.migrations[0].unread), (vec!["adds the column users.name".to_string()], 0));
    let logs = titled(&h, "logs and tags");
    assert_eq!(
        (said(logs), logs.changes.migrations[0].unread),
        (vec!["creates the table logs".to_string(), "creates the table tags".to_string()], 0)
    );
    // and so in the clone itself
    let mut report = forgust_assay::report::report(&dir, &opts).unwrap();
    report.compare_with(&dir, &opts, &merged).unwrap();
    let [m] = &report.base.expect("compared").migrations[..] else { panic!() };
    let told: Vec<String> = m.done.iter().map(|d| d.text()).collect();
    assert_eq!(told, ["adds the column users.name", "creates the table logs", "creates the table tags"]);
    assert_eq!((m.added.len(), m.unread), (3, 0));
}
