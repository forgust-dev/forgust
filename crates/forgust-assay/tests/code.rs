//! Whose each folder is, when the manifests do not say: the language's that fills it. Small
//! repositories written here, shaped as public ones are (Gitea, Chatwoot, immich, umami…).

use std::collections::HashMap;

use forgust_assay::{Block, Kind, RepoMap, Snapshot};

/// The map of a repository: the files whose text matters, and the paths of the others.
fn map(name: &str, texts: &[(&str, &str)], others: &[String]) -> RepoMap {
    forgust_assay::map_snapshot(&snapshot(name, texts, others)).unwrap()
}

fn snapshot(name: &str, texts: &[(&str, &str)], others: &[String]) -> Snapshot {
    let mut files: Vec<String> = texts.iter().map(|(p, _)| p.to_string()).chain(others.iter().cloned()).collect();
    files.sort();
    let read = texts.iter().filter(|(p, _)| forgust_assay::reads(p)).map(|(p, t)| (p.to_string(), t.to_string()));
    let texts: HashMap<String, String> = read.collect();
    Snapshot { name: name.to_string(), files, texts, ..Default::default() }
}

/// `n` files in each of these folders, named `f0.ext`, `f1.ext`…
fn code(n: usize, ext: &str, folders: &[&str]) -> Vec<String> {
    folders.iter().flat_map(|d| (0..n).map(move |i| format!("{d}/f{i}.{ext}"))).collect()
}

/// What each block that holds code is: its name, its kind, its folders, its first language.
fn said(map: &RepoMap) -> Vec<String> {
    let code = |b: &&Block| matches!(b.kind, Kind::Rust | Kind::Node | Kind::Python | Kind::Go | Kind::Code);
    map.blocks
        .iter()
        .filter(code)
        .map(|b| {
            let language = b.languages.first().map_or("nothing", |l| l.name.as_str());
            format!("{} ({:?}) {}: {language}", b.name, b.kind, b.roots.join(" "))
        })
        .collect()
}

fn links(map: &RepoMap) -> Vec<String> {
    map.links.iter().map(|l| format!("{} {:?} {}", l.from, l.kind, l.to)).collect()
}

/// Three manifests at the top of a Go server (Gitea): npm's is its web part's, in the folder its
/// code fills; Python's only runs a formatter, and is part of the server.
#[test]
fn each_folder_goes_to_the_language_that_fills_it() {
    let texts = [
        ("go.mod", "module example.com/gitea\n"),
        ("package.json", r#"{"name": "gitea", "dependencies": {"vue": "3"}}"#),
        ("pyproject.toml", "[project]\nname = \"gitea\"\n"),
        ("vite.config.ts", ""),
        ("main.go", ""),
        ("tools/lint.py", ""),
        ("Dockerfile", "FROM golang\nCOPY . .\n"),
    ];
    let others = [code(20, "go", &["models", "routers", "services/auth"]), code(9, "ts", &["web_src/js"]), code(9, "js", &["public"])];
    let map = map("gitea", &texts, &others.concat());
    assert_eq!(said(&map), ["web_src (Node) web_src package.json: TypeScript", "gitea (Go) .: Go"]);
    let server = map.blocks.iter().find(|b| b.kind == Kind::Go).unwrap();
    assert_eq!(server.manifests, ["go.mod", "pyproject.toml"], "the formatter's is the server's");
    assert_eq!(links(&map), [format!("image Builds {}", server.id)]);
    assert_eq!(map.unassigned.files, 0);
}

/// A language with more files than the one around it, but a folder to itself (Chatwoot's
/// `app/javascript`), does not name the whole.
#[test]
fn a_language_in_a_folder_of_its_own_is_not_the_whole() {
    let texts = [("package.json", r#"{"name": "@chat/chat"}"#), ("Gemfile", "")];
    let ruby = ["app/models", "app/controllers", "lib/jobs", "config", "db"];
    let others = [code(10, "rb", &ruby), code(70, "vue", &["app/javascript/dashboard"])];
    let map = map("chat", &texts, &others.concat());
    assert_eq!(said(&map), ["javascript (Node) app/javascript package.json: Vue", "chat (Code) .: Ruby"]);
}

/// Code with no manifest assay reads: a block, named after the repository, or after its folder
/// beside others (immich's `mobile`).
#[test]
fn code_with_no_manifest_is_a_block() {
    let java = code(9, "java", &["src/main/java/com/example/shop"]);
    let tests = code(30, "java", &["src/test/java/com/example/shop"]);
    let alone = map("shop", &[("pom.xml", "")], &[java.clone(), tests].concat());
    assert_eq!(said(&alone), ["shop (Code) .: Java"]);

    let texts = [("server/package.json", r#"{"name": "server"}"#), ("web/package.json", r#"{"name": "web"}"#)];
    let others = [code(20, "ts", &["server/src", "web/src"]), code(12, "dart", &["mobile/lib/pages", "mobile/lib/models"])];
    let beside = map("photos", &texts, &others.concat());
    let names = ["server (Node) server: TypeScript", "web (Node) web: TypeScript", "mobile (Code) mobile: Dart"];
    assert_eq!(said(&beside), names);

    // a service no package holds: an image is built in its folder
    let texts = [("src/cart/Dockerfile", "FROM dotnet\nCOPY . .\n"), ("src/mail/Dockerfile", "FROM python\nCOPY *.py .\n")];
    let services = map("demo", &texts, &[code(4, "cs", &["src/cart/src"]), code(3, "py", &["src/mail"])].concat());
    assert_eq!(said(&services), ["cart (Code) src/cart: C#", "mail (Code) src/mail: Python"]);
    assert_eq!(links(&services), ["image-cart Builds cart", "image-mail Builds mail"]);
}

/// A few scripts in a set of data are none; a repository of scripts is one.
#[test]
fn a_few_scripts_do_not_make_a_block() {
    let data = code(400, "parquet", &["data"]);
    assert!(map("data", &[], &[data, code(3, "py", &["check"])].concat()).blocks.is_empty());
    assert_eq!(said(&map("dotfiles", &[], &code(4, "sh", &["bin"]))), ["dotfiles (Code) .: Shell"]);
    assert_eq!(said(&map("thesis", &[("thesis.tex", "")], &code(5, "tex", &["chapters"]))), ["thesis (Code) .: TeX"]);
    // a script beside pages does not say what they are
    for script in ["check.py", "scripts/check.py"] {
        assert!(map("skill", &[("SKILL.md", ""), (script, "")], &code(12, "html", &["pages"])).blocks.is_empty());
    }
}

/// A library of a file or two is a block, however many files its tests read (array-to-xml); a few
/// scripts in a set of data are still none, in a folder of samples too.
#[test]
fn a_library_of_one_file_is_a_block() {
    let texts = [("composer.json", r#"{"name": "spatie/array-to-xml"}"#)];
    let files = ["src/ArrayToXml.php", "tests/ArrayToXmlTest.php", "README.md", "LICENSE.md"].map(String::from);
    let others = [files.to_vec(), code(60, "xml", &["tests/__snapshots__"])].concat();
    assert_eq!(said(&map("array-to-xml", &texts, &others)), ["array-to-xml (Code) .: PHP"]);
    let data = code(400, "csv", &["samples/data"]);
    assert!(said(&map("data", &[], &[data, code(2, "py", &["check"])].concat())).is_empty());
}

/// Code at the top of a repository goes with the folder its language fills: the block is the
/// repository's, not that folder's (TurboBench's turbobench.c beside EC/).
#[test]
fn the_code_at_the_top_is_the_repository() {
    let top = ["turbobench.c", "plugin.cc", "plugin.h", "makefile"].map(String::from);
    let others = [top.to_vec(), code(30, "c", &["EC/FPC"]), code(12, "rs", &["turbobench_/src"])].concat();
    let map = map("TurboBench", &[("turbobench_/Cargo.toml", "[package]\nname = \"bench\"\n")], &others);
    assert_eq!(said(&map), ["bench (Rust) turbobench_: Rust", "TurboBench (Code) .: C"]);
}

/// Nix is code: a repository of its packages is a block told by it (affinity-nix); what builds
/// another project with it (a flake, a shell, a top folder `nix`) is not that one's code.
#[test]
fn nix_is_code() {
    let texts = [("crates/runner/Cargo.toml", "[package]\nname = \"runner\"\n"), ("flake.nix", ""), ("overlay.nix", "")];
    let others = [code(26, "nix", &["packages"]), code(3, "nix", &["nix"]), code(3, "rs", &["crates/runner/src"])].concat();
    assert_eq!(said(&map("affinity-nix", &texts, &others)), ["runner (Rust) crates/runner: Rust", "affinity-nix (Code) .: Nix"]);
    let texts = [("Cargo.toml", "[package]\nname = \"tool\"\n"), ("flake.nix", ""), ("shell.nix", "")];
    let tool = map("tool", &texts, &[code(9, "rs", &["src"]), code(6, "nix", &["nix"])].concat());
    assert_eq!(said(&tool), ["tool (Rust) .: Rust"]);
    assert_eq!(tool.blocks[0].languages.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Rust", "TOML"]);
    // what builds a small package is not the code around it (khanelinix's templates)
    let texts = [("templates/go/go.mod", "module example.com/sample\n"), ("templates/go/default.nix", "")];
    let template = map("nixos", &texts, &["templates/go/cmd/main.go".to_string()]);
    assert_eq!(template.blocks.iter().find(|b| b.kind == Kind::Go).map(|b| b.roots.clone()), Some(vec!["templates/go".to_string()]));
}

/// What a tool writes in a folder named for it is not the code (aurral-pocket's nitrogen/generated:
/// C++ for its Kotlin and its Swift).
#[test]
fn generated_code_is_not_the_code() {
    let texts = [("package.json", r#"{"name": "player"}"#)];
    let generated = code(30, "cpp", &["nitrogen/generated/shared", "nitrogen/generated/android"]);
    let others = [generated, code(10, "ts", &["src"]), code(8, "kt", &["android/src/main/java/com/player"]), code(8, "swift", &["ios"])];
    let names = ["player (Node) .: TypeScript", "android (Code) android: Kotlin", "ios (Code) ios: Swift"];
    assert_eq!(said(&map("player", &texts, &others.concat())), names);
}

/// A language no manifest read here tells, that fills two folders: a block each, named after the
/// highest folder it fills (ruvio's C# client and its .NET integrations).
#[test]
fn a_language_in_two_folders_is_two_blocks() {
    let texts = [("Cargo.toml", "[package]\nname = \"ruvio\"\n")];
    let cs = code(20, "cs", &["clients/csharp/src", "integrations/dotnet/src"]);
    let others = [code(40, "rs", &["src"]), cs, code(20, "java", &["clients/java/src"])];
    let names = [
        "ruvio (Rust) .: Rust",
        "csharp (Code) clients/csharp: C#",
        "java (Code) clients/java: Java",
        "integrations (Code) integrations: C#",
    ];
    assert_eq!(said(&map("ruvio", &texts, &others.concat())), names);

    // but in the sources of another one's folder, it is part of that one (an Android client's Kotlin
    // beside its C++, botiverse/hands)
    let kotlin = code(8, "kt", &["clients/android/src/main/kotlin/app", "clients/desktop/src"]);
    let others = [code(50, "ts", &["src"]), code(30, "cpp", &["clients/android/src/main/cpp"]), kotlin.clone()];
    let names = ["hands (Node) .: TypeScript", "android (Code) clients/android: C++", "desktop (Code) clients/desktop: Kotlin"];
    assert_eq!(said(&map("hands", &[("package.json", r#"{"name": "hands"}"#)], &others.concat())), names);
    // the same when that one is the folder's own language, its block in its folder
    let others = [code(10, "ts", &["web"]), code(60, "cpp", &["clients/android/src/main/cpp"]), kotlin];
    let names = ["android (Code) clients/android: C++", "desktop (Code) clients/desktop: Kotlin"];
    assert_eq!(said(&map("hands", &[("web/package.json", r#"{"name": "web"}"#)], &others.concat()))[1..], names);
}

/// A package at the top that keeps only the folder its language fills keeps not the words of its
/// manifest: they are the repository's (jfa-go's package.json, "only used for grabbing scss build
/// dependencies", beside its Go server).
#[test]
fn a_package_kept_to_a_folder_is_not_described_by_the_top() {
    let texts = [
        ("go.mod", "module example.com/jfa-go\n"),
        ("package.json", r#"{"name": "jfa-go", "description": "Only used for grabbing scss build dependencies."}"#),
    ];
    let others = [code(30, "go", &["api"]), ["main.go", "config.go"].map(String::from).to_vec(), code(12, "ts", &["ts"])];
    let map = map("jfa-go", &texts, &others.concat());
    assert_eq!(said(&map), ["ts (Node) ts package.json: TypeScript", "jfa-go (Go) .: Go"]);
    assert!(map.blocks.iter().all(|b| b.description.is_none()), "{:?}", map.blocks);
}

/// A block of code is told by its language when that one makes half of it: not by the first of
/// several (AirCard's five files of Objective-C, beside as much Python and some Swift).
#[test]
fn a_block_is_told_by_the_language_that_makes_half_of_it() {
    let told = |others: &[String]| map("app", &[], others).blocks[0].language.clone();
    assert_eq!(told(&[code(9, "java", &["src"]), code(2, "kt", &["src"]), code(30, "md", &["notes"])].concat()).as_deref(), Some("Java"));
    assert_eq!(told(&[code(5, "m", &["Sources"]), code(3, "swift", &["Sources"]), code(5, "py", &["Sources"])].concat()), None);
    assert_eq!(told(&code(4, "sh", &["bin"])).as_deref(), Some("Shell"));
}

/// The root of a workspace is a block when it is an app too (umami's), with the packages it uses
/// beside it; a top-level package.json with the tools of all is none.
#[test]
fn the_app_at_the_top_of_a_workspace_is_a_block() {
    let app = r#"{"name": "umami", "workspaces": ["packages/*"], "dependencies": {"@umami/client": "1"}}"#;
    let client = ("packages/client/package.json", r#"{"name": "@umami/client"}"#);
    let image = ("Dockerfile", "FROM node\nCOPY package.json ./\nCOPY packages ./packages\nCOPY src ./src\n");
    let packages = code(6, "ts", &["packages/client/src"]);
    let with_app = map("umami", &[("package.json", app), client, image], &[code(20, "tsx", &["src/app"]), packages.clone()].concat());
    assert_eq!(said(&with_app), ["umami (Node) .: TypeScript", "@umami/client (Node) packages/client: TypeScript"]);
    assert_eq!(links(&with_app), ["image Builds umami", "umami Uses umami-client"], "its packages are copied for it");

    let without = map("umami", &[("package.json", app), client, image], &packages);
    assert_eq!(said(&without), ["@umami/client (Node) packages/client: TypeScript"]);
    assert_eq!(links(&without), ["image Builds umami-client"], "the packages of the folder it copies");
    let tools = ("package.json", r#"{"name": "umami", "devDependencies": {"prettier": "3"}}"#);
    assert_eq!(said(&map("umami", &[tools, client], &packages)), ["@umami/client (Node) packages/client: TypeScript"]);
}

/// An image is linked to what it copies the code of, not to what holds the configuration it
/// copies; a job runs for what its paths hold, and for the packages of a folder of them.
#[test]
fn a_path_is_whose_code_it_holds() {
    let workflow = |paths: &str| format!("on:\n  push:\n    paths: [{paths}]\njobs:\n  run:\n    runs-on: ubuntu-latest\n    steps: []\n");
    let (checks, docs, shell) = (workflow("'crates/**', src/**"), workflow("'website/**'"), workflow("'docker/**', Cargo.toml"));
    let texts = [
        ("Cargo.toml", "[package]\nname = \"app\"\n\n[dependencies]\ncore = { path = \"crates/core\" }\n"),
        ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
        ("src/main.rs", ""),
        ("crates/core/src/lib.rs", ""),
        ("website/index.html", ""),
        ("docker/grafana/dashboard.json", ""),
        ("docker/grafana/Dockerfile", "FROM grafana\nCOPY dashboard.json /etc/\n"),
        ("Dockerfile", "FROM rust\nCOPY Cargo.toml ./\nCOPY crates crates\nCOPY src src\n"),
        (".github/workflows/checks.yml", checks.as_str()),
        (".github/workflows/docs.yml", docs.as_str()),
        (".github/workflows/shell.yml", shell.as_str()),
    ];
    let map = map("app", &texts, &[]);
    assert_eq!(links(&map), ["app Uses core", "image Builds app"]);
    let jobs = |id: &str| map.blocks.iter().find(|b| b.id == id).unwrap().jobs.clone();
    assert_eq!(jobs("app"), ["checks/run", "shell/run"], "its code's and its manifest's, not its website's");
    assert_eq!(jobs("core"), ["checks/run"]);
    assert!(jobs("image-grafana").is_empty(), "no path names its Dockerfile");
}

/// An image built from above its Dockerfile's folder is the code's around it; one that copies a
/// little of it is none's.
#[test]
fn an_image_is_whose_code_fills_it() {
    let files = [code(20, "go", &["cmd", "internal"]), code(1, "js", &["docker"]), code(1, "ps1", &["samples/db"])].concat();
    let images = |texts: &[(&str, &str)]| {
        let texts = [&[("go.mod", "module example.com/shop\n")], texts].concat();
        links(&map("shop", &texts, &files))
    };
    let whole = [("docker/Dockerfile", "FROM golang\nCOPY . .\n"), (".devcontainer/Dockerfile", "FROM golang\nCOPY ./ /src\n")];
    assert_eq!(images(&whole), ["image-devcontainer Builds shop", "image-docker Builds shop"]);
    let named = [("pack/image/Dockerfile", "FROM golang\nCOPY go.mod ./\nCOPY . .\n")];
    assert_eq!(images(&named), ["image-image Builds shop"], "built from where what it names is");
    let some = [("pack/Dockerfile", "FROM golang\nCOPY cmd/*.go ./\n"), ("samples/db/Dockerfile", "FROM postgres\nCOPY . /init\n")];
    assert_eq!(images(&some), ["image-pack Builds shop"], "half of the code, and a sample of its own");
    let script =
        [("docker/Dockerfile", "FROM node\nCOPY docker/0.js /\n"), ("docker/web/Dockerfile", "FROM nginx\nCOPY nginx.conf /etc/\n")];
    assert!(images(&script).is_empty());

    // several packages and none at the top: those its build names, else which it builds is not told
    let packages = [("crates/api/Cargo.toml", "[package]\nname = \"api\"\n"), ("crates/cli/Cargo.toml", "[package]\nname = \"cli\"\n")];
    let files = code(8, "rs", &["crates/api/src", "crates/cli/src"]);
    let built = |run: &str| {
        let image = format!("FROM rust\nCOPY . .\nRUN {run}\n");
        links(&map("shop", &[&packages[..], &[("docker/Dockerfile", image.as_str())]].concat(), &files))
    };
    assert_eq!(built("cargo build --release -p api"), ["image-docker Builds api"]);
    assert!(built("cargo build --release --workspace").is_empty());
}

/// A package named as the repository keeps the name its manifest gives it, where its folder says
/// no more; a library's migrations, run on its users' code, are no database's.
#[test]
fn a_name_and_a_schema_are_what_they_say() {
    let texts = [("package.json", r#"{"workspaces": ["modules/*"]}"#), ("modules/store/package.json", r#"{"name": "@shop/store"}"#)];
    let migrations = code(3, "ts", &["modules/store/migrations/18_0_0"]);
    let store = map("store", &texts, &[code(12, "ts", &["modules/store/src"]), migrations].concat());
    assert_eq!(said(&store), ["@shop/store (Node) modules/store: TypeScript"]);
}

/// What the code tells takes no id a manifest or a service has: assay.toml names blocks by them.
#[test]
fn a_block_found_by_its_code_takes_no_others_id() {
    let compose = ("compose.yml", "services:\n  shop:\n    image: shop\n");
    let map = map("shop", &[compose], &code(12, "php", &["app", "config"]));
    let ids: Vec<(&str, Kind)> = map.blocks.iter().map(|b| (b.id.as_str(), b.kind)).collect();
    assert_eq!(ids, [("shop-code", Kind::Code), ("shop", Kind::Service)]);
}

/// The languages of a block: its own code's first, whatever its tests, its samples and the C it
/// compiles are written in.
#[test]
fn the_first_language_is_its_codes() {
    let linter = [("pyproject.toml", "[project]\nname = \"cpplint\"\n"), ("cpplint.py", ""), ("cli.py", "")];
    let map_of = |texts: &[(&str, &str)], others: &[String]| said(&map("repo", texts, others));
    assert_eq!(map_of(&linter, &code(30, "cc", &["samples"])), ["cpplint (Python) .: Python"]);
    let sys = [("lz4-sys/Cargo.toml", "[package]\nname = \"lz4-sys\"\n"), ("lz4-sys/src/lib.rs", "")];
    assert_eq!(map_of(&sys, &code(9, "c", &["lz4-sys/lib"])), ["lz4-sys (Rust) lz4-sys: Rust"]);
    // a suite of tests is made of them
    let e2e = [("e2e/package.json", r#"{"name": "e2e"}"#)];
    assert_eq!(map_of(&e2e, &code(3, "spec.js", &["e2e/tests"])), ["e2e (Node) e2e: JavaScript"]);
    // headers go with the sources beside them
    let engine = [code(8, "h", &["include"]), code(9, "cpp", &["src"]), code(2, "c", &["src/c"])].concat();
    let cpp = map("engine", &[], &engine);
    let languages: Vec<(&str, usize)> = cpp.blocks[0].languages.iter().map(|l| (l.name.as_str(), l.files)).collect();
    assert_eq!(languages, [("C++", 17), ("C", 2)]);
}

/// The Install card looks for the packages where the manifests are, whatever fills their folders.
#[test]
fn the_manifests_alone_are_mapped_for_the_packages() {
    let texts =
        [("package.json", r#"{"name": "tools"}"#), ("pyproject.toml", "[project]\nname = \"gitea\"\n"), ("go.mod", "module gitea\n")];
    let s = snapshot("gitea", &texts, &code(20, "go", &["models", "routers"]));
    let manifests = |m: &RepoMap| -> Vec<String> { m.blocks.iter().flat_map(|b| b.manifests.clone()).collect() };
    let map = forgust_assay::map_manifests(&s).unwrap();
    assert_eq!(said(&map).len(), 3);
    assert_eq!(manifests(&map), ["package.json", "pyproject.toml", "go.mod"]);
}

/// A forge keeps the maps it made, and makes them again when the engine's number goes up
/// ([`forgust_assay::ENGINE`]): when this one changes, the number goes up with it.
#[test]
fn another_map_needs_another_engine() {
    let texts = [
        ("go.mod", "module example.com/shop\n"),
        ("package.json", r#"{"name": "shop", "dependencies": {"vue": "3", "@shop/kit": "1"}}"#),
        ("packages/kit/package.json", r#"{"name": "@shop/kit"}"#),
        ("pyproject.toml", "[project]\nname = \"shop\"\n"),
        ("tools/lint.py", ""),
        ("worker/Cargo.toml", "[package]\nname = \"worker\"\n\n[dependencies]\nqueue = { path = \"../queue\" }\n"),
        ("queue/Cargo.toml", "[package]\nname = \"queue\"\n"),
        ("Dockerfile", "FROM golang\nCOPY . .\n"),
        ("worker/Dockerfile", "FROM rust\nCOPY worker worker\nCOPY queue queue\n"),
        ("compose.yml", "services:\n  web:\n    build: .\n    depends_on: [db]\n  db:\n    image: postgres:18\n"),
        ("e2e/compose.yml", "services:\n  browser:\n    image: chrome\n"),
        ("deploy/chart/Chart.yaml", "name: shop\n"),
        ("deploy/chart/values.yaml", "image: registry.example.com/shop/worker:1\n"),
        ("docs/index.md", ""),
    ];
    let others = [
        code(20, "go", &["server", "server/cart"]),
        code(9, "ts", &["web_src/js", "packages/kit/src"]),
        code(6, "rs", &["worker/src", "queue/src", "worker/tests"]),
        code(8, "dart", &["mobile/lib"]),
        code(3, "sql", &["migrations"]),
    ];
    let map = map("shop", &texts, &others.concat());
    let blocks = map.blocks.iter().map(|b| format!("{} {:?} {}", b.id, b.kind, b.roots.join(" ")));
    let told: Vec<String> = [format!("engine {}", forgust_assay::ENGINE)].into_iter().chain(blocks).chain(links(&map)).collect();
    let made = [
        "engine 2",
        "queue Rust queue",
        "worker Rust worker",
        "shop Node web_src package.json",
        "shop-kit Node packages/kit",
        "shop-go Go .",
        "mobile Code mobile",
        "migrations Migrations migrations",
        "image Docker Dockerfile",
        "image-worker Docker worker/Dockerfile",
        "db Service ",
        "web Service ",
        "shop-helm Helm deploy/chart",
        "docs Docs docs",
        "image Builds shop-go",
        "image-worker Builds queue",
        "image-worker Builds worker",
        "shop Uses shop-kit",
        "shop-helm Runs image-worker",
        "web DependsOn db",
        "web Runs image",
        "worker Uses queue",
    ];
    assert_eq!(told, made, "raise ENGINE with what changes here");
}
