//! The build files of the languages no package manifest above tells: Maven's and Gradle's (Java,
//! Kotlin, Scala), .NET's projects (C#, F#, Visual Basic), CMake's, qmake's, vcpkg's and Visual
//! C++'s (C, C++). A folder with one is a project: a block of code, named as its build file names
//! it, which keeps the folders its language fills ([`super::code`]). One that only gathers others
//! (a Maven parent, the root of a Gradle build, qmake's `subdirs`, a CMakeLists.txt that only adds
//! folders) is a block only when code of its own is there. A project in others' code
//! (`third_party/`, `external/`…, a release of C or C++ copied in whole: `lib/gtest-1.7.0/`) or in
//! what builds the build (Gradle's `buildSrc/`) is none.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use quick_xml::events::{BytesStart, Event};
use regex::Regex;
use serde_json::Value;

use super::{Ctx, Draft, PLAIN_NAMES, To, described, dir_of, file_name, join};
use crate::model::{Certainty, Kind, LinkKind, above};

/// The families of languages these build ([`crate::lang::family`]).
const JAVA: &str = "Java";
const DOTNET: &str = "C#";
const NATIVE: &str = "C++";

/// Folders of others' code, and of what builds the build: a project there is not one of the
/// repository's. Its code is then told by its language, as in a folder with no build file.
#[rustfmt::skip]
const NOT_OURS: &[&str] = &[
    "thirdparty", "third-party", "third_party", "3rdparty", "3rd-party", "3rd_party", "external", "externals", "extern", "ext",
    "deps", "dependencies", "vendor", "vendored", "tpls", "tpl", "contrib", "pods", "carthage", "buildsrc", "build-logic",
];

/// The folders of an app's platforms, that its framework makes: a project there is the app's
/// shell (Flutter's `windows/runner`, React Native's `android/app`), not a part of its own.
const PLATFORMS: &[&str] = &["android", "ios", "linux", "macos", "windows", "web"];

/// Whether this file is a build file read here.
pub(super) fn reads(path: &str) -> bool {
    let name = file_name(path);
    matches!(
        name,
        "pom.xml" | "build.gradle" | "build.gradle.kts" | "settings.gradle" | "settings.gradle.kts" | "CMakeLists.txt" | "vcpkg.json"
    ) || [".csproj", ".fsproj", ".vbproj", ".vcxproj", ".pro"].iter().any(|e| name.len() > e.len() && name.ends_with(e))
}

/// Whether a project in this folder is one of the repository's (`deps_src` is others').
fn ours(dir: &str) -> bool {
    let others = |s: &str| {
        let lower = s.to_ascii_lowercase();
        NOT_OURS.contains(&lower.as_str()) || lower.strip_prefix("deps").is_some_and(|rest| rest.starts_with(['_', '-']))
    };
    dir == "." || !dir.split('/').any(|s| s.starts_with('.') || others(s))
}

/// Whether a build file of C or C++ is in a release of somebody's copied in whole, as its archive
/// names its folder (`lib/gtest-1.7.0`). A module of Java's or .NET's may be named for the version
/// it is for (`paimon-flink-1.17`): those are the repository's.
fn released(path: &str) -> bool {
    static RELEASE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][\w.+-]*?[-_]v?\d+(\.\d+)+$").expect("a valid pattern"));
    let name = file_name(path);
    let native = matches!(name, "CMakeLists.txt" | "vcpkg.json") || name.ends_with(".pro") || name.ends_with(".vcxproj");
    native && dir_of(path).split('/').any(|s| RELEASE.is_match(s))
}

/// Whether a folder is in a platform's folder of a Flutter, React Native or Capacitor app.
fn shell(cx: &Ctx, dir: &str) -> bool {
    let segments: Vec<&str> = dir.split('/').collect();
    (0..segments.len()).filter(|i| PLATFORMS.contains(&segments[*i])).any(|i| {
        let app = if i == 0 { ".".to_string() } else { segments[..i].join("/") };
        let package = join(&app, "package.json");
        cx.exists(&join(&app, "pubspec.yaml"))
            || cx.exists(&package) && cx.texts.get(&package).is_some_and(|t| t.contains("\"react-native\"") || t.contains("\"@capacitor/"))
    })
}

/// How a build file names a project of the repository.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Name {
    /// Maven's artifact id.
    Artifact(String),
    /// The folder of a Gradle project, or of a .NET project's file.
    Folder(String),
    /// A vcpkg port.
    Port(String),
}

/// A project, as its build files tell it.
struct Project {
    dir: String,
    family: &'static str,
    /// What its build files call it, the one that says it best first: a rank, and the name.
    name: Option<(u8, String)>,
    /// Project files of .NET or Visual C++ in its folder: of several, none names the folder alone.
    project_files: usize,
    description: Option<String>,
    /// A build file says it builds code of its own (a Maven `jar`, a CMake target)…
    builds: bool,
    /// …or that it gathers others (a Maven `pom`, Gradle's `include`).
    gathers: bool,
    manifests: Vec<String>,
    /// The others it uses, as its build files name them, and the file that says so.
    uses: Vec<(Name, String)>,
}

impl Project {
    /// A name a build file gives, unless it tells nothing (`src`): one of a better rank stays.
    fn named(&mut self, rank: u8, name: Option<&str>) {
        let Some(name) = name.and_then(literal).filter(|n| !PLAIN_NAMES.iter().any(|p| p.eq_ignore_ascii_case(n))) else { return };
        if self.name.as_ref().is_none_or(|(r, _)| rank < *r) {
            self.name = Some((rank, name.to_string()));
        }
    }

    fn describe(&mut self, description: Option<&str>) {
        if self.description.is_none() {
            self.description = described(description.and_then(literal));
        }
    }
}

/// The projects found, by key, and what names each.
#[derive(Default)]
struct Found {
    projects: BTreeMap<String, Project>,
    /// The projects each name is of: a Maven artifact or a vcpkg port can be several's, in
    /// examples of their own (aws-cdk-examples' `lambda`).
    named: BTreeMap<Name, Vec<String>>,
}

impl Found {
    /// The project of `family` in `dir`, which `path` is a build file of.
    fn at(&mut self, dir: &str, family: &'static str, path: &str) -> &mut Project {
        let p = self.projects.entry(key(family, dir)).or_insert_with(|| Project {
            dir: dir.to_string(),
            family,
            name: None,
            project_files: 0,
            description: None,
            builds: false,
            gathers: false,
            manifests: Vec::new(),
            uses: Vec::new(),
        });
        p.manifests.push(path.to_string());
        p
    }

    fn name(&mut self, name: Name, dir: &str, family: &'static str) {
        let keys = self.named.entry(name).or_default();
        let key = key(family, dir);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }

    /// The project a name is of, for one in `from`: the nearest of those it is of, none when two
    /// are as near.
    fn of(&self, name: &Name, from: &str) -> Option<&str> {
        let keys = self.named.get(name)?;
        let near = |k: &String| self.projects.get(k).map_or(0, |p| shared(&p.dir, from));
        let best = keys.iter().map(near).max()?;
        let mut nearest = keys.iter().filter(|k| near(k) == best);
        let one = nearest.next()?;
        nearest.next().is_none().then_some(one.as_str())
    }
}

/// How many folders two folders are in together.
fn shared(a: &str, b: &str) -> usize {
    if a == "." || b == "." {
        return 0;
    }
    a.split('/').zip(b.split('/')).take_while(|(x, y)| x == y).count()
}

fn key(family: &str, dir: &str) -> String {
    let kind = match family {
        JAVA => "java",
        DOTNET => "dotnet",
        _ => "cpp",
    };
    format!("{kind}:{dir}")
}

pub(super) fn detect(cx: &mut Ctx) {
    let files: Vec<String> = cx
        .files
        .iter()
        .filter(|f| {
            reads(f) && {
                let dir = dir_of(f);
                ours(&dir) && !released(f) && !shell(cx, &dir)
            }
        })
        .cloned()
        .collect();
    let mut found = Found::default();
    for path in &files {
        let Some(text) = cx.read(path) else { continue };
        let dir = dir_of(path);
        let read = match file_name(path) {
            "pom.xml" => maven(&mut found, path, &dir, &text),
            "build.gradle" | "build.gradle.kts" => {
                gradle_build(cx, &mut found, path, &dir, &text);
                Ok(())
            }
            "settings.gradle" | "settings.gradle.kts" => {
                gradle_settings(&mut found, path, &dir, &text);
                Ok(())
            }
            "CMakeLists.txt" => {
                cmake(&mut found, path, &dir, &text);
                Ok(())
            }
            "vcpkg.json" if cx.exists(&join(&dir, "portfile.cmake")) => Ok(()),
            "vcpkg.json" => vcpkg(&mut found, path, &dir, &text),
            name if name.ends_with(".pro") => {
                qmake(&mut found, path, &dir, &text);
                Ok(())
            }
            _ => msbuild(&mut found, path, &dir, &cx.folder_name(&dir), &text),
        };
        if let Err(e) = read {
            cx.warn(path, e);
        }
    }
    for (key, p) in &found.projects {
        for (name, via) in &p.uses {
            if let Some(to) = found.of(name, &p.dir).filter(|to| to != key) {
                cx.link(key, To::Key(to.to_string()), LinkKind::Uses, Certainty::Declared, via);
            }
        }
    }
    for (key, p) in found.projects {
        // of several project files in a folder, one not named as it is no name of it
        let name = p.name.as_ref().filter(|(rank, _)| *rank < ANOTHER_FILE || p.project_files < 2).map(|(_, n)| n.as_str());
        let mut d = Draft::package(key, name, cx, &p.dir, Kind::Code);
        d.family = Some(p.family);
        d.description = p.description;
        d.gathers = p.gathers || !p.builds;
        d.manifests = p.manifests;
        d.roots.push(p.dir);
        cx.add(d);
    }
}

/// The rank of a name: the project file named as its folder is as good as a project's name; one
/// named otherwise, the last.
const PROJECT_FILE: u8 = 1;
const ANOTHER_FILE: u8 = 5;

/// A value as written, not one a build fills in (`${project.version}`, `$$TARGET`, `@NAME@`).
fn literal(s: &str) -> Option<&str> {
    let s = s.trim();
    (!s.is_empty() && !s.contains(['$', '@'])).then_some(s)
}

/// Maven: a `pom.xml` names its artifact, and the others' it depends on (but for its tests); a
/// `pom` packaging gathers modules.
fn maven(found: &mut Found, path: &str, dir: &str, text: &str) -> Result<(), String> {
    let (mut artifact, mut description, mut packaging) = (String::new(), String::new(), String::new());
    let mut uses = Vec::new();
    let mut dependency: Option<(String, String)> = None;
    walk_xml(text, |at, node| match (at, node) {
        ("project/artifactid", Node::End(t)) => artifact = t,
        ("project/description", Node::End(t)) => description = t,
        ("project/packaging", Node::End(t)) => packaging = t,
        ("project/dependencies/dependency", Node::Start(_)) => dependency = Some(Default::default()),
        ("project/dependencies/dependency/artifactid", Node::End(t)) => {
            if let Some(d) = dependency.as_mut() {
                d.0 = t;
            }
        }
        ("project/dependencies/dependency/scope", Node::End(t)) => {
            if let Some(d) = dependency.as_mut() {
                d.1 = t;
            }
        }
        ("project/dependencies/dependency", Node::End(_)) => {
            if let Some((artifact, scope)) = dependency.take()
                && scope != "test"
                && literal(&artifact).is_some()
            {
                uses.push(artifact);
            }
        }
        _ => {}
    })
    .map_err(|e| format!("invalid XML: {e}"))?;
    if let Some(a) = literal(&artifact) {
        found.name(Name::Artifact(a.to_string()), dir, JAVA);
    }
    let p = found.at(dir, JAVA, path);
    p.named(0, Some(&artifact));
    p.describe(Some(&description));
    if packaging.trim() == "pom" {
        p.gathers = true;
    } else {
        p.builds = true;
    }
    p.uses.extend(uses.into_iter().map(|a| (Name::Artifact(a), path.to_string())));
    Ok(())
}

/// A Gradle project: its build file names the projects of its build it uses (`project(':core')`).
fn gradle_build(cx: &Ctx, found: &mut Found, path: &str, dir: &str, text: &str) {
    static USES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\bproject\s*\(\s*(?:path\s*[:=]\s*)?["'](:[^"']*)["']"#).expect("a valid pattern"));
    // what checks of code the compiler runs are written with: Error Prone's API (NullAway)
    static CHECKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)error[_.-]?prone[_.-]?check[_.-]?api").expect("a valid pattern"));
    // the build's root: the folder of its settings
    let settings = |d: &str| ["settings.gradle", "settings.gradle.kts"].iter().any(|s| cx.exists(&join(d, s)));
    let root = above(dir).find(|d| settings(d)).unwrap_or(".").to_string();
    let checks =
        |d: &str| ["build.gradle", "build.gradle.kts"].iter().any(|b| cx.texts.get(&join(d, b)).is_some_and(|t| CHECKS.is_match(t)));
    let text = without_comments(text);
    let uses: Vec<String> = USES
        .captures_iter(&text)
        .filter_map(|c| {
            let at = c.get(0)?.start();
            let to = join(&root, &c[1].trim_start_matches(':').replace(':', "/"));
            // checks the compiler runs on this code (an Error Prone plugin) are none of its needs; a
            // processor that writes code for it is one
            (!of_tests(&text, at) && !(processor(&text, at) && checks(&to))).then_some(to)
        })
        .collect();
    found.name(Name::Folder(dir.to_string()), dir, JAVA);
    let p = found.at(dir, JAVA, path);
    p.builds = true;
    p.uses.extend(uses.into_iter().map(|d| (Name::Folder(d), path.to_string())));
}

/// A Gradle build's settings: its name, and the projects it gathers (`include ':app', ':core'`).
fn gradle_settings(found: &mut Found, path: &str, dir: &str, text: &str) {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\brootProject\.name\s*=\s*["']([^"']+)["']"#).expect("a valid pattern"));
    static INCLUDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\binclude(?:\s*\(([^)]*)\)|[ \t]+([^\n]*))").expect("a valid pattern"));
    let text = without_comments(text);
    let includes = INCLUDE.captures_iter(&text).any(|c| c.get(1).or(c.get(2)).is_some_and(|m| m.as_str().contains(['"', '\''])));
    let p = found.at(dir, JAVA, path);
    p.named(1, NAME.captures(&text).as_ref().map(|c| &c[1]));
    if includes {
        p.gathers = true;
    } else {
        p.builds = true;
    }
}

/// Whether the dependency at `at` of a Gradle build is one of its tests or benchmarks only: its
/// configuration says so (`testImplementation`), or a block it is in (`commonTest { … }`,
/// `val jvmJmh by getting { … }`), as Maven's `test` scope.
fn of_tests(text: &str, at: usize) -> bool {
    static TESTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^A-Za-z])(test|jmh|bench)|Test|Jmh|Bench").expect("a valid pattern"));
    let before = &text[..at];
    let mut blocks: Vec<bool> = Vec::new();
    let mut start = 0;
    for (i, c) in before.char_indices() {
        match c {
            '{' => {
                blocks.push(TESTS.is_match(&before[start..i]));
                start = i + 1;
            }
            '}' => {
                blocks.pop();
                start = i + 1;
            }
            '\n' | ';' => start = i + 1,
            _ => {}
        }
    }
    configuration(text, at).is_some_and(|c| TESTS.is_match(c)) || blocks.contains(&true)
}

/// Whether the dependency at `at` of a Gradle build is one the compiler runs on its code, an
/// annotation processor (`annotationProcessor`, `kapt`, `ksp`), not code it calls.
fn processor(text: &str, at: usize) -> bool {
    configuration(text, at)
        .is_some_and(|c| c.to_ascii_lowercase().ends_with("annotationprocessor") || c.starts_with("kapt") || c.starts_with("ksp"))
}

/// The configuration of the dependency at `at` of a Gradle build (`testImplementation` of
/// `testImplementation(project(":kit"))`).
fn configuration(text: &str, at: usize) -> Option<&str> {
    text[..at].trim_end_matches(['(', ' ', '\t']).rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next()
}

/// Groovy's and Kotlin's comments taken out.
fn without_comments(text: &str) -> String {
    static COMMENTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/|//[^\n]*").expect("a valid pattern"));
    COMMENTS.replace_all(text, "").into_owned()
}

/// .NET (and Visual C++): a project file is named as its project, and names the project files it
/// references. `folder` is its folder's name, the repository's at its top.
fn msbuild(found: &mut Found, path: &str, dir: &str, folder: &str, text: &str) -> Result<(), String> {
    let family = if path.ends_with(".vcxproj") { NATIVE } else { DOTNET };
    let mut description = String::new();
    let mut references = Vec::new();
    walk_xml(text, |at, node| match (at, node) {
        ("project/propertygroup/description", Node::End(t)) => description = t,
        ("project/itemgroup/projectreference", Node::Start(e)) => references.push(attribute(e, "Include")),
        _ => {}
    })
    .map_err(|e| format!("invalid XML: {e}"))?;
    let name = file_name(path);
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    found.name(Name::Folder(dir.to_string()), dir, family);
    let p = found.at(dir, family, path);
    // the file named as its folder names the project (`Shop.Api/Shop.Api.csproj`)
    p.named(if stem.eq_ignore_ascii_case(folder) { PROJECT_FILE } else { ANOTHER_FILE }, Some(stem));
    p.project_files += 1;
    p.describe(Some(&description));
    p.builds = true;
    for r in references.iter().filter_map(|r| literal(r)) {
        p.uses.push((Name::Folder(dir_of(&join(dir, &r.replace('\\', "/")))), path.to_string()));
    }
    Ok(())
}

/// vcpkg: a manifest names its port, and the ports it depends on.
fn vcpkg(found: &mut Found, path: &str, dir: &str, text: &str) -> Result<(), String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    let name = v.get("name").and_then(Value::as_str);
    let description = match v.get("description") {
        Some(Value::Array(lines)) => Some(lines.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    };
    let uses: Vec<String> = (v.get("dependencies").and_then(Value::as_array).into_iter().flatten())
        .filter_map(|d| d.as_str().or_else(|| d.get("name").and_then(Value::as_str)))
        .map(str::to_string)
        .collect();
    if let Some(n) = name {
        found.name(Name::Port(n.to_string()), dir, NATIVE);
    }
    let p = found.at(dir, NATIVE, path);
    p.named(0, name);
    p.describe(description.as_deref());
    p.builds = true;
    p.uses.extend(uses.into_iter().map(|u| (Name::Port(u), path.to_string())));
    Ok(())
}

/// CMake: a CMakeLists.txt that adds a target builds code, one that only adds folders gathers them;
/// one that does neither is part of the one above (`target_sources`). It is named by its project,
/// else by its first target.
fn cmake(found: &mut Found, path: &str, dir: &str, text: &str) {
    let commands = cmake_commands(text);
    // a name given through a variable: `set(PROJECT_NAME SKPokerEval)`, `project(${PROJECT_NAME})`
    let mut values: BTreeMap<&str, &str> = BTreeMap::new();
    for (_, args) in commands.iter().filter(|(c, args)| c == "set" && args.len() == 2) {
        values.insert(&args[0], &args[1]);
    }
    let project = commands.iter().find(|(c, _)| c == "project").map(|(_, args)| args);
    let named = project.and_then(|a| a.first()).map(|n| filled(n, &values));
    if let Some(n) = named.as_deref().and_then(literal) {
        values.entry("PROJECT_NAME").or_insert(n);
    }
    let adds = |c: &str| c.ends_with("add_executable") || c.ends_with("add_library") || c.ends_with("_add_module");
    let targets: Vec<String> = (commands.iter())
        .filter(|(c, args)| adds(c) && !args.iter().any(|a| a == "IMPORTED" || a == "ALIAS"))
        .filter_map(|(_, args)| args.first().map(|t| filled(t, &values)))
        .collect();
    let subdirectories = commands.iter().any(|(c, _)| c == "add_subdirectory");
    if targets.is_empty() && project.is_none() && !subdirectories {
        return;
    }
    let p = found.at(dir, NATIVE, path);
    p.named(1, named.as_deref());
    p.named(2, targets.iter().find(|t| literal(t).is_some()).map(String::as_str));
    let description = project.and_then(|a| a.iter().position(|x| x == "DESCRIPTION").and_then(|i| a.get(i + 1)));
    p.describe(description.map(String::as_str));
    if targets.is_empty() {
        p.gathers = true;
    } else {
        p.builds = true;
    }
}

/// A CMake argument with the variables `set` gives a value filled in (`${PROJECT_NAME}`); one
/// with others left as they are, which then name nothing ([`literal`]).
fn filled(arg: &str, values: &BTreeMap<&str, &str>) -> String {
    let mut s = arg.to_string();
    // a value made of another (`set(LIB ${NAME}_core)`) is filled in a second time
    for _ in 0..3 {
        if !s.contains("${") {
            break;
        }
        s = values.iter().fold(s, |s, (k, v)| s.replace(&format!("${{{k}}}"), v));
    }
    s
}

/// qmake: a `.pro` file builds an application or a library (its `TARGET`), or gathers others
/// (`TEMPLATE = subdirs`).
fn qmake(found: &mut Found, path: &str, dir: &str, text: &str) {
    static ASSIGNED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?:[^=#\n]*:\s*)?([A-Za-z_][A-Za-z0-9_.]*)\s*(?:\+=|\*=|=)\s*(.*)$").expect("a valid pattern"));
    let joined = text.replace("\\\r\n", " ").replace("\\\n", " ").replace(['{', '}'], "\n");
    let mut vars: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in joined.lines().map(|l| l.split('#').next().unwrap_or("")) {
        if let Some(c) = ASSIGNED.captures(line) {
            vars.entry(c[1].to_string()).or_default().extend(c[2].split_whitespace().map(str::to_string));
        }
    }
    let qmake = ["TEMPLATE", "SOURCES", "HEADERS", "FORMS", "QT", "TARGET", "SUBDIRS"].iter().any(|v| vars.contains_key(*v));
    let template = vars.get("TEMPLATE").and_then(|t| t.first()).map(String::as_str).unwrap_or("app");
    if !qmake || template == "aux" {
        return;
    }
    let name = file_name(path);
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let p = found.at(dir, NATIVE, path);
    p.named(3, vars.get("TARGET").and_then(|t| t.first()).map(String::as_str));
    // qmake builds a project as its file is named, unless it only gathers others: that one is none
    if template != "subdirs" {
        p.named(4, Some(stem));
    }
    if template == "subdirs" {
        p.gathers = true;
    } else {
        p.builds = true;
    }
}

/// The commands of a CMakeLists.txt, in order: each one's name in lower case, and its arguments
/// without their quotes.
fn cmake_commands(text: &str) -> Vec<(String, Vec<String>)> {
    let c: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '#' {
            i = past_comment(&c, i);
        } else if c[i] == '"' {
            i = quoted(&c, i).1;
        } else if c[i].is_ascii_alphabetic() || c[i] == '_' {
            let start = i;
            while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            let name: String = c[start..i].iter().collect::<String>().to_ascii_lowercase();
            let mut j = i;
            while j < c.len() && (c[j] == ' ' || c[j] == '\t') {
                j += 1;
            }
            if j < c.len() && c[j] == '(' {
                let (args, end) = arguments(&c, j + 1);
                out.push((name, args));
                i = end;
            }
        } else {
            i += 1;
        }
    }
    out
}

/// A command's arguments, from just after its `(`; and where its `)` ends.
fn arguments(c: &[char], mut i: usize) -> (Vec<String>, usize) {
    let mut args = Vec::new();
    let mut arg: Option<String> = None;
    let mut depth = 0usize;
    while i < c.len() {
        match c[i] {
            ')' if depth == 0 => {
                args.extend(arg);
                return (args, i + 1);
            }
            ch @ ('(' | ')') => {
                depth = if ch == '(' { depth + 1 } else { depth - 1 };
                arg.get_or_insert_default().push(ch);
                i += 1;
            }
            '"' => {
                let (s, next) = quoted(c, i);
                arg.get_or_insert_default().push_str(&s);
                i = next;
            }
            '[' if bracket(c, i).is_some() => {
                let (s, next) = bracket(c, i).unwrap_or_default();
                arg.get_or_insert_default().push_str(&s);
                i = next;
            }
            '#' => {
                args.extend(arg.take());
                i = past_comment(c, i);
            }
            ch if ch.is_whitespace() => {
                args.extend(arg.take());
                i += 1;
            }
            ch => {
                arg.get_or_insert_default().push(ch);
                i += 1;
            }
        }
    }
    args.extend(arg);
    (args, i)
}

/// A quoted argument's text, from its opening `"`; and where it ends.
fn quoted(c: &[char], mut i: usize) -> (String, usize) {
    let mut s = String::new();
    i += 1;
    while i < c.len() && c[i] != '"' {
        if c[i] == '\\' && i + 1 < c.len() {
            i += 1;
        }
        s.push(c[i]);
        i += 1;
    }
    (s, i + 1)
}

/// A bracket argument (`[[…]]`, `[=[…]=]`) from its first `[`: its text, and where it ends; none
/// when no bracket opens there.
fn bracket(c: &[char], i: usize) -> Option<(String, usize)> {
    let level = c[i + 1..].iter().take_while(|ch| **ch == '=').count();
    if c.get(i + 1 + level) != Some(&'[') {
        return None;
    }
    let close: Vec<char> = std::iter::once(']').chain(std::iter::repeat_n('=', level)).chain(std::iter::once(']')).collect();
    let start = i + level + 2;
    let end = (start..c.len()).find(|&j| c[j..].starts_with(&close)).unwrap_or(c.len());
    Some((c[start..end].iter().collect(), (end + close.len()).min(c.len())))
}

/// Past a comment, from its `#`: a bracket one (`#[[…]]`) or to the end of the line.
fn past_comment(c: &[char], i: usize) -> usize {
    if c.get(i + 1) == Some(&'[')
        && let Some((_, end)) = bracket(c, i + 1)
    {
        return end;
    }
    (i..c.len()).find(|&j| c[j] == '\n').unwrap_or(c.len())
}

/// What [`walk_xml`] tells of an element.
enum Node<'e> {
    /// It starts: its attributes are there.
    Start(&'e BytesStart<'e>),
    /// It ends: its own text, trimmed.
    End(String),
}

/// Walks an XML document, telling `f` of each element by its path from the root, in lower case
/// (`project/dependencies/dependency`).
fn walk_xml(text: &str, mut f: impl FnMut(&str, Node)) -> Result<(), quick_xml::Error> {
    let mut reader = quick_xml::Reader::from_str(text);
    let mut path = String::new();
    let mut texts: Vec<String> = Vec::new();
    let enter = |path: &mut String, e: &BytesStart| {
        if !path.is_empty() {
            path.push('/');
        }
        path.push_str(&e.local_name().into_inner().to_ascii_lowercase());
    };
    let leave = |path: &mut String| {
        let up = path.rfind('/').unwrap_or(0);
        path.truncate(up);
    };
    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                enter(&mut path, &e);
                texts.push(String::new());
                f(&path, Node::Start(&e));
            }
            Event::Empty(e) => {
                enter(&mut path, &e);
                f(&path, Node::Start(&e));
                f(&path, Node::End(String::new()));
                leave(&mut path);
            }
            Event::Text(t) => {
                if let Some(s) = texts.last_mut() {
                    s.push_str(&t.into_inner());
                }
            }
            Event::CData(t) => {
                if let Some(s) = texts.last_mut() {
                    s.push_str(&t.into_inner());
                }
            }
            Event::GeneralRef(r) => {
                if let Some(s) = texts.last_mut() {
                    match r.resolve_char_ref() {
                        Ok(Some(ch)) => s.push(ch),
                        _ => s.push_str(quick_xml::escape::resolve_predefined_entity(&r.into_inner()).unwrap_or_default()),
                    }
                }
            }
            Event::End(_) => {
                let text = texts.pop().unwrap_or_default();
                f(&path, Node::End(text.trim().to_string()));
                leave(&mut path);
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

/// An attribute's value, its entities resolved; empty without it.
fn attribute(e: &BytesStart, name: &str) -> String {
    e.try_get_attribute(name)
        .ok()
        .flatten()
        .and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.into_owned()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_commands_of_a_cmakelists() {
        let text = "cmake_minimum_required(VERSION 3.20)\n# add_library(not_this)\nproject(snow_image VERSION 1.0 DESCRIPTION \"Images, fast\" LANGUAGES CXX)\n\
                    if((WIN32) AND NOT MSVC)\n  add_library(snow_image STATIC src/a.cpp \"src/b c.cpp\") # a comment\nendif()\n\
                    add_library(Snow::image ALIAS snow_image)\nadd_library(zlib IMPORTED)\nset(X [=[a ) b]=])\n#[[ add_executable(no) ]]\nadd_subdirectory(tests)\n";
        let commands = cmake_commands(text);
        let names: Vec<&str> = commands.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(
            names,
            ["cmake_minimum_required", "project", "if", "add_library", "endif", "add_library", "add_library", "set", "add_subdirectory"]
        );
        assert_eq!(commands[1].1, ["snow_image", "VERSION", "1.0", "DESCRIPTION", "Images, fast", "LANGUAGES", "CXX"]);
        assert_eq!(commands[3].1, ["snow_image", "STATIC", "src/a.cpp", "src/b c.cpp"]);
        assert_eq!(commands[7].1, ["X", "a ) b"]);
    }

    #[test]
    fn reads_the_elements_of_a_document() {
        let mut seen = Vec::new();
        let text = "<?xml version=\"1.0\"?>\n<!-- a comment -->\n<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup><Description>Orders &amp; carts</Description></PropertyGroup>\n\
                    <ItemGroup><ProjectReference Include=\"..\\Shop.Core\\Shop.Core.csproj\" /></ItemGroup>\n</Project>\n";
        walk_xml(text, |at, node| match node {
            Node::Start(e) => seen.push(format!("{at} {}", attribute(e, "Include"))),
            Node::End(t) => seen.push(format!("{at} = {t}")),
        })
        .unwrap();
        assert!(seen.contains(&"project/propertygroup/description = Orders & carts".to_string()), "{seen:?}");
        assert!(seen.contains(&"project/itemgroup/projectreference ..\\Shop.Core\\Shop.Core.csproj".to_string()), "{seen:?}");
    }

    #[test]
    fn a_dependency_of_tests_is_none() {
        let build = "kotlin {\n  sourceSets {\n    commonMain {\n      dependencies {\n        api(project(\":rpc\"))\n      }\n    }\n    val jvmJmh by getting {\n      dependencies { implementation(project(\":solana\")) }\n    }\n  }\n}\ndependencies {\n  testImplementation(project(\":kit\"))\n  implementation project(':core')\n  latestImplementation(project(\":edge\"))\n}\n";
        let tested: Vec<(&str, bool)> = [":rpc", ":solana", ":kit", ":core", ":edge"]
            .iter()
            .map(|p| {
                (*p, of_tests(build, build.find(&format!("project(\"{p}\")")).or_else(|| build.find(&format!("project('{p}')"))).unwrap()))
            })
            .collect();
        assert_eq!(tested, [(":rpc", false), (":solana", true), (":kit", true), (":core", false), (":edge", false)]);
    }

    #[test]
    fn a_project_in_others_code_is_none() {
        assert!(ours("."));
        assert!(ours("app/src"));
        assert!(!ours("third_party/zlib"));
        assert!(!ours("engine/deps_src/qhull/src/libqhull"));
        assert!(!ours("tpls/mdspan"));
        assert!(ours("depsolver"));
        assert!(!ours("libs/External/json"));
        assert!(!ours("buildSrc"));
        assert!(!ours(".github/actions/x"));
    }

    #[test]
    fn a_release_copied_in_is_others() {
        assert!(released("lib/gtest-1.7.0/CMakeLists.txt"));
        assert!(released("third/googletest-release-1.12.1/googlemock/CMakeLists.txt"));
        assert!(released("libs/zlib-1.3.1/vcpkg.json"));
        assert!(!released("modules/api-v2/CMakeLists.txt"));
        assert!(!released("bindings/net8.0/CMakeLists.txt"));
        assert!(!released("python3.12/CMakeLists.txt"));
        // a Java or .NET module named for the version it is for is the repository's own
        assert!(!released("paimon-flink/paimon-flink-1.17/pom.xml"));
        assert!(!released("fabric-1.20.2/build.gradle"));
        assert!(!released("adapter-1.20.2/Adapter.csproj"));
    }

    #[test]
    fn a_cmake_name_is_filled_in() {
        let values = BTreeMap::from([("PROJECT_NAME", "SKPokerEval"), ("LIB", "${PROJECT_NAME}_core")]);
        assert_eq!(filled("${PROJECT_NAME}", &values), "SKPokerEval");
        assert_eq!(filled("${LIB}", &values), "SKPokerEval_core");
        assert_eq!(filled("${CMAKE_PROJECT_NAME}", &values), "${CMAKE_PROJECT_NAME}");
    }
}
