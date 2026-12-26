# assay

Map any repository into blocks: what can be built, run or deployed apart (a package, an image, a service, a database's schema, a chart, infrastructure code, the CI, the docs), the links between them, and the people who know them. The engine of Forgust's Smart View: a library, which Forgust's server runs, and a command, `assay`. It reads manifests and the names of the files, so it runs on any repository, whatever its forge and its languages.

From the repository's root:

```sh
cargo run -p forgust-assay -- view ../some-repo --open    # a page to look at, in the browser
cargo run -p forgust-assay -- map ../some-repo --text     # a summary to read
cargo run -p forgust-assay -- map ../some-repo --pretty   # the JSON (schema 1)
```

```
assay view [PATH] [-o FILE] [--open] [--no-people] [--days N]
assay map [PATH] [--text | --pretty] [--no-people] [--days N]
assay history [PATH] [--since COMMIT] [--max N] [--json]
```

`assay view` writes one HTML file (`<repository>.assay.html` by default), its map inside and nothing to fetch: the blocks as cards, from what needs to what is needed, left to right; a block clicked shows its links, its languages and the people to ask.

## The image

`ghcr.io/forgust-dev/forgust-assay`, released with Forgust under the same version, maps a repository in any CI. It is Alpine, `git`, the system's certificate authorities and the `assay` command, running as user 10001; git reads a clone of another user's all the same. It has no entrypoint: a job's script runs through its shell. Its default command prints the summary of the folder mounted at `/repo`:

```sh
docker run --rm -v "$PWD:/repo" ghcr.io/forgust-dev/forgust-assay:0.16.0
```

Forgust's Smart View needs no image: a project that turns the Smart View on (Settings > Automation) has each new commit of its default branch and of its open merge requests mapped by the server itself, through this crate. It maps one commit at a time, each in a process of its own (its binary, run as `forgust smart-view-map`, on a working copy that borrows the repository's objects), stopped past the time and memory an administrator sets (Admin > Smart View, or `[smart_view]` in the config file), and keeps the latest map of each (`forgust_assay::report::Report`: the map, which of its paths are files, who opted out). A file is read only when it is one, or a link to one in the repository: a link out of it may point anywhere on the machine that maps it.

A workflow of your own that keeps the page of the map, `.forgust/workflows/smart-view.yml`. The whole history (`depth: 0`; `GIT_DEPTH: 0` on GitLab) tells who knows each block: a shallow clone only knows its last commits.

```yaml
on: push
jobs:
  map:
    image: ghcr.io/forgust-dev/forgust-assay:0.16.0
    checkout: { depth: 0 }
    steps:
      - run: assay view -o smart-view.html
    artifacts:
      paths: [smart-view.html]
```

## What it finds

| Block (`kind`) | Found from | Its files |
| --- | --- | --- |
| `rust` | a `Cargo.toml` with a `[package]` | its folder |
| `node` | a `package.json`, but a workspace's root, unless a fifth of the code there is its own | its folder |
| `python` | a project's `pyproject.toml`, a `setup.py` (not a module of that name in a package: `shop/models/setup.py`) or `setup.cfg` | its folder |
| `go` | a `go.mod` | its folder |
| `code` | a project a build file tells: Maven's `pom.xml`, Gradle's `build.gradle(.kts)` (Java, Kotlin, Scala), a .NET project file (`.csproj`, `.fsproj`, `.vbproj`), a `CMakeLists.txt` that adds a target, qmake's `.pro`, a `vcpkg.json`, Visual C++'s `.vcxproj`; one that only gathers others (a Maven parent, the root of a Gradle build, qmake's `subdirs`, a `CMakeLists.txt` that only adds folders) when code of its own is there; none in others' code (`third_party/`, `external/`…, a release of C or C++ copied in whole: `lib/gtest-1.7.0/`), in what builds the build (Gradle's `buildSrc/`) or in the platforms' folders of a Flutter, React Native or Capacitor app (`android/app`). Else, code that none of these files tells (PHP, Ruby, Swift, scripts…) | its build file's folder; else the folders it fills: the repository, one an image is built in, or the few holding nearly all of a language |
| `migrations` | a `migrations` folder (Rails: `db/migrate`, Flyway: `db/migration`) with SQL, files named by their version (`0001_initial.py`) or Alembic's, out of the tests and samples | that folder |
| `docker` | a `Dockerfile` (`Containerfile`, `x.Dockerfile`, `Dockerfile.x`) | the file and its `.dockerignore` |
| `service` | a service of a compose file (not of a test stack) | none |
| `helm` | a `Chart.yaml` | its folder |
| `kubernetes` | a Kustomize folder (`kustomization.yaml`), with the bases and overlays it builds from or that build from it; a folder of manifests (`k8s/`, `kubernetes/`, `kube/`, `manifests/`) that no chart nor Kustomize folder holds | the folder holding them all; the outermost folder of manifests |
| `ansible` | a role (`roles/<name>/`, with its `tasks/main.yml` or `meta/main.yml`), a collection (`galaxy.yml`), the playbooks around roles (the folder of `ansible.cfg`, else the one holding `roles/`) | its folder |
| `terraform` | a folder of `.tf` (or `.tofu`) files: a module | its folder |
| `pulumi` | a `Pulumi.yaml`: it stands for the package its folder makes (`package.json`, `pyproject.toml`, `go.mod`) | its folder |
| `ci` | `.forgust/workflows/`, `.gitlab-ci.yml`, `.github/workflows/`, and other CI configurations | those files |
| `docs` | the top-level `docs/` folder | that folder |

A folder is the language's that fills it, its tests, samples, scripts and what tools write left aside: the `package.json` beside a Go server is a block of its web folder, or none when it only holds its formatter. A `code` block a build file tells is called as that file names its project: Maven's artifact, Gradle's folder (the build's `rootProject.name` at its root), the .NET project file (of several in a folder, the one named as it), CMake's `project()` else its first target, qmake's `TARGET` else the file's name, the vcpkg port. Another `code` block is called after its folder, or after the repository when it is all of it. A block's `language` is the one half of its code or more is written in, if there is one; `.h` files are in the language of the C, C++ or Objective-C sources beside them, those of a library of headers only in the repository's, and other ones are C.

A file belongs to the block with the deepest root holding it; the rest is reported as in no block. Left out of every map: `fixtures`, `testdata`, `examples`, `vendor`, `node_modules`, `third_party` and `.terraform` folders and the `.sqlx` cache, plus what assay.toml excludes. A block's `role` (`web`, `api`, `cli`, `library`, `database`, `cache`, `queue`, `search`, `storage`, `mail`) is a guess from its manifest (what it depends on, a binary, what it exports, a library chart) or its image (an Ansible role, from its name: `postgres` is a `database`); without a clue, it has none. Its `description` is its manifest's (a package's, a chart's, a Pulumi project's, an Ansible role's `meta/main.yml`, an image's `org.opencontainers.image.description` label) or assay.toml's.

Links go from the block that needs to the one needed:

| `kind` | Found from |
| --- | --- |
| `uses` | a Cargo path or workspace dependency (not a dev-dependency), an npm dependency on a package of the repository, a chart's `file://` dependency, an Ansible role's dependency (`meta/main.yml`), a Terraform module calling one of the repository (`source = "./modules/network"`), a Maven dependency on an artifact of the repository (not of the `test` scope), a Gradle `project(':core')` (not for tests or benchmarks, nor an annotation processor that is a check the compiler runs, built on Error Prone's API), a .NET or Visual C++ `ProjectReference`, a vcpkg dependency on a port of the repository |
| `builds` | a Dockerfile's `COPY`/`ADD`, for a block whose folder, manifest or a fifth of the code at least it copies (from a folder above its own when what it names is there, or when it is in `docker/`); of the Cargo packages copied, only those its `cargo build -p`/`--bin` names, if it names some |
| `runs` | a compose service's `build`; a guess (`certainty: inferred`): an image named by a chart's values, Kubernetes manifests or a Kustomize folder's `images`, Ansible tasks, Terraform (`image = "…"`) or a Pulumi stack's configuration, matched to the image built in the repository by its name (`registry.example.com/shop/api:1.2`: the one whose Dockerfile's folder, package or compose service is named `api`) |
| `depends_on` | a compose service's `depends_on` |
| `connects` | a guess (`certainty: inferred`): a service's environment names another as a host (`postgres://app@db:5432`); assay.toml confirms it by declaring it with `kind = "connects"` |
| `calls` | declared in assay.toml |

People: who changed each block within the last year of git history (`.mailmap` applied, bots left out, one person per name or address), its CODEOWNERS owners and assay.toml's referents; someone `[people] exclude` names, by one of their names or addresses, is left out under all of them. `bus_factor` is how many people made at least a fifth of its recent commits: 1, one person knows it; 0, no one did, so six people or more share it. CI jobs come with the blocks their path filter names: a workflow job's own `paths` (Forgust), else its workflow's (Forgust, GitHub, Forgejo), or `rules:changes` (GitLab; `extends` followed); a folder of charts or modules (`deploy/helm/**`) gives a job to each. A workflow's job is `ci/test`: its file's name, then its key in it, since two workflows may each have a `test`. assay.toml's `jobs` may leave the file out: `rust-*` is also `ci/rust-test`.

## Contracts

A contract is a file that blocks other than the one serving it are written against: an API's OpenAPI description (Swagger, for its version 2) in one JSON or YAML file, a Protocol Buffers file, a GraphQL schema. It is found by its name (`openapi` or `swagger` in it; `.proto`; `.graphql`, `.graphqls` or `.gql`), out of the folders left out of every map, and confirmed by its text (an `openapi` or `swagger` version and an `info`; a GraphQL document that declares a type, not a client's operations alone). Nothing to declare.

- Its elements: its operations (a method on a path; a service's method, `rpc Payments.Charge`; a field of a GraphQL root type, `query orders`), its schemas or types (a `.proto`'s messages and enums, a nested one by its dotted name; a GraphQL schema's types but its roots), their fields and the values of their enums. An OpenAPI schema's fields are its properties, and those of the schemas written in it with `allOf`, `oneOf` or `anyOf`; a `.proto`'s fields and values carry their number (`amount = 2`), which the wire carries: a field numbered again is one removed and one added. Descriptions, examples, the API's version, a `.proto`'s package and options, a GraphQL field's arguments and directives are none, nor yet a field's type or an rpc's request and response. A GraphQL schema in several files is read file by file: what a file extends (`extend type Query`) is its own, and a root type whose `schema { }` is in another file is told as any type.
- Its readers: the blocks whose manifest names its file (a `package.json` script that generates a client from it, a Dockerfile that copies it), or a generator's configuration (a `build.rs` that compiles a `.proto` with tonic or prost; a schema named by GraphQL Code Generator's `codegen.yml`, a `.graphqlrc`, genqlient's, Apollo's or Relay's configuration), from that file's folder or else the top (a path going up, `../`, from its folder only). A folder or a pattern names no file (buf's configuration, gqlgen's, `protoc proto/*.proto`), nor does a script or a source file, which are not read. A file that is no block's manifest speaks for the block holding it; one that several blocks share (a compose file) for none, nor a CI configuration; comments are left out. A contract is shown by its file and its readers, and tied to no block: a web app may keep the description of the API it calls.
- Given an earlier commit, a merge request's base (`report::Asked::base`), the report adds what the commit changes to them since: a contract added or removed whole, and the elements the others lost and gained. Forgust's Smart View sets it for a merge request's head, which then says so under "Map changes".
- The history tells their changes too (`~`), though the map draws no contract: Forgust's keeps them for each merged merge request. A merge that changes only contracts is told by itself, its branch not mapped again; each version of a contract is read once.
- A contract past 8 MiB, or one that does not parse (a `.proto` written in an edition, `edition = "2023"`, which assay does not read yet), is compared with nothing (a warning says why), and so is one git keeps as a link or Git LFS keeps apart (only its pointer is in the commit): its file is not told gone, nor new. Once it parses again, it is compared with its last reading, among its last 10 changes, so that what changed meanwhile is told. A client's GraphQL operations are no contract, whether they parse or not: nothing is said of them.

Their texts, and the generators' configurations, are read where assay reads the clone itself (a folder, the history), not among the files `forgust_assay::reads` picks out for a forge. The `.proto` and GraphQL readers come with the `contracts` feature, which the command has (`cli`) and a forge's own build of the library does without: they are not read there.

## Migrations

The SQL migrations of a `migrations` block are read too, with nothing to declare: a `.sql` file whose name or folder starts with its version (`0001_init.sql`, `V2__users.sql`, `2024-01-01-000000_users/up.sql`), not one that undoes another (`down.sql`, `0001_init.down.sql`, `U2__users.sql`, postgrator's `0001.undo.sql`, yoyo's `0001.init.rollback.sql`; the down part of goose's, dbmate's, sql-migrate's, node-pg-migrate's and tern's files) nor Flyway's repeatable ones (`R__`), in the order of their versions.

- Given an earlier commit (`report::Asked::base`), the report adds what the migrations added since that commit do to the database, as one (`base.migrations`): a table created then altered is told as created, a rename undone not at all, a column dropped then added again as changed, a table rebuilt under its name (as Prisma does) as recreated. What takes away or changes what was there is listed first (`takes_away`): a table, a view or a column dropped or renamed, a table moved to another schema (`SET SCHEMA`, told as renamed), a column's type, a column made required, an enum's value renamed, rows deleted. Indexes, constraints, grants, comments, sequences and functions change no table nor column: nothing is said of them.
- What assay does not read is counted (`unread`), never left out: a `DO` block, `CALL`, `EXECUTE`, a `SELECT` calling a function other than a computation (`count`, `now`, `setval`…), a `DROP TYPE … CASCADE`, which takes columns along without naming them, a view renamed or moved to another schema, a schema renamed; a migration past 8 MiB, or a link to one (git keeps a link as no text, and assay does not follow it in a folder either), counts as one. What other tools save is read all the same: UTF-16, told by its byte order mark (as SQL Server's tools write it), a UTF-8 byte order mark, bytes that are not UTF-8 (a comment in Latin-1), which are replaced; SQL Server's `GO` lines, which end a statement written without a semicolon; a backslash as MySQL reads it, escaping a quote, unless the file's strings only close with plain backslashes, as Postgres and SQLite read them.
- The migrations already there that the commit changes or removes are listed apart (`edited`, `removed`): a database that ran one does not run it again. A migration is known by the name that carries its version, its file's, else its folder's (Diesel's `…/up.sql`, Prisma's `…/migration.sql`): moved with that name and its text, it is the same; numbered again, or its folder renamed, it is one removed and one added, as the tool running them knows it by that name. Renamed in its folder with its version kept (`0002_users.sql` to `0002_people.sql`), it is one already there, changed: sqlx and goose know it by its version, Flyway by its description too; not when sql-migrate or node-pg-migrate run it (their marks tell), as they know it by its whole name.
- The package holding the folder, the block's parent, runs them (`readers`); no code is said to read a table.
- The history tells them too (`~`), in their own field of each chapter, not as a kind of contract: an older reader leaves them aside and keeps the rest. A merge that brings only migrations is told by itself, its branch not mapped again; `forgust_assay::net_migrations` folds several chapters into one, as Forgust does for a merge request whose commits are told apart.

Their texts are read where assay reads the clone itself (a folder, the history), not among the files `forgust_assay::reads` picks out for a forge. Other migrations (Django, Rails, Alembic, Laravel) are not read.

## assay.toml

At the top of the repository, to correct what the detection gets wrong and declare what no file tells. Blocks are named by the ids `assay map` prints; an unknown key is an error.

```toml
version = 1
exclude = ["bench/", "ci-conformance/"]

[blocks.forgust-server]
name = "API"
description = "The API, the web app and SSH"
referents = ["@alice"]
jobs = ["rust-*"]

[blocks.forgust-diff]
merge_into = "forgust-server"

[blocks.gen-api]
ignore = true

[blocks.site]
kind = "docs"
paths = ["site/"]

[[links]]
from = "forgust-web"
to = "forgust-server"   # kind = "calls" unless given

[[links]]
from = "image"
to = "forgust-bench"
remove = true

[people]
exclude = ["someone@example.com"]
days = 180
```

## History

`assay history` tells what each commit of the current branch changed to the map, oldest first and along first parents: the blocks and links that came (`+`) or went (`-`), a block renamed (`»`), or turned into another kind (`~`: a Rust crate rewritten in Go). It reads git, not the working copy. Only the commits that add or remove files, or change one that assay reads, are mapped, since the others cannot change the map: on a history of seven years and 3,592 commits, that is 41 % of them, mapped in about a minute.

- A block found again under another id, in the same manifest (a service: running the same image), is renamed rather than removed and added, and its links follow it.
- A role is a guess that comes and goes with the tooling: its changes are left out.
- What a merge brings is told by the commit of the merged branch that made it, so that a release's merge does not stand for all the work it brings.
- Only the latest 2,000 commits that could change the map are mapped (`--max`): the history then starts from the map as it was before them.

A report asked for it (`report::Asked::history`) has it, from `since` (the last commit the forge read) when the branch still has it. Forgust's Smart View keeps it, and links each commit to its merge request.

## As a library

```rust
let map = forgust_assay::map(std::path::Path::new("."), &forgust_assay::Options::default())?;
let block = map.block_of("crates/forgust-db/migrations/0001_init.sql");
```

Without a working copy (a forge's bare repository), gather a `Snapshot` instead (every path, the text of the files `forgust_assay::reads` picks out, the commits of the last `forgust_assay::history_days(&texts)` days) and map that. Forgust's server does not: it maps a working copy (`forgust_assay::report::report_asked`), through this crate without its `cli` feature.

```rust
let snapshot = forgust_assay::Snapshot { name, commit: Some(id), files, texts, history: Some(commits) };
let map = forgust_assay::map_snapshot(&snapshot)?;
```

`RepoMap` serializes to, and reads back from, the CLI's JSON. The design, its definitions and what comes next: [docs/smart-view.md](docs/smart-view.md).

## License

[MIT](../../LICENSE)

## Tests

```sh
cargo test -p forgust-assay
docker build -f crates/forgust-assay/Dockerfile -t forgust-assay:local .
```

CI builds the image on main when what it is built from changes, and checks that it maps a clone of another user's, as its user.

The integration tests write small repositories (a Cargo workspace, an npm one, the build files of Maven, Gradle, .NET, CMake, qmake and vcpkg, Dockerfiles, compose services, a GitLab CI, Forgust's workflows, CODEOWNERS, assay.toml; charts, Kustomize, manifests, Ansible, Terraform and Pulumi deploying the images) with a git history, and map them; then map the same one as a forge hands it over, and smaller ones for what assay.toml corrects and for the roles assay guesses.
