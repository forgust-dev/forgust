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

/// The texts as `map` takes them.
fn texts<'a>(owned: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    owned.iter().map(|(p, t)| (*p, t.as_str())).collect()
}

/// Maven's modules (Apache OpenMeetings): each pom.xml's folder is a block named after its artifact,
/// the parent that gathers them none; a module needs another, not the kit of its tests.
#[test]
fn maven_modules_are_blocks() {
    let pom =
        |artifact: &str, deps: &str| format!("<project><artifactId>{artifact}</artifactId><dependencies>{deps}</dependencies></project>");
    let dep = |a: &str, scope: &str| format!("<dependency><groupId>org.shop</groupId><artifactId>{a}</artifactId>{scope}</dependency>");
    let owned = [
        (
            "pom.xml",
            "<?xml version=\"1.0\"?>\n<project><artifactId>shop-parent</artifactId><packaging>pom</packaging>\
             <modules><module>shop-db</module><module>shop-web</module></modules></project>"
                .to_string(),
        ),
        ("shop-db/pom.xml", pom("shop-db", "")),
        ("shop-web/pom.xml", pom("shop-web", &[dep("shop-db", ""), dep("shop-testkit", "<scope>test</scope>")].concat())),
        ("shop-testkit/pom.xml", pom("shop-testkit", "")),
        ("frontend/package.json", r#"{"name": "shop-frontend"}"#.to_string()),
    ];
    let others = [
        code(30, "java", &["shop-db/src/main/java/org/shop/db", "shop-web/src/main/java/org/shop/web"]),
        code(10, "java", &["shop-web/src/test/java/org/shop/web"]),
        code(6, "java", &["shop-testkit/src/main/java/org/shop/kit"]),
        code(12, "ts", &["frontend/src"]),
    ];
    let map = map("shop", &texts(&owned), &others.concat());
    assert_eq!(
        said(&map),
        [
            "shop-frontend (Node) frontend: TypeScript",
            "shop-db (Code) shop-db: Java",
            "shop-testkit (Code) shop-testkit: Java",
            "shop-web (Code) shop-web: Java",
        ]
    );
    assert_eq!(links(&map), ["shop-web Uses shop-db"]);
}

/// .NET's projects (a chapter of a book's samples): each project file's folder is a block named as
/// the file, which names those it references.
#[test]
fn dotnet_projects_are_blocks() {
    let owned = [
        ("Chapter-1/Src/Fitnet.slnx", String::new()),
        (
            "Chapter-1/Src/Fitnet/Fitnet.csproj",
            r#"<Project Sdk="Microsoft.NET.Sdk.Web"><ItemGroup><ProjectReference Include="..\Fitnet.Common\Fitnet.Common.csproj" /></ItemGroup></Project>"#
                .to_string(),
        ),
        (
            "Chapter-1/Src/Fitnet.Common/Fitnet.Common.csproj",
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><Description>What the modules share</Description></PropertyGroup></Project>"
                .to_string(),
        ),
        (
            "Chapter-1/Src/Fitnet.Tests/Fitnet.Tests.csproj",
            r#"<Project><ItemGroup><ProjectReference Include="../Fitnet/Fitnet.csproj" /></ItemGroup></Project>"#.to_string(),
        ),
        ("Chapter-1/Src/Fitnet/Dockerfile", "FROM mcr.microsoft.com/dotnet/aspnet:9.0\nCOPY . .\n".to_string()),
    ];
    let others = code(12, "cs", &["Chapter-1/Src/Fitnet/Contracts", "Chapter-1/Src/Fitnet.Common/Events", "Chapter-1/Src/Fitnet.Tests"]);
    let map = map("evolutionary-architecture", &texts(&owned), &others);
    assert_eq!(
        said(&map),
        [
            "Fitnet (Code) Chapter-1/Src/Fitnet: C#",
            "Fitnet.Common (Code) Chapter-1/Src/Fitnet.Common: C#",
            "Fitnet.Tests (Code) Chapter-1/Src/Fitnet.Tests: C#",
        ]
    );
    let common = map.blocks.iter().find(|b| b.id == "fitnet-common").unwrap();
    assert_eq!(common.description.as_deref(), Some("What the modules share"));
    let uses: Vec<String> = links(&map).into_iter().filter(|l| l.contains(" Uses ")).collect();
    assert_eq!(uses, ["fitnet Uses fitnet-common", "fitnet-tests Uses fitnet"]);
}

/// C++ (Snow Shot, PDBRipper): a CMakeLists.txt that adds a target, a vcpkg manifest, a qmake
/// project are blocks, named by the port first; the one that only adds folders is none, nor the
/// library copied in `external/`, nor a vcpkg port's own. Qt's translations are no TypeScript.
#[test]
fn cpp_projects_are_blocks() {
    let owned = [
        (
            "CMakeLists.txt",
            "cmake_minimum_required(VERSION 3.20)\nproject(snow)\nadd_subdirectory(snow_image)\nadd_subdirectory(app)\n".to_string(),
        ),
        ("snow_image/CMakeLists.txt", "project(snow_image)\nadd_library(snow_image STATIC src/a.cpp)\n".to_string()),
        ("snow_image/vcpkg.json", r#"{"name": "snow-image", "description": ["Images,", "fast"], "dependencies": ["zlib"]}"#.to_string()),
        ("app/CMakeLists.txt", "add_executable(snow main.cpp)\ntarget_link_libraries(snow PRIVATE snow_image)\n".to_string()),
        ("app/vcpkg.json", r#"{"name": "snow-app", "dependencies": ["snow-image", {"name": "fmt"}]}"#.to_string()),
        ("external/zlib/CMakeLists.txt", "project(zlib C)\nadd_library(zlib zlib.c)\n".to_string()),
        ("ports/snow-image/vcpkg.json", r#"{"name": "snow-image"}"#.to_string()),
        ("ports/snow-image/portfile.cmake", String::new()),
        ("gui/gui.pro", "TEMPLATE = app\nTARGET = SnowGui\nQT += widgets\nSOURCES += main.cpp \\\n    window.cpp\n".to_string()),
        ("gui/translation/snowgui_de.ts", String::new()),
        ("gui/translation/snowgui_zh_CN.ts", String::new()),
        ("gui/i18n.ts", String::new()),
    ];
    let others =
        [code(20, "cpp", &["snow_image/src"]), code(10, "cpp", &["app"]), code(8, "cpp", &["gui"]), code(12, "c", &["external/zlib"])];
    let map = map("snow-shot", &texts(&owned), &others.concat());
    assert_eq!(said(&map), ["snow-app (Code) app: C++", "SnowGui (Code) gui: C++", "snow-image (Code) snow_image: C++"]);
    let image = map.blocks.iter().find(|b| b.id == "snow-image").unwrap();
    assert_eq!(image.description.as_deref(), Some("Images, fast"));
    assert_eq!(links(&map), ["snow-app Uses snow-image"]);
    let gui = map.blocks.iter().find(|b| b.id == "snowgui").unwrap();
    let languages: Vec<(&str, usize)> = gui.languages.iter().map(|l| (l.name.as_str(), l.files)).collect();
    assert_eq!(languages, [("C++", 8), ("TypeScript", 1)], "only `i18n.ts` may be TypeScript");
}

/// A block is told by what it is written in, though the language is a rare one: Pkl's templates of
/// Kubernetes (pkl-k8s), not the few Kotlin files that generate them, but no pickle of Python's
/// (`.pkl` too); PostScript kept as the source of `.ps` files (BWIPP), not its C library. Nextcloud's
/// translations (`l10n/`) are no JavaScript.
#[test]
fn a_block_is_told_by_what_it_is_written_in() {
    let first = |map: &RepoMap, root: &str| {
        let b = map.blocks.iter().find(|b| b.roots.iter().any(|r| r == root)).unwrap_or_else(|| panic!("{:?}", said(map)));
        b.languages.first().map(|l| l.name.clone())
    };
    let pkl = [
        ("settings.gradle.kts", "rootProject.name = \"pkl-k8s\"\n".to_string()),
        ("build.gradle.kts", String::new()),
        ("templates/PklProject", String::new()),
    ];
    let others = [code(3, "kt", &["generator/src/main/kotlin"]), code(40, "pkl", &["templates/apps", "templates/core"])];
    let k8s = map("pkl-k8s", &texts(&pkl), &others.concat());
    assert_eq!(first(&k8s, ".").as_deref(), Some("Pkl"), "{:?}", said(&k8s));
    // without Pkl's project, a `.pkl` file is a pickle of Python's
    let model = map("model", &[], &[code(8, "py", &["train"]), code(20, "pkl", &["weights"])].concat());
    assert!(!model.blocks.iter().flat_map(|b| &b.languages).any(|l| l.name == "Pkl"), "{:?}", said(&model));

    let others = [code(30, "ps.src", &["src"]), code(4, "c", &["libs/c"]), code(2, "h", &["libs/c"]), vec!["Makefile".into()]];
    let bwipp = map("postscriptbarcode", &[], &others.concat());
    assert_eq!(first(&bwipp, ".").as_deref(), Some("PostScript"), "{:?}", said(&bwipp));

    let app = [("package.json", r#"{"name": "fulltextsearch", "scripts": {"build": "webpack"}}"#.to_string())];
    let mut others = [code(30, "php", &["lib/Service", "lib/Command"]), code(2, "js", &["src"])].concat();
    for l in ["de", "pt_BR", "zh_HK", "es_419", "sr@latin", "ast", "zh-Hant"] {
        others.extend([format!("l10n/{l}.js"), format!("l10n/{l}.json")]);
    }
    others.extend(["l10n/api.js".to_string(), "l10n/fr.ts".to_string()]);
    let nextcloud = map("fulltextsearch", &texts(&app), &others);
    let counted =
        |name: &str| -> usize { nextcloud.blocks.iter().flat_map(|b| &b.languages).filter(|l| l.name == name).map(|l| l.files).sum() };
    assert_eq!(counted("JavaScript"), 2, "src/'s two: {:?}", said(&nextcloud));
    assert_eq!(counted("TypeScript"), 0, "{:?}", said(&nextcloud));
    // with no script of its own left, the package is the PHP app's, as its build is
    assert_eq!(said(&nextcloud), ["fulltextsearch (Code) .: PHP"]);
}

/// A repository whose only code is its scripts (a list of links, Awesome-REA): they are its code, a
/// block, beside the packages of its tests. With code of its own, or what else tells what it is (the
/// guides of llm-d, which deploy code kept elsewhere), they are beside it; a demo never is the code.
#[test]
fn the_scripts_are_the_code_of_a_repository_that_has_no_other() {
    let lint = [
        ("tests/awesome-lint/package.json", r#"{"name": "list-lint", "devDependencies": {"awesome-lint": "1"}}"#.to_string()),
        ("tests/browser/package.json", r#"{"name": "list-smoke", "devDependencies": {"puppeteer-core": "1"}}"#.to_string()),
    ];
    let mut others = [code(30, "py", &["scripts"]), code(4, "js", &["site"]), code(40, "md", &["data"])].concat();
    others.extend(["tests/awesome-lint/lint.js".to_string(), "tests/browser/smoke.js".to_string(), "README.md".to_string()]);
    let list = map("awesome-list", &texts(&lint), &others);
    let scripts = list.blocks.iter().find(|b| b.roots == ["scripts"]).unwrap_or_else(|| panic!("{:?}", said(&list)));
    assert_eq!((scripts.kind, scripts.language.as_deref()), (Kind::Code, Some("Python")), "{:?}", said(&list));

    others.extend(code(12, "go", &["cmd/list"]));
    let tool = map("awesome-list", &texts(&lint), &others);
    assert!(!tool.blocks.iter().any(|b| b.roots == ["scripts"]), "{:?}", said(&tool));

    let guides = [
        ("guides/serve/kustomization.yaml", "resources:\n  - serve.yaml\n"),
        ("guides/serve/serve.yaml", "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: serve\n"),
    ];
    let deployed = map("llm-d", &guides, &code(11, "py", &["scripts"]));
    assert!(deployed.blocks.iter().any(|b| b.kind == Kind::Kubernetes), "{:?}", deployed.blocks);
    assert_eq!(said(&deployed), Vec::<String>::new());

    let package = [("package.json", r#"{"name": "skills", "scripts": {"lint": "markdownlint ."}}"#)];
    let skills = map("skills", &package, &[code(11, "py", &["scripts"]), code(20, "md", &["skills"])].concat());
    assert_eq!(said(&skills), ["skills (Node) .: Markdown"]);
    // its scripts alone: the repository is made of them
    let skill = map("humanizer", &[("SKILL.md", "")], &code(12, "py", &["scripts"]));
    assert_eq!(said(&skill), ["humanizer (Code) .: Python"]);

    let demo = map("styles", &[], &[code(30, "js", &["demo"]), code(20, "css", &["src"])].concat());
    assert!(!demo.blocks.iter().any(|b| b.roots == ["demo"]), "{:?}", said(&demo));
}

/// Gradle (an Android client): the projects its settings include are blocks, the root none; a
/// project names those it uses, and what builds the build is none.
#[test]
fn gradle_projects_are_blocks() {
    let owned = [
        (
            "settings.gradle.kts",
            "rootProject.name = \"client\"\ninclude(\":app\", \":core\")\n// include(\":old\")\nincludeBuild(\"plugins\")\n".to_string(),
        ),
        ("build.gradle.kts", "plugins { id(\"com.android.application\") apply false }\n".to_string()),
        ("app/build.gradle.kts", "dependencies {\n    implementation(project(\":core\"))\n}\n".to_string()),
        ("core/build.gradle", "dependencies {\n  // implementation project(':old')\n}\n".to_string()),
        ("buildSrc/build.gradle.kts", String::new()),
    ];
    let others = [
        code(30, "kt", &["app/src/main/kotlin/client"]),
        code(15, "java", &["core/src/main/java/client/core"]),
        code(5, "kt", &["buildSrc/src"]),
    ];
    let map = map("client", &texts(&owned), &others.concat());
    assert_eq!(said(&map), ["app (Code) app: Kotlin", "core (Code) core: Java"]);
    assert_eq!(links(&map), ["app Uses core"]);
}

/// A name a build file gives that tells nothing (`project(src)`) is no name; of several project files
/// in a folder, the one named as it names it, none else; a C++ platform with its own build beside
/// the setup.py of its client is C++ (ReAgent's serving).
#[test]
fn build_names_that_tell_nothing_are_none() {
    let owned = [
        ("native/src/CMakeLists.txt", "project(src LANGUAGES C CXX)\nadd_executable(src main.cpp)\n".to_string()),
        ("PoissonRecon.vcxproj", "<Project />".to_string()),
        ("AdaptiveTreeVisualization.vcxproj", "<Project />".to_string()),
        ("tools/Viewer.vcxproj", "<Project />".to_string()),
        ("tools/Trimmer.vcxproj", "<Project />".to_string()),
        ("serving/setup.py", String::new()),
        ("serving/CMakeLists.txt", "project (ServingPlatform VERSION 0.0.1)\nadd_executable(\n  server\n  cli/Main.cpp\n)\n".to_string()),
    ];
    let others = [
        code(9, "cpp", &["native/src", "tools"]),
        (0..9).map(|i| format!("f{i}.cpp")).collect(),
        code(30, "cpp", &["serving/reagent/serving/core"]),
        code(7, "py", &["serving/client"]),
    ];
    let map = map("PoissonRecon", &texts(&owned), &others.concat());
    assert_eq!(
        said(&map),
        [
            "serving (Python) serving/client serving/setup.py: Python",
            "PoissonRecon (Code) .: C++",
            "native (Code) native/src: C++",
            "ServingPlatform (Code) serving: C++",
            "tools (Code) tools: C++",
        ]
    );
}

/// A Flutter app's platform folders are its shell: what builds them is no part of their own.
#[test]
fn an_apps_platform_folders_are_no_parts() {
    let owned = [
        ("pubspec.yaml", "name: tv\n"),
        ("windows/CMakeLists.txt", "project(tv LANGUAGES CXX)\nadd_subdirectory(runner)\n"),
        ("windows/runner/CMakeLists.txt", "project(runner LANGUAGES CXX)\nadd_executable(${BINARY_NAME} WIN32 main.cpp)\n"),
        ("android/app/build.gradle", "plugins { id 'com.android.application' }\n"),
    ];
    let others = [code(40, "dart", &["lib"]), code(2, "cpp", &["windows/runner"]), code(1, "kt", &["android/app/src/main/kotlin"])];
    assert!(!said(&map("tv", &owned, &others.concat())).iter().any(|b| b.contains("runner") || b.contains("app (")));
}

/// Examples of their own name their modules alike: each uses the one beside it.
#[test]
fn a_name_several_modules_have_is_the_nearest_ones() {
    let cdk = "<project><artifactId>cdk</artifactId><dependencies><dependency><artifactId>lambda</artifactId></dependency></dependencies></project>";
    let lambda = "<project><artifactId>lambda</artifactId></project>";
    let texts = [("a/cdk/pom.xml", cdk), ("a/lambda/pom.xml", lambda), ("b/cdk/pom.xml", cdk), ("b/lambda/pom.xml", lambda)];
    let map = map("examples", &texts, &code(6, "java", &["a/cdk/src", "a/lambda/src", "b/cdk/src", "b/lambda/src"]));
    let root = |id: &str| map.blocks.iter().find(|b| b.id == id).map_or("?".to_string(), |b| b.roots.join(" "));
    let arrows: Vec<String> = map.links.iter().map(|l| format!("{} -> {}", root(&l.from), root(&l.to))).collect();
    assert_eq!(arrows, ["a/cdk -> a/lambda", "b/cdk -> b/lambda"]);
}

/// A qmake file that only gathers others names nothing: the top keeps the repository's name.
#[test]
fn a_qmake_file_that_gathers_names_nothing() {
    let texts = [
        ("ripper_source.pro", "TEMPLATE = subdirs\nSUBDIRS += gui\n"),
        ("gui/gui.pro", "TEMPLATE = app\nTARGET = ripperg\nSOURCES += main.cpp\n"),
    ];
    let others = [(0..6).map(|i| format!("f{i}.cpp")).collect(), code(6, "cpp", &["gui"])];
    assert_eq!(said(&map("ripper", &texts, &others.concat())), ["ripper (Code) .: C++", "ripperg (Code) gui: C++"]);
}

/// The few scripts beside the libraries a folder gathers are no block (Azure's `sdk/storage`).
#[test]
fn a_few_files_beside_gathered_projects_are_no_block() {
    let texts = [
        ("sdk/storage/CMakeLists.txt", "add_subdirectory(blobs)\n"),
        ("sdk/storage/blobs/CMakeLists.txt", "project(blobs)\nadd_library(blobs a.cpp)\n"),
    ];
    let others = [code(6, "cpp", &["sdk/storage/blobs/src"]), vec!["sdk/storage/test-resources.ps1".to_string()]];
    assert_eq!(said(&map("sdk", &texts, &others.concat())), ["blobs (Code) sdk/storage/blobs: C++"]);
}

/// A CMake project named through a variable is named so (SKPokerEval's `project(${PROJECT_NAME})`),
/// not after its first target, the one its tests run; a release of somebody's library copied in
/// whole (`lib/gtest-1.7.0`) is no project of the repository.
#[test]
fn a_cmake_project_is_named_as_its_project_says() {
    let texts = [
        (
            "CMakeLists.txt",
            "set(PROJECT_NAME SKPokerEval)\nproject(${PROJECT_NAME})\nadd_subdirectory(src)\nenable_testing()\n\
             add_subdirectory(lib/gtest-1.7.0)\nadd_executable(eval_tests tests/a.cpp)\nadd_test(NAME GTests COMMAND eval_tests)\n",
        ),
        ("lib/gtest-1.7.0/CMakeLists.txt", "project(gtest CXX C)\nadd_library(gtest src/gtest-all.cc)\n"),
    ];
    let others = [code(9, "h", &["src"]), code(3, "cpp", &["tests"]), code(30, "cc", &["lib/gtest-1.7.0/src"])];
    assert_eq!(said(&map("poker", &texts, &others.concat())), ["SKPokerEval (Code) .: C++"]);
}

/// A Java module named for the version it is for (Paimon's `paimon-flink-1.17`) is the repository's
/// own: only C and C++ copy a release in whole.
#[test]
fn a_module_for_a_version_is_ours() {
    let texts = [
        ("settings.gradle", "include ':paimon-flink-1.17', ':paimon-flink-1.18'\n"),
        ("paimon-flink-1.17/build.gradle", ""),
        ("paimon-flink-1.18/build.gradle", ""),
    ];
    let others = code(6, "java", &["paimon-flink-1.17/src", "paimon-flink-1.18/src"]);
    assert_eq!(
        said(&map("paimon", &texts, &others)),
        ["paimon-flink-1.17 (Code) paimon-flink-1.17: Java", "paimon-flink-1.18 (Code) paimon-flink-1.18: Java"]
    );
}

/// A library of headers only (redex's sparta) is in the language of the repository's sources: C++
/// beside C++, C beside C. The headers of a Rust crate's C interface stay C.
#[test]
fn headers_alone_are_in_the_repositorys_language() {
    let texts = [
        ("CMakeLists.txt", "project(Redex CXX)\nadd_executable(redex main.cpp)\nadd_subdirectory(sparta)\n"),
        ("sparta/CMakeLists.txt", "project(\"sparta\")\nadd_library(sparta INTERFACE)\n"),
        ("capture/Cargo.toml", "[package]\nname = \"capture\"\n"),
    ];
    let others = [
        code(20, "cpp", &["service", "libredex"]),
        code(12, "h", &["sparta/include/sparta"]),
        code(1, "rs", &["capture/src"]),
        code(2, "h", &["capture/include"]),
    ];
    let redex = map("redex", &texts, &others.concat());
    assert_eq!(said(&redex), ["capture (Rust) capture: Rust", "Redex (Code) .: C++", "sparta (Code) sparta: C++"]);
    let capture = redex.blocks.iter().find(|b| b.name == "capture").unwrap();
    let languages: Vec<(&str, usize)> = capture.languages.iter().map(|l| (l.name.as_str(), l.files)).collect();
    assert_eq!(languages[..2], [("Rust", 1), ("C", 2)]);
    let texts = [
        ("CMakeLists.txt", "project(tiny C)\nadd_executable(tiny main.c)\nadd_subdirectory(hdr)\n"),
        ("hdr/CMakeLists.txt", "project(hdr)\nadd_library(hdr INTERFACE)\n"),
    ];
    let others = [code(20, "c", &["src"]), code(12, "h", &["hdr/include"])];
    assert_eq!(said(&map("tiny", &texts, &others.concat())), ["tiny (Code) .: C", "hdr (Code) hdr: C"]);
}

/// The checks a compiler runs on a module's code (an Error Prone plugin: NullAway) are none of its
/// needs; a processor that writes code for it (nomulus's) is one, and so is a checker's code it calls.
#[test]
fn a_check_the_compiler_runs_is_no_need() {
    let texts = [
        ("settings.gradle", "include ':nullaway', ':plugin', ':processor', ':core'\n"),
        ("nullaway/build.gradle", "dependencies {\n    compileOnly libs.error.prone.check.api\n}\n"),
        (
            "plugin/build.gradle",
            "dependencies {\n    annotationProcessor project(\":nullaway\")\n    implementation project(\":core\")\n}\n",
        ),
        ("processor/build.gradle", "dependencies {\n    implementation deps['com.squareup:javapoet']\n}\n"),
        (
            "core/build.gradle.kts",
            "dependencies {\n    annotationProcessor(project(\":processor\"))\n    kapt(project(\":nullaway\"))\n    compileOnly(project(\":nullaway\"))\n}\n",
        ),
    ];
    let map = map("checks", &texts, &code(6, "java", &["nullaway/src", "plugin/src", "processor/src", "core/src"]));
    assert_eq!(links(&map), ["core Uses nullaway", "core Uses processor", "plugin Uses core"]);
}

/// A module named setup.py in a package (pdm's `models`) is no manifest.
#[test]
fn a_module_named_setup_is_no_package() {
    let texts = [
        ("pyproject.toml", "[project]\nname = \"pdm\"\n"),
        ("src/pdm/__init__.py", ""),
        ("src/pdm/models/__init__.py", ""),
        ("src/pdm/models/setup.py", ""),
    ];
    let map = map("pdm", &texts, &code(20, "py", &["src/pdm/cli", "src/pdm/models"]));
    assert_eq!(said(&map), ["pdm (Python) .: Python"]);
}

/// A repository of VBScript and batch files (a repack's build): they are what it is made of.
#[test]
fn scripts_alone_make_a_block() {
    let others = [code(8, "vbs", &["build_tools"]), code(4, "cmd", &["build_tools"]), vec!["README.md".to_string(), "LICENSE".to_string()]];
    let map = map("vcredist", &[], &others.concat());
    assert_eq!(said(&map), ["vcredist (Code) .: VBScript"]);
    assert_eq!(map.blocks[0].language.as_deref(), Some("VBScript"));
}

/// A manifest with nothing of its language around it but itself is no part: a recipe's setup.py
/// among the recipes of a thousand packages (arch4edu), the projects of Visual C++ in the folders
/// of the scripts that build the sources of another one (Chromium-Gost). A crate of tests and a
/// package of styles are parts still.
#[test]
fn a_manifest_alone_is_no_part() {
    let texts = [("x86_64/python-theme/setup.py", "from setuptools import setup\nsetup(name='theme')\n")];
    let recipes = (0..40).flat_map(|i| [format!("x86_64/pkg{i}/PKGBUILD"), format!("any/lib{i}/PKGBUILD")]);
    let others: Vec<String> = recipes.chain(["x86_64/python-theme/PKGBUILD", "x86_64/python-theme/Makefile"].map(String::from)).collect();
    assert_eq!(said(&map("arch4edu", &texts, &others)), Vec::<String>::new());

    let project = r#"<Project><ItemGroup><ClCompile Include="..\src\gostssl.cpp" /></ItemGroup></Project>"#;
    let texts = [("build_windows/gostssl.vcxproj", project), ("build_linux/gostssl.vcxproj", project)];
    let others = [
        code(13, "bat", &["build_windows"]),
        code(7, "sh", &["build_linux"]),
        code(45, "patch", &["extra"]),
        vec!["src/gostssl.cpp".to_string()],
    ];
    assert_eq!(said(&map("Chromium-Gost", &texts, &others.concat())), Vec::<String>::new());

    let texts = [
        ("Cargo.toml", "[package]\nname = \"shop\"\n"),
        ("e2e/Cargo.toml", "[package]\nname = \"e2e\"\n"),
        ("theme/package.json", r#"{"name": "@shop/theme"}"#),
    ];
    let others = [code(20, "rs", &["src"]), code(6, "rs", &["e2e/tests"]), code(8, "scss", &["theme/scss"])];
    assert_eq!(
        said(&map("shop", &texts, &others.concat())),
        ["shop (Rust) .: Rust", "e2e (Rust) e2e: Rust", "@shop/theme (Node) theme: SCSS"]
    );

    // a module of Java's whose code its build writes (from protobuf), and one of .NET's that
    // compiles another folder's sources (MvvmCross's platforms): parts still
    let texts = [
        ("pom.xml", "<project><artifactId>shop</artifactId><packaging>pom</packaging><modules><module>api</module></modules></project>"),
        ("api/pom.xml", "<project><artifactId>shop-api</artifactId></project>"),
        ("Wpf/Shop.Wpf.csproj", r#"<Project><ItemGroup><Compile Include="..\Shop\Platforms\Wpf\**\*.cs" /></ItemGroup></Project>"#),
        ("Shop/Shop.csproj", "<Project></Project>"),
    ];
    let others = [code(12, "proto", &["api/src/main/proto"]), code(30, "cs", &["Shop", "Shop/Platforms/Wpf"])];
    let names: Vec<String> = map("shop", &texts, &others.concat()).blocks.iter().map(|b| b.name.clone()).collect();
    assert!(names.contains(&"shop-api".to_string()) && names.contains(&"Shop.Wpf".to_string()), "{names:?}");
}

/// Headers beside the sources of CUDA alone are CUDA's: tsne-cuda's kernels are no C. Beside
/// those of C++ too, they are C++'s.
#[test]
fn headers_beside_cuda_are_its() {
    let texts = [("CMakeLists.txt", "project(tsnecuda LANGUAGES CXX CUDA)\nadd_library(tsnecuda src/kernels/f0.cu)\n")];
    let others = [code(18, "cu", &["src/kernels"]), code(24, "h", &["src/include"]), code(2, "cuh", &["src/util"])];
    let tsne = map("tsne-cuda", &texts, &others.concat());
    assert_eq!(said(&tsne), ["tsnecuda (Code) .: Cuda"]);
    assert_eq!(tsne.blocks[0].language.as_deref(), Some("Cuda"));
    let others = [code(18, "cu", &["src/kernels"]), code(10, "cpp", &["src"]), code(24, "h", &["src/include"])];
    let deploy = map("deploy", &texts, &others.concat());
    let languages: Vec<(&str, usize)> = deploy.blocks[0].languages.iter().map(|l| (l.name.as_str(), l.files)).collect();
    assert_eq!(languages, [("C++", 34), ("Cuda", 18)]);
}

/// What a generator writes for the project to say what it is (uv's "Add your description here")
/// says nothing of it.
#[test]
fn a_templates_description_is_none() {
    let texts =
        [("pyproject.toml", "[project]\nname = \"tools\"\ndescription = \"Add your description here\"\n"), ("tools/__init__.py", "")];
    let map = map("tools", &texts, &code(6, "py", &["tools"]));
    assert_eq!(said(&map), ["tools (Python) .: Python"]);
    assert_eq!(map.blocks[0].description, None);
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
        ("api/pom.xml", "<project><artifactId>shop-api</artifactId></project>"),
    ];
    let others = [
        code(20, "go", &["server", "server/cart"]),
        code(6, "java", &["api/src/main/java/shop"]),
        code(9, "ts", &["web_src/js", "packages/kit/src"]),
        code(6, "rs", &["worker/src", "queue/src", "worker/tests"]),
        code(8, "dart", &["mobile/lib"]),
        code(3, "sql", &["migrations"]),
    ];
    let map = map("shop", &texts, &others.concat());
    let blocks = map.blocks.iter().map(|b| format!("{} {:?} {}", b.id, b.kind, b.roots.join(" ")));
    let told: Vec<String> = [format!("engine {}", forgust_assay::ENGINE)].into_iter().chain(blocks).chain(links(&map)).collect();
    let made = [
        "engine 5",
        "queue Rust queue",
        "worker Rust worker",
        "shop Node web_src package.json",
        "shop-kit Node packages/kit",
        "shop-go Go .",
        "mobile Code mobile",
        "shop-api Code api",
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
