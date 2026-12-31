//! Whole workflow files: what's read, what's refused (and where), what's planned.

mod common;

use forgust_runner_protocol::job::{Piece, Shell, StepKind, StepVar, Text, When};
use forgust_workflows::model::{AllowFailure, JobWhen, MergeRequestAction};
use forgust_workflows::{Context, ErrorKind, Errors, Event, GitRef, PlannedJob, Workflow, parse, plan};
use indexmap::IndexMap;

const FILE: &str = ".forgust/workflows/ci.yml";

/// It reads, and editors say so too.
fn ok(src: &str) -> Workflow {
    let wf = parse(src, FILE).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(common::refused(src), Vec::<String>::new(), "the JSON schema refuses it:\n{src}");
    wf
}

fn errs(src: &str) -> Errors {
    parse(src, FILE).expect_err("should be refused")
}

fn ctx(event: Event, git_ref: GitRef) -> Context {
    Context {
        event,
        git_ref,
        sha: "0123abcd".into(),
        repository: "acme/app".into(),
        server_url: "https://forgust.example".into(),
        clone_url: "https://forgust.example/acme/app.git".into(),
        actor: "alice".into(),
        vars: IndexMap::from([("DEPLOY".into(), "yes".into())]),
        unread_vars: Default::default(),
        inputs: IndexMap::new(),
        base_ref: None,
        head_ref: None,
        runs_on_images: Default::default(),
        files: Err("not listed".into()),
    }
}

fn push(branch: &str) -> Context {
    let r = GitRef::Branch(branch.into());
    ctx(Event::Push { git_ref: r.clone(), changed: None }, r)
}

fn names(jobs: &[PlannedJob]) -> Vec<&str> {
    jobs.iter().map(|j| j.name.as_str()).collect()
}

const CI: &str = r#"
name: CI
on:
  push: { branches: [main, "release/**"] }
  merge_request: { paths-ignore: ["docs/**"] }
  manual:
    inputs:
      level: { type: choice, options: [quick, full], default: quick }
env: { CARGO_TERM_COLOR: always }
defaults:
  image: "rust:1.94"
  runs-on: [linux]
  run: { shell: bash }

jobs:
  lint:
    image: python:3.13-slim
    steps:
      - run: ruff check .
  test:
    needs: [lint]
    timeout: 20m
    services:
      db:
        image: postgres:17
        env: { POSTGRES_PASSWORD: test }
        health: { cmd: "pg_isready -U postgres", interval: 1s, retries: 30 }
      cache:
        image: redis:7
        options: --health-cmd "redis-cli ping" --health-interval 2s
    env: { DATABASE_URL: "postgres://postgres:test@db/postgres" }
    steps:
      - name: Test on ${{ ref }}
        run: |
          cargo test --workspace
      - run: cargo test -- --ignored
        if: ${{ inputs.level == 'full' }}
    after:
      - run: echo done
  build:
    needs: [test]
    matrix:
      target: [x86_64-unknown-linux-musl, aarch64-unknown-linux-musl]
    runs-on: ["${{ startsWith(matrix.target, 'aarch64') && 'arm64' || 'amd64' }}"]
    checkout: { depth: 1 }
    steps:
      - id: build
        run: cargo build --release --target ${{ matrix.target }}
        shell: sh
  deploy:
    needs: [build]
    if: ${{ ref == 'main' && vars.DEPLOY == 'yes' }}
    when: manual
    allow-failure: { exit-codes: [3] }
    steps:
      - run: ./deploy.sh ${{ github.sha }}
  report:
    needs: [deploy]
    if: always()
    checkout: false
    steps:
      - run: echo report
"#;

#[test]
fn a_workflow_reads_and_plans() {
    let wf = ok(CI);
    assert_eq!(wf.name, "CI");
    assert!(wf.triggered_by(&Event::Push { git_ref: GitRef::Branch("main".into()), changed: None }));
    assert!(wf.triggered_by(&Event::Push { git_ref: GitRef::Branch("release/1.2/x".into()), changed: None }));
    assert!(!wf.triggered_by(&Event::Push { git_ref: GitRef::Branch("feature".into()), changed: None }));
    assert!(!wf.triggered_by(&Event::Push { git_ref: GitRef::Tag("v1".into()), changed: None }), "branch filters only: no tags");
    let mr = |files: &[&str]| Event::MergeRequest {
        target_branch: "main".into(),
        action: MergeRequestAction::Opened,
        changed: Some(files.iter().map(|s| s.to_string()).collect()),
    };
    assert!(!wf.triggered_by(&mr(&["docs/index.md"])));
    assert!(wf.triggered_by(&mr(&["docs/index.md", "src/lib.rs"])));
    assert!(wf.triggered_by(&Event::Manual));
    assert!(!wf.triggered_by(&Event::Api));

    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        names(&jobs),
        ["lint", "test", "build (x86_64-unknown-linux-musl)", "build (aarch64-unknown-linux-musl)", "deploy", "report"]
    );
    let job = |n: &str| jobs.iter().find(|j| j.name == n).unwrap();

    let lint = job("lint");
    assert_eq!(lint.image.as_ref().unwrap().name, "python:3.13-slim");
    assert_eq!(lint.runs_on, ["linux"]);
    assert_eq!(lint.timeout_secs, 3600);
    assert!(
        matches!(&lint.steps[0].kind, StepKind::Checkout(c) if c.git_ref == "refs/heads/main" && c.sha == "0123abcd" && c.depth.is_none())
    );
    assert!(matches!(&lint.steps[1].kind, StepKind::Run { shell: Shell::Bash, .. }), "defaults.run.shell");
    assert_eq!(lint.steps[1].name, "Run ruff check .");

    let test = job("test");
    assert_eq!(test.needs, ["lint"]);
    assert_eq!(test.timeout_secs, 1200);
    assert_eq!(test.image.as_ref().unwrap().name, "rust:1.94");
    let env: Vec<_> = test.env.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(env, ["CARGO_TERM_COLOR", "DATABASE_URL"]);
    let db = &test.services[0];
    assert_eq!((db.name.as_str(), db.aliases.as_slice()), ("db", ["db".to_string()].as_slice()));
    let h = db.health.as_ref().unwrap();
    assert_eq!(
        (h.command.as_slice(), h.interval_ms, h.retries),
        (["sh", "-c", "pg_isready -U postgres"].map(String::from).as_slice(), 1000, 30)
    );
    let redis = test.services[1].health.as_ref().unwrap();
    assert_eq!((redis.command[2].as_str(), redis.interval_ms), ("redis-cli ping", 2000));
    // the quick default drops the full-test step; `after:` always runs
    let steps: Vec<_> = test.steps.iter().map(|s| (s.id.as_str(), s.name.as_str(), s.when)).collect();
    assert_eq!(
        steps,
        [("checkout", "Checkout", When::Success), ("step-1", "Test on main", When::Success), ("step-3", "Run echo done", When::Always)]
    );

    let arm = job("build (aarch64-unknown-linux-musl)");
    assert_eq!(arm.needs, ["test"]);
    assert_eq!(arm.runs_on, ["arm64"]);
    assert_eq!(arm.matrix, [("target".to_string(), "aarch64-unknown-linux-musl".to_string())]);
    assert!(matches!(&arm.steps[0].kind, StepKind::Checkout(c) if c.depth == Some(1)));
    assert!(
        matches!(&arm.steps[1].kind, StepKind::Run { script, shell: Shell::Sh } if script.as_plain() == Some("cargo build --release --target aarch64-unknown-linux-musl"))
    );
    assert_eq!(job("build (x86_64-unknown-linux-musl)").runs_on, ["amd64"]);

    let deploy = job("deploy");
    assert_eq!(deploy.needs, ["build (x86_64-unknown-linux-musl)", "build (aarch64-unknown-linux-musl)"]);
    assert_eq!(deploy.when, JobWhen::Manual);
    assert_eq!(deploy.allow_failure, AllowFailure::ExitCodes(vec![3]));
    assert!(matches!(&deploy.steps[1].kind, StepKind::Run { script, .. } if script.as_plain() == Some("./deploy.sh 0123abcd")));

    let report = job("report");
    assert_eq!(report.when, JobWhen::Always);
    assert!(report.steps.iter().all(|s| !matches!(s.kind, StepKind::Checkout(_))));

    // what the server stores and what the runner receives
    let json = serde_json::to_string(test).unwrap();
    assert_eq!(&serde_json::from_str::<PlannedJob>(&json).unwrap(), test);
    let sent = test.clone().into_job(
        forgust_runner_protocol::job::JobId(7),
        3,
        forgust_runner_protocol::job::ProjectRef { id: 1, path: "acme/app".into() },
        "tok".into(),
    );
    assert_eq!(sent.steps.len(), 3);
}

#[test]
fn if_false_skips_the_job_and_what_needs_it() {
    let wf = ok(CI);
    let jobs = plan(&wf, &push("release/2.0")).unwrap();
    // deploy's `if:` is false on this branch; report runs whatever happened
    assert_eq!(names(&jobs)[4..], ["report"]);
    assert!(jobs[4].needs.is_empty());

    let mut c = ctx(Event::Manual, GitRef::Branch("main".into()));
    c.inputs.insert("level".into(), "full".into());
    let jobs = plan(&wf, &c).unwrap();
    assert_eq!(jobs[1].steps.len(), 4, "the full-test step is back");

    c.inputs.insert("level".into(), "huge".into());
    assert!(plan(&wf, &c).unwrap_err().to_string().contains("`huge` is not one of quick, full"));
}

#[test]
fn every_mistake_is_reported_with_its_line() {
    let e = errs(
        r#"on: push
defaults: { image: alpine }
jobs:
  test:
    needz: [build]
    steps:
      - rn: make
  build:
    needs: [tset]
    steps:
      - run: make ${{ ref = 'main' }}
      - uses: actions/checkout
  loop-a: { needs: [loop-b], steps: [{ run: a }] }
  loop-b: { needs: [loop-a], steps: [{ run: b }] }
"#,
    );
    let text = e.to_string();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 7, "{text}");
    assert!(lines[0].starts_with(".forgust/workflows/ci.yml:5:5: jobs.test.needz: unknown key `needz` (did you mean `needs`?)"), "{text}");
    assert!(lines[1].contains(":7:9: jobs.test.steps[0].rn: unknown key `rn` (did you mean `run`?)"), "{text}");
    assert!(lines[2].contains(":7:9: jobs.test.steps[0]: a step needs `run:`"), "{text}");
    assert!(lines[3].contains(":9:12: jobs.build.needs: no job `tset` in this workflow (did you mean `test`?)"), "{text}");
    assert!(lines[4].contains(":11:14: jobs.build.steps[0].run: in `${{ ref = 'main' }}`: `=` is not an operator"), "{text}");
    assert!(lines[5].contains(":12:15: jobs.build.steps[1].uses: `actions/checkout`: add the version"), "{text}");
    assert!(lines[6].contains(":13:3: jobs.loop-a.needs: these jobs need each other: loop-a → loop-b → loop-a"), "{text}");
}

#[test]
fn other_formats_get_a_hint() {
    let e = errs(
        "on: pull_request\nstages: [test]\njobs:\n  t:\n    stage: test\n    script: [make]\n    container: alpine\n    strategy: { matrix: { a: [1] } }\n",
    );
    let text = e.to_string();
    for hint in [
        "unknown event `pull_request`: use `merge_request`",
        "there are no stages: order jobs with `needs:`",
        "`script`: use `steps:`",
        "`container`: use `image:`",
        "`strategy`: write `matrix:` directly on the job",
        "no image: set `image:` on the job",
    ] {
        assert!(text.contains(hint), "missing {hint:?} in:\n{text}");
    }
}

#[test]
fn later_features_are_refused_as_not_supported_yet() {
    // the ADR's example: what doesn't run yet is named
    let e = errs(
        r#"name: CI
on: { push: { branches: [main] } }
permissions: { contents: read }
defaults: { image: "rust:1.94" }
jobs:
  test:
    cache: [{ key: cargo, paths: [target] }]
    steps: [{ run: cargo test }]
    artifacts: { reports: { junit: report.xml, codequality: gl-code-quality.json } }
  deploy:
    environment: { name: production }
    steps: [{ run: ./deploy }]
"#,
    );
    assert!(e.0.iter().all(|e| e.kind == ErrorKind::Unsupported), "{e}");
    let keys: Vec<&str> = e.0.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(keys, ["permissions", "jobs.test.artifacts.reports.codequality"]);
}

#[test]
fn functions_are_action_steps() {
    use forgust_runner_protocol::job::{Action, ActionSource, StepKind};
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  lint:
    steps:
      - id: x
        run: echo "y=1" >> $FORGUST_OUTPUT
      - id: uv
        uses: registry.example.com/functions/setup-uv:1
        with: { version: "${{ vars.UV }}", args: "${{ steps.x.outputs.y }}" }
      - uses: ./.forgust/deploy
      - uses: registry.example.com/functions/tools:2 lint/func.yml
      - uses: docker://alpine:3
        with: { args: "-c 'echo ${{ steps.x.outputs.y }}'", entrypoint: sh }
"#);
    let jobs = plan(&wf, &push("main")).unwrap();
    let actions: Vec<&Action> = jobs[0]
        .steps
        .iter()
        .filter_map(|s| match &s.kind {
            StepKind::Action(a) => Some(a),
            _ => None,
        })
        .collect();
    assert_eq!(
        actions[0].source,
        ActionSource::Oci { reference: "registry.example.com/functions/setup-uv:1".into(), digest: String::new(), file: None }
    );
    // creation-time values are filled in, runtime ones left for the agent
    assert_eq!(actions[0].with[0].name, "version");
    assert_eq!(actions[0].with[1].value.to_string(), "${{ steps.x.outputs.y }}");
    assert_eq!(actions[1].source, ActionSource::Local { path: ".forgust/deploy".into() });
    // another definition in the image: the reference alone is what gets pinned
    assert_eq!(
        actions[2].source,
        ActionSource::Oci {
            reference: "registry.example.com/functions/tools:2".into(),
            digest: String::new(),
            file: Some("lint/func.yml".into())
        }
    );
    assert!(jobs[0].steps.iter().any(|s| s.name == "Run registry.example.com/functions/setup-uv:1"));
    // a Docker action: the server pins its image
    assert_eq!(actions[3].source, ActionSource::Docker { reference: "docker://alpine:3".into(), digest: String::new() });
    assert_eq!(actions[3].with[0].value.to_string(), "-c 'echo ${{ steps.x.outputs.y }}'");
}

#[test]
fn runtime_expressions_are_left_for_the_step_agent() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
env: { TOKEN: "${{ secrets.TOKEN }}", WHERE: "${{ ref }}" }
jobs:
  t:
    steps:
      - id: v
        run: echo "version=1" >> "$FORGUST_OUTPUT"
      - run: echo ${{ steps.v.outputs.version }} ${{ ref }}
        if: steps.v.outputs.version != ''
        env: { V: "${{ steps.v.outputs.version }}-${{ sha }}" }
      - run: echo stopped
        if: ${{ cancelled() }}
    after:
      - run: echo ${{ job.status }}
        if: steps.v.outcome == 'failure'
      - run: ./collect-logs.sh
        if: failure()
      - run: ./report.sh
        if: success()
"#);
    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    let j = &jobs[0];
    // what the server knows is filled in; a variable with a runtime part is the agent's
    assert_eq!(j.env.iter().map(|e| (e.name.as_str(), e.value.as_str())).collect::<Vec<_>>(), [("WHERE", "main")]);
    let [_, v, echo, stopped, after, on_failure, on_success] = j.steps.as_slice() else { panic!("{:?}", j.steps) };
    let token = StepVar { name: "TOKEN".into(), value: Text::Parts(vec![Piece::Expr("secrets.TOKEN".into())]) };
    assert_eq!(j.runtime_env, [token]);
    assert!(v.env.is_empty());
    assert_eq!(
        echo.kind,
        StepKind::Run {
            script: Text::Parts(vec![
                Piece::Text("echo ".into()),
                Piece::Expr("steps.v.outputs.version".into()),
                Piece::Text(" main".into())
            ]),
            shell: Shell::Sh
        }
    );
    assert_eq!(echo.name, "Run echo ${{ steps.v.outputs.version }} main");
    let version = StepVar {
        name: "V".into(),
        value: Text::Parts(vec![Piece::Expr("steps.v.outputs.version".into()), Piece::Text("-0123abcd".into())]),
    };
    assert_eq!(echo.env, [version]);
    assert_eq!((echo.when, echo.condition.as_deref()), (When::Success, Some("steps.v.outputs.version != ''")));
    assert_eq!(stopped.condition.as_deref(), Some("${{ cancelled() }}"));
    assert_eq!((after.when, after.condition.as_deref()), (When::Always, Some("steps.v.outcome == 'failure'")));
    // a status call picks the job's outcome an `after:` step is for
    assert_eq!((on_failure.when, on_failure.condition.as_deref()), (When::Failure, None));
    assert_eq!((on_success.when, on_success.condition.as_deref()), (When::Success, None));

    // checked when the pipeline is created
    let bad = |steps: &str| {
        let wf = ok(&format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  t:\n    steps:\n{steps}"));
        plan(&wf, &push("main")).expect_err("should be refused").to_string()
    };
    let e = bad("      - run: echo ${{ steps.later.outputs.x }}\n      - id: later\n        run: 'true'\n");
    assert!(e.contains("no earlier step of this job has the id `later`"), "{e}");
    assert!(bad("      - id: a\n        run: 'true'\n      - run: echo ${{ steps.a.result }}\n").contains("a step has `outputs.NAME`"));
    assert!(bad("      - run: echo ${{ failure() }}\n").contains("`failure()` is for `if:`"));
    assert!(bad("      - run: echo ${{ runner.name }}\n").contains("`runner` has `os`, `arch`, `temp`"));
    let e = bad("      - id: a\n        run: 'true'\n      - name: ${{ steps.a.outputs.x }}\n        run: 'true'\n");
    assert!(e.contains("is only known while the job runs, and this value is decided when the pipeline is created"), "{e}");
    let wf = ok(
        "on: push\ndefaults: { image: alpine }\nenv: { X: '${{ steps.a.outputs.x }}' }\njobs:\n  t:\n    steps: [{ id: a, run: 'true' }]\n",
    );
    assert!(plan(&wf, &push("main")).unwrap_err().to_string().contains("`steps` can only be read by a step"));
}

#[test]
fn expressions_are_checked_where_they_are_decided() {
    let e = errs(
        "on: push\ndefaults: { image: alpine }\njobs:\n  t:\n    if: ${{ steps.a.outputs.b == 'x' }}\n    runs-on: ${{ env.RUNNER }}\n    steps:\n      - run: x\n        if: ${{ always() && ref == 'main' }}\n",
    );
    let text = e.to_string();
    assert!(
        text.contains(
            ":5:9: jobs.t.if: a job's `if:` is decided when the pipeline is created, and `steps.a.outputs.b` is only known while a job runs"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            ":6:14: jobs.t.runs-on: this value is decided when the pipeline is created, and `env.RUNNER` is only known while the job runs"
        ),
        "{text}"
    );
    assert!(
        text.contains(":9:13: jobs.t.steps[0].if: `ref` is known when the pipeline is created and `always()` only while the job runs"),
        "{text}"
    );

    let wf = ok("on: push\ndefaults: { image: alpine }\njobs:\n  t:\n    steps:\n      - run: echo ${{ matrix.os }}\n");
    let e = plan(&wf, &push("main")).unwrap_err();
    assert!(e.to_string().contains(":6:14: jobs.t.steps[0].run: `matrix.os`: this job has no matrix"), "{e}");
}

#[test]
fn tags_and_other_triggers() {
    let wf = ok("on:\n  push: { tags: ['v*'] }\n  api:\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: x }] }\n");
    assert!(wf.triggered_by(&Event::Push { git_ref: GitRef::Tag("v1.0".into()), changed: None }));
    assert!(!wf.triggered_by(&Event::Push { git_ref: GitRef::Tag("nightly".into()), changed: None }));
    assert!(!wf.triggered_by(&Event::Push { git_ref: GitRef::Branch("main".into()), changed: None }), "tag filters only: no branches");
    assert!(wf.triggered_by(&Event::Api));

    // a bare `on: push` takes branches only; tags come with `on: tag` or tag filters
    let wf_push = ok("on: push\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: x }] }\n");
    assert!(wf_push.triggered_by(&Event::Push { git_ref: GitRef::Branch("main".into()), changed: None }));
    assert!(!wf_push.triggered_by(&Event::Push { git_ref: GitRef::Tag("v1.0".into()), changed: None }), "no tag filters: no tags");
    let wf_both = ok("on: [push, tag]\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: x }] }\n");
    assert!(wf_both.triggered_by(&Event::Push { git_ref: GitRef::Tag("v1.0".into()), changed: None }));

    let after = |name: &str, filter: &str| {
        format!("name: {name}\non:\n  workflow: {filter}\ndefaults: {{ image: alpine }}\njobs:\n  t: {{ steps: [{{ run: x }}] }}\n")
    };
    let mut wf = ok(&after("Deploy", "{ workflows: [CI], conclusions: [success] }"));
    assert!(wf.triggered_by(&Event::Workflow { name: "CI".into(), conclusion: "success".into() }));
    assert!(!wf.triggered_by(&Event::Workflow { name: "CI".into(), conclusion: "failure".into() }));
    assert!(!wf.triggered_by(&Event::Workflow { name: "Docs".into(), conclusion: "success".into() }));
    let e = errs(&after("CI", "{ workflows: [Docs, CI] }")).to_string();
    assert!(e.contains("on.workflow: `CI` is this workflow"), "{e}");
    let e = errs(&after("Deploy", "{ workflows: [CI], conclusions: [passed] }")).to_string();
    assert!(e.contains("unknown conclusion `passed`"), "{e}");
    let e = errs("on: { schedule: [{ cron: '0 3 * *' }] }\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: x }] }\n");
    assert!(e.to_string().contains("a cron line has 5 fields"), "{e}");
    let e = errs(
        "on: { schedule: [{ cron: '0 3 * * *', timezone: Mars/Olympus }] }\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: x }] }\n",
    );
    assert!(e.to_string().contains("unknown time zone"), "{e}");
    let sched = ok(
        "on: { schedule: [{ cron: '0 3 * * *', timezone: Europe/Paris }, '30 1 * * 1'] }\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: x }] }\n",
    );
    assert_eq!(
        sched.on.schedule,
        [
            forgust_workflows::model::Cron { cron: "0 3 * * *".into(), timezone: "Europe/Paris".into() },
            forgust_workflows::model::Cron { cron: "30 1 * * 1".into(), timezone: "UTC".into() },
        ]
    );
    wf.on.schedule = vec![forgust_workflows::model::Cron { cron: "0 3 * * *".into(), timezone: "UTC".into() }];
    assert!(wf.triggered_by(&Event::Schedule { cron: "0 3 * * *".into() }));

    let wf =
        ok("on: [push, tag]\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: 'echo ${{ event }} ${{ github.ref_type }}' }] }\n");
    let r = GitRef::Tag("v2".into());
    let jobs = plan(&wf, &ctx(Event::Push { git_ref: r.clone(), changed: None }, r)).unwrap();
    assert!(matches!(&jobs[0].steps[1].kind, StepKind::Run { script, .. } if script.as_plain() == Some("echo tag tag")));
}

#[test]
fn yaml_errors_and_limits() {
    let e = errs("on: push\njobs:\n  t:\n    steps: [\n");
    assert_eq!(e.0[0].kind, ErrorKind::Yaml);
    assert!(e.to_string().starts_with(".forgust/workflows/ci.yml:"), "{e}");
    let e = errs("on: push\non: tag\n");
    assert!(e.to_string().contains(":2:"), "{e}");
    let e = errs("on: push\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: x }], matrix: { a: [1, 2, 1] } }\n");
    assert!(e.to_string().contains("`1` is listed twice"), "{e}");
}

fn kinds(j: &PlannedJob) -> Vec<(&str, When)> {
    j.steps.iter().map(|s| (s.id.as_str(), s.when)).collect()
}

#[test]
fn artifacts_and_caches_are_transfer_steps() {
    let wf = ok(r#"on: push
defaults: { image: rust }
jobs:
  build:
    matrix: { target: [x86, arm] }
    cache:
      - { key: "cargo-${{ matrix.target }}", paths: [target/, "~/.cargo"], exclude: [target/tmp] }
      - { key: { files: [Cargo.lock], prefix: deps }, paths: [vendor], policy: pull }
    steps: [{ run: cargo build }]
    after: [{ run: echo done }]
    artifacts:
      paths: ["target/${{ matrix.target }}/app"]
      when: always
      expire-in: 1 week
      reports: { junit: [junit.xml], coverage: cobertura.xml, scip: index.scip }
  lint:
    checkout: false
    steps: [{ run: make lint }]
    artifacts: { paths: [lint.txt] }
  test:
    needs: [build, { job: lint, artifacts: false }]
    cache: { paths: [.cache], when: always, policy: push }
    steps: [{ run: make test }]
"#);
    let jobs = plan(&wf, &push("main")).unwrap();
    assert_eq!(names(&jobs), ["build (x86)", "build (arm)", "lint", "test"]);

    let build = &jobs[0];
    assert_eq!(
        kinds(build),
        [
            ("checkout", When::Success),
            ("cache-restore-1", When::Success),
            ("cache-restore-2", When::Success),
            ("step-1", When::Success),
            ("step-2", When::Always),
            ("cache-save-1", When::Success),
            ("artifacts-upload", When::Always),
        ]
    );
    let StepKind::RestoreCache(c) = &build.steps[1].kind else { panic!() };
    assert_eq!(c.key, "cargo-x86");
    assert_eq!(
        (c.files.paths.as_slice(), c.files.exclude.as_slice()),
        (&["target/".to_string(), "~/.cargo".into()][..], &["target/tmp".to_string()][..])
    );
    let StepKind::RestoreCache(c) = &build.steps[2].kind else { panic!() };
    assert_eq!(c.key, "deps", "the server adds the files' hash");
    assert_eq!(build.steps[2].name, "Restore cache deps (Cargo.lock)");
    assert_eq!(build.cache_files, [("cache-restore-2".to_string(), vec!["Cargo.lock".to_string()])], "policy: pull is never saved");
    let StepKind::UploadArtifacts(a) = &build.steps[6].kind else { panic!() };
    assert_eq!(a.archive.as_ref().unwrap().paths, ["target/x86/app"]);
    assert_eq!(a.expire_in.as_deref(), Some("604800s"));
    let reports: Vec<(&str, &[String])> = a.reports.iter().map(|r| (r.file_type.as_str(), r.paths.as_slice())).collect();
    assert_eq!(
        reports,
        [
            ("junit", &["junit.xml".to_string()][..]),
            ("coverage_report", &["cobertura.xml".to_string()][..]),
            ("scip", &["index.scip".to_string()][..])
        ]
    );

    // no checkout: the download comes first; a need without artifacts isn't downloaded
    assert_eq!(kinds(&jobs[2]), [("step-1", When::Success), ("artifacts-upload", When::Success)]);
    let test = &jobs[3];
    assert_eq!(
        kinds(test),
        [("checkout", When::Success), ("artifacts-download", When::Success), ("step-1", When::Success), ("cache-save-1", When::Always)]
    );
    let StepKind::DownloadArtifacts { from } = &test.steps[1].kind else { panic!() };
    let from: Vec<(&str, i64)> = from.iter().map(|f| (f.name.as_str(), f.id)).collect();
    assert_eq!(from, [("build (x86)", 0), ("build (arm)", 0)], "every job of a matrix, ids filled by the server");
    let StepKind::SaveCache(c) = &test.steps[3].kind else { panic!() };
    assert_eq!(c.key, "default");

    // what goes over the wire reads back the same
    let json = serde_json::to_string(&build.steps).unwrap();
    let back: Vec<forgust_runner_protocol::job::Step> = serde_json::from_str(&json).unwrap();
    assert_eq!(back, build.steps);
}

#[test]
fn artifact_and_cache_mistakes() {
    let e = errs(
        r#"on: push
defaults: { image: alpine }
jobs:
  a:
    steps: [{ run: x }]
    artifacts: { paths: [/etc/passwd, ../up], expire-in: soon, when: later }
    cache: { key: { files: [] }, paths: [x], policy: sometimes }
  b:
    needs: [{ job: a, artifacts: maybe }]
    steps: [{ run: x }]
    artifacts: { exclude: [x] }
    cache: [{ key: k }]
"#,
    );
    let text = e.to_string();
    for want in [
        "jobs.a.artifacts.paths[0]: paths are in the workspace",
        "jobs.a.artifacts.paths[1]: paths are in the workspace",
        "jobs.a.artifacts.expire-in: `soon` is not a duration",
        "jobs.a.artifacts.when: unknown `when: later`",
        "jobs.a.cache.key: add `files:`",
        "jobs.a.cache.policy: unknown policy `sometimes`",
        "jobs.b.needs[0].artifacts: expected true or false",
        "jobs.b.artifacts: add `paths:`",
        "jobs.b.artifacts.exclude: `exclude` narrows `paths:`",
        "jobs.b.cache[0]: add `paths:`",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }

    // known once planned: a key that names no file, the same key twice
    let wf = ok(
        "on: push\ndefaults: { image: alpine }\njobs:\n  t:\n    steps: [{ run: x }]\n    cache: [{ key: \"a/b\", paths: [x] }, { key: k, paths: [x] }, { key: k, paths: [y] }]\n",
    );
    let text = plan(&wf, &push("main")).unwrap_err().to_string();
    assert!(text.contains("jobs.t.cache[0].key: `a/b`: a cache key has no `/`"), "{text}");
    assert!(text.contains("jobs.t.cache[2]: another cache of this job has the key `k`"), "{text}");
}

fn steps_of(job: &PlannedJob) -> Vec<(&str, &StepKind)> {
    job.steps.iter().map(|s| (s.id.as_str(), &s.kind)).collect()
}

#[test]
fn github_actions_are_git_action_steps() {
    use forgust_runner_protocol::job::{Action, ActionSource};
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let wf = ok(&format!(
        r#"
on: push
defaults: {{ image: alpine }}
jobs:
  t:
    steps:
      - id: uv
        uses: astral-sh/setup-uv@v6
        with: {{ version: "${{{{ vars.DEPLOY }}}}" }}
      - uses: aws-actions/configure/ec2@{sha}
      - uses: https://code.example.com/group/sub/tools//lint/rust@v1
"#
    ));
    let jobs = plan(&wf, &push("main")).unwrap();
    let sources: Vec<&ActionSource> = jobs[0]
        .steps
        .iter()
        .filter_map(|s| match &s.kind {
            StepKind::Action(Action { source, .. }) => Some(source),
            _ => None,
        })
        .collect();
    assert_eq!(
        sources,
        [
            &ActionSource::Git { reference: "astral-sh/setup-uv@v6".into(), sha: String::new(), path: None },
            // a commit is already pinned
            &ActionSource::Git { reference: format!("aws-actions/configure/ec2@{sha}"), sha: sha.into(), path: Some("ec2".into()) },
            &ActionSource::Git {
                reference: "https://code.example.com/group/sub/tools//lint/rust@v1".into(),
                sha: String::new(),
                path: Some("lint/rust".into())
            },
        ]
    );
    let uv = jobs[0].steps.iter().find(|s| s.id == "uv").unwrap();
    let StepKind::Action(a) = &uv.kind else { panic!() };
    assert_eq!((a.with[0].name.as_str(), a.with[0].value.as_plain()), ("version", Some("yes")));
    assert_eq!(uv.name, "Run astral-sh/setup-uv@v6");
}

#[test]
fn checkout_and_cache_are_the_runner_s_own_steps() {
    let wf = ok(r#"
on: push
defaults: { image: rust }
jobs:
  t:
    steps:
      - uses: actions/checkout@v4
        with: { fetch-depth: 0, persist-credentials: false }
      - id: deps
        uses: actions/cache@v4
        with:
          key: ${{ runner.os }}-cargo-${{ hashFiles('**/Cargo.lock', '!vendor/**') }}
          restore-keys: |
            ${{ runner.os }}-cargo-
            ${{ runner.os }}-
          path: |
            target
            !target/tmp
      - run: cargo test
      - uses: actions/cache/save@v4
        with: { key: "tools-${{ vars.DEPLOY }}", path: tools }
"#);
    let jobs = plan(&wf, &push("main")).unwrap();
    let steps = steps_of(&jobs[0]);
    let ids: Vec<&str> = steps.iter().map(|(id, _)| *id).collect();
    // no implicit checkout: the step is where the workflow put it; the save after every step
    assert_eq!(ids, ["step-1", "deps", "step-3", "step-4", "deps-save"]);
    let StepKind::Checkout(c) = steps[0].1 else { panic!("{:?}", steps[0]) };
    assert_eq!((c.depth, c.sha.as_str()), (None, "0123abcd"));
    let (StepKind::RestoreCache(r), StepKind::SaveCache(s)) = (steps[1].1, steps[4].1) else { panic!() };
    // the save takes no fallbacks
    assert_eq!((&r.key, &r.files), (&s.key, &s.files));
    assert_eq!(r.key, "Linux-cargo");
    assert_eq!(r.fallback_keys, ["Linux-cargo-", "Linux-"]);
    assert!(s.fallback_keys.is_empty());
    // as on GitHub, the save is skipped after a hit on its own key
    let condition = |i: usize| jobs[0].steps[i].condition.as_deref();
    assert_eq!((condition(1), condition(4)), (None, Some("steps.deps.outputs.cache-hit != 'true'")));
    assert_eq!((r.files.paths.as_slice(), r.files.exclude.as_slice()), (&["target".to_string()][..], &["target/tmp".to_string()][..]));
    // the server adds the hash of Cargo.lock to both
    assert_eq!(
        jobs[0].cache_files,
        [
            ("deps".to_string(), vec!["**/Cargo.lock".to_string(), "!vendor/**".to_string()]),
            ("deps-save".to_string(), vec!["**/Cargo.lock".to_string(), "!vendor/**".to_string()])
        ]
    );
    let StepKind::SaveCache(tools) = steps[3].1 else { panic!() };
    assert_eq!(tools.key, "tools-yes");
    // `actions/cache/save` always saves
    assert_eq!(condition(3), None);
    assert_eq!(jobs[0].steps[4].when, When::Success);

    // so does `cache:`, as on GitLab
    let wf =
        ok("on: push\ndefaults: { image: alpine }\njobs:\n  t:\n    cache: { key: deps, paths: [deps] }\n    steps: [{ run: make }]\n");
    let jobs = plan(&wf, &push("main")).unwrap();
    let saves: Vec<Option<&str>> =
        jobs[0].steps.iter().filter(|s| matches!(s.kind, StepKind::SaveCache(_))).map(|s| s.condition.as_deref()).collect();
    assert_eq!(saves, [None]);

    // the default depth is GitHub's: 1
    let wf = ok("on: push\ndefaults: { image: alpine }\njobs:\n  t:\n    steps: [{ uses: actions/checkout@v4 }]\n");
    let jobs = plan(&wf, &push("main")).unwrap();
    assert!(matches!(&jobs[0].steps[0].kind, StepKind::Checkout(c) if c.depth == Some(1)));
}

#[test]
fn artifacts_go_by_name_from_the_needed_jobs() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  build:
    matrix: { target: [x86, arm] }
    steps:
      - run: make
      - uses: actions/upload-artifact@v4
        with: { name: "bin-${{ matrix.target }}", path: "out/${{ matrix.target }}", retention-days: 3 }
      - uses: actions/upload-artifact@v4
        if: always()
        with: { name: logs, path: logs }
  docs:
    steps:
      - run: make docs
      - uses: actions/upload-artifact@v4
        with: { path: site }
  test:
    needs: [build, docs]
    steps:
      - uses: actions/download-artifact@v4
        with: { name: bin-arm }
      - uses: actions/download-artifact@v4
"#);
    let e = plan(&wf, &push("main")).unwrap_err();
    // one archive a job: its uploads go when the job ends, with one `if:`
    assert!(e.to_string().contains("its uploads need the same `if:`"), "{e}");

    let wf = ok(&wf_src_without_logs());
    let jobs = plan(&wf, &push("main")).unwrap();
    let build_arm = jobs.iter().find(|j| j.name == "build (arm)").unwrap();
    let up = build_arm.steps.iter().find_map(|s| match &s.kind {
        StepKind::UploadArtifacts(a) => Some(a),
        _ => None,
    });
    let up = up.expect("an upload when the job ends");
    assert_eq!(up.archive.as_ref().unwrap().paths, ["out/arm"]);
    assert_eq!(up.expire_in.as_deref(), Some("3 days"));
    let test = jobs.iter().find(|j| j.name == "test").unwrap();
    let froms: Vec<Vec<&str>> = test
        .steps
        .iter()
        .filter_map(|s| match &s.kind {
            StepKind::DownloadArtifacts { from } => Some(from.iter().map(|f| f.name.as_str()).collect()),
            _ => None,
        })
        .collect();
    // by name: the one leg that uploaded it; without: every needed job's
    assert_eq!(froms, [vec!["build (arm)"], vec!["build (x86)", "build (arm)", "docs"]]);

    // a name no needed job uploads
    let wf = ok(
        "on: push\ndefaults: { image: alpine }\njobs:\n  a:\n    steps: [{ uses: actions/upload-artifact@v4, with: { name: x, path: x } }]\n  b:\n    needs: [a]\n    steps: [{ uses: actions/download-artifact@v4, with: { name: y } }]\n",
    );
    let e = plan(&wf, &push("main")).unwrap_err();
    assert!(e.to_string().contains("no job this one needs uploads an artifact named `y`"), "{e}");
}

fn wf_src_without_logs() -> String {
    r#"
on: push
defaults: { image: alpine }
jobs:
  build:
    matrix: { target: [x86, arm] }
    steps:
      - run: make
      - uses: actions/upload-artifact@v4
        with: { name: "bin-${{ matrix.target }}", path: "out/${{ matrix.target }}", retention-days: 3 }
  docs:
    steps:
      - run: make docs
      - uses: actions/upload-artifact@v4
        with: { path: site }
  test:
    needs: [build, docs]
    steps:
      - uses: actions/download-artifact@v4
        with: { name: bin-arm }
      - uses: actions/download-artifact@v4
"#
    .into()
}

#[test]
fn what_a_shim_can_t_do_is_refused_by_name() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  t:
    steps:
      - uses: actions/checkout@v4
        with: { ref: main, submodules: true }
      - uses: actions/cache@v4
        with: { key: k, path: "~/.cargo" }
      - uses: actions/cache@v4
        with: { key: "${{ hashFiles('../Cargo.lock') }}", path: target, restore-keys: "${{ hashFiles('Cargo.lock') }}" }
      - uses: actions/checkout@v4
        env: { X: "1" }
      - uses: actions/upload-artifact@v4
        if: env.X == 'z'
        with: { path: x }
      - uses: actions/download-artifact@v4
        with: { path: elsewhere, merge-multiple: true }
"#);
    let e = plan(&wf, &push("main")).unwrap_err().to_string();
    for want in [
        "input `ref` of `actions/checkout` isn't supported yet",
        "workspace paths or patterns written out, e.g. `hashFiles('**/Cargo.lock')`",
        "`env:` changes nothing for `actions/checkout`",
        "its `if:` may be `success()`, `failure()` or `always()` only",
        "input `merge-multiple` of `actions/download-artifact` isn't supported yet",
    ] {
        assert!(e.contains(want), "{want}\n{e}");
    }
    let wf = ok(
        "on: push\ndefaults: { image: alpine }\njobs:\n  t:\n    steps: [{ uses: actions/cache@v4, with: { key: k, path: \"~/.cargo\" } }]\n",
    );
    let e = plan(&wf, &push("main")).unwrap_err().to_string();
    assert!(e.contains("`~/.cargo` in `path` of `actions/cache`: only files of the workspace are kept"), "{e}");
    let wf = ok(
        "on: push\ndefaults: { image: alpine }\njobs:\n  t:\n    steps: [{ uses: actions/download-artifact@v4, with: { path: out } }]\n",
    );
    let e = plan(&wf, &push("main")).unwrap_err().to_string();
    assert!(e.contains("artifacts are unpacked where they were"), "{e}");
}

#[test]
fn runs_on_labels_can_stand_for_an_image() {
    let src = "on: push\njobs:\n  t:\n    runs-on: [ubuntu-latest, gpu]\n    steps: [{ run: make }]\n  u:\n    runs-on: ubuntu-latest\n    image: rust\n    steps: [{ run: make }]\n";
    let wf = ok(src);
    let mut c = push("main");
    c.runs_on_images.insert("ubuntu-latest".into(), "buildpack-deps:noble".into());
    let jobs = plan(&wf, &c).unwrap();
    // the alias picks the image and is no runner tag; other labels stay tags
    assert_eq!(
        (jobs[0].image.as_ref().unwrap().name.as_str(), jobs[0].runs_on.as_slice()),
        ("buildpack-deps:noble", &["gpu".to_string()][..])
    );
    // with `image:` the alias supplies nothing: it stays a tag, so only a
    // runner that carries it takes the job
    assert_eq!((jobs[1].image.as_ref().unwrap().name.as_str(), jobs[1].runs_on.as_slice()), ("rust", &["ubuntu-latest".to_string()][..]));
    // only the alias that supplies the image is dropped
    let two = ok("on: push\njobs:\n  t:\n    runs-on: [ubuntu-latest, ubuntu-22.04]\n    steps: [{ run: make }]\n");
    c.runs_on_images.insert("ubuntu-22.04".into(), "buildpack-deps:jammy".into());
    let jobs = plan(&two, &c).unwrap();
    assert_eq!(
        (jobs[0].image.as_ref().unwrap().name.as_str(), jobs[0].runs_on.as_slice()),
        ("buildpack-deps:noble", &["ubuntu-22.04".to_string()][..])
    );
    // without the alias the job has no image: a host runner with all its tags runs it
    let jobs = plan(&wf, &push("main")).unwrap();
    assert_eq!((jobs[0].image.as_ref(), jobs[0].runs_on.as_slice()), (None, &["ubuntu-latest".to_string(), "gpu".to_string()][..]));
    // services need an image
    let svc = ok("on: push\njobs:\n  t:\n    runs-on: [bench]\n    services: { db: { image: postgres } }\n    steps: [{ run: make }]\n");
    let mut c = push("main");
    c.runs_on_images.insert("ubuntu-24.04".into(), "buildpack-deps:noble".into());
    let e = plan(&svc, &c).unwrap_err().to_string();
    assert!(e.contains("services need an image: set `image:`, or a `runs-on` label this instance maps to one (`ubuntu-24.04`)"), "{e}");
    // tags that render empty leave none: an error, not a job for any host runner
    let empty = ok("on: push\njobs:\n  t:\n    matrix: { os: [''] }\n    runs-on: ['${{ matrix.os }}']\n    steps: [{ run: make }]\n");
    let e = plan(&empty, &push("main")).unwrap_err().to_string();
    assert!(e.contains("no image, and no `runs-on` tags of a host runner"), "{e}");
    // no image and no tags is still a parse error: never a job that forgot its image
    assert!(errs("on: push\njobs:\n  t:\n    steps: [{ run: make }]\n").to_string().contains("no image"));
}

#[test]
fn a_cache_falls_back_to_older_keys() {
    let wf = ok(r#"
on: push
defaults: { image: rust }
jobs:
  t:
    cache:
      - key: { files: ["**/Cargo.lock", "!fuzz/**"], prefix: "cargo-${{ github.ref_name }}" }
        paths: [target]
        fallback-keys: ["cargo-${{ github.ref_name }}-", cargo-main-]
    steps: [{ run: cargo test }]
"#);
    let jobs = plan(&wf, &push("main")).unwrap();
    let steps = steps_of(&jobs[0]);
    let restore = steps.iter().find_map(|(_, k)| match k {
        StepKind::RestoreCache(c) => Some(c),
        _ => None,
    });
    let save = steps.iter().find_map(|(_, k)| match k {
        StepKind::SaveCache(c) => Some(c),
        _ => None,
    });
    let (restore, save) = (restore.unwrap(), save.unwrap());
    assert_eq!(restore.key, "cargo-main");
    assert_eq!(restore.fallback_keys, ["cargo-main-", "cargo-main-"]);
    assert!(save.fallback_keys.is_empty());
    assert!(jobs[0].cache_files.iter().all(|(_, f)| f == &["**/Cargo.lock".to_string(), "!fuzz/**".to_string()]));

    // a fallback is a start of a key: never empty, never a path
    for (bad, said) in [("\"\"", "a fallback key is empty"), ("a/b", "a cache key has no `/`")] {
        let wf = ok(&format!(
            "on: push\ndefaults: {{ image: alpine }}\njobs:\n  t:\n    cache: [{{ key: k, paths: [t], fallback-keys: [{bad}] }}]\n    steps: [{{ run: x }}]\n"
        ));
        let e = plan(&wf, &push("main")).unwrap_err();
        assert!(e.to_string().contains(said), "{said}: {e}");
    }
    let e = errs(
        "on: push\ndefaults: { image: alpine }\njobs:\n  t:\n    cache: [{ key: { files: [\"!/etc/x\"] }, paths: [t] }]\n    steps: [{ run: x }]\n",
    );
    assert!(e.to_string().contains("files to hash are in the workspace"), "{e}");
}

#[test]
fn job_outputs_are_read_by_the_jobs_that_need_them() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  build:
    outputs: { version: "${{ steps.v.outputs.version }}", sha: "${{ sha }}" }
    steps:
      - id: v
        run: echo "version=1.2.3" >> "$FORGUST_OUTPUT"
  test:
    needs: [build]
    env: { VERSION: "${{ needs.build.outputs.version }}" }
    steps:
      - run: echo ${{ needs.build.result }}
"#);
    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    let build = jobs.iter().find(|j| j.name == "build").unwrap();
    let outputs: Vec<&str> = build.outputs.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(outputs, ["version", "sha"]);
    // what's known now is filled in; a step's output is left for the agent
    assert_eq!(build.outputs[1].value, forgust_runner_protocol::job::Text::Plain("0123abcd".into()));
    assert!(matches!(build.outputs[0].value, forgust_runner_protocol::job::Text::Parts(_)));
    let test = jobs.iter().find(|j| j.name == "test").unwrap();
    assert_eq!(test.runtime_env.len(), 1, "read once the job runs: {test:?}");
    assert_eq!(
        build
            .clone()
            .into_job(
                forgust_runner_protocol::job::JobId(1),
                1,
                forgust_runner_protocol::job::ProjectRef { id: 1, path: "acme/app".into() },
                "t".into()
            )
            .outputs
            .len(),
        2
    );

    // only a job it needs, and an output that job declares
    let refused = |src: &str| plan(&ok(src), &push("main")).expect_err("refused").to_string();
    let e = refused(
        "on: push\ndefaults: { image: alpine }\njobs:\n  a: { steps: [{ run: x }] }\n  b: { steps: [{ run: \"echo ${{ needs.a.outputs.v }}\" }] }\n",
    );
    assert!(e.contains("doesn't need `a`"), "{e}");
    let e = refused(
        "on: push\ndefaults: { image: alpine }\njobs:\n  a: { steps: [{ run: x }] }\n  b: { needs: [a], steps: [{ run: \"echo ${{ needs.a.outputs.v }}\" }] }\n",
    );
    assert!(e.contains("no output `v`"), "{e}");
    // an output reads only the job's own steps
    let e = refused(
        "on: push\ndefaults: { image: alpine }\njobs:\n  a: { outputs: { v: \"${{ steps.nope.outputs.x }}\" }, steps: [{ run: x }] }\n",
    );
    assert!(e.contains("`nope`"), "{e}");
}

#[test]
fn environments_and_id_tokens() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  deploy:
    environment: { name: "review/${{ ref }}", url: "https://${{ ref }}.example.com", on-stop: stop, auto-stop-in: 1 week, deployment-tier: staging }
    id-tokens: { CLOUD_TOKEN: { aud: https://cloud.example }, VAULT_TOKEN: { aud: [vault, other] } }
    steps: [{ run: ./deploy }]
  stop:
    environment: { name: "review/${{ ref }}", action: stop }
    when: manual
    steps: [{ run: ./teardown }]
  docs:
    environment: docs
    steps: [{ run: ./publish }]
"#);
    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    let job = |n: &str| jobs.iter().find(|j| j.name == n).unwrap();
    let env = job("deploy").environment.as_ref().unwrap();
    assert_eq!((env.name.as_str(), env.url.as_deref(), env.action.as_str()), ("review/main", Some("https://main.example.com"), "start"));
    assert_eq!(
        (env.on_stop.as_deref(), env.auto_stop_in.as_deref(), env.deployment_tier.as_deref()),
        (Some("stop"), Some("1 week"), Some("staging"))
    );
    assert_eq!(
        job("deploy").id_tokens,
        [
            ("CLOUD_TOKEN".to_string(), vec!["https://cloud.example".to_string()]),
            ("VAULT_TOKEN".into(), vec!["vault".into(), "other".into()])
        ]
    );
    assert_eq!(job("stop").environment.as_ref().unwrap().action, "stop");
    assert_eq!(job("docs").environment.as_ref().unwrap().name, "docs");

    let refused =
        |job: &str| errs(&format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  d:\n    steps: [{{ run: x }}]\n{job}")).to_string();
    assert!(refused("    environment: { url: https://x }\n").contains("`name`"));
    assert!(refused("    environment: { name: p, action: deploy }\n").contains("unknown `deploy`"));
    assert!(refused("    environment: { name: p, on-stop: gone }\n").contains("no job `gone`"));
    assert!(refused("    environment: { name: p, on-stop: d }\n").contains("must stop this environment"));
    assert!(refused("    environment: { name: p, on_stop: d }\n").contains("on-stop"));
    assert!(refused("    id-tokens: { TOKEN: {} }\n").contains("aud"));
    assert!(refused("    id-tokens: { 1TOKEN: { aud: x } }\n").contains("variable name"));
}

#[test]
fn pages_and_releases() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  site:
    pages: true
    steps: [{ run: make site }]
  docs:
    pages: { publish: build/html }
    artifacts: { paths: [build/html/], expire-in: 1 day }
    steps: [{ run: make docs }]
  publish:
    release:
      tag-name: "v1.0-${{ sha }}"
      name: Release ${{ ref }}
      description: Built by CI
      assets: { links: [{ name: binary, url: "https://dl.example/${{ sha }}", link-type: package }] }
    steps: [{ run: make }]
"#);
    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    let job = |n: &str| jobs.iter().find(|j| j.name == n).unwrap();
    assert_eq!(job("site").pages.as_deref(), Some("public"));
    let uploads = |j: &PlannedJob| {
        j.steps
            .iter()
            .find_map(|s| match &s.kind {
                StepKind::UploadArtifacts(a) => a.archive.as_ref().map(|p| p.paths.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    assert_eq!(uploads(job("site")), ["public"], "the site's folder is kept with the artifacts");
    assert_eq!(job("docs").pages.as_deref(), Some("build/html"));
    assert_eq!(uploads(job("docs")), ["build/html/"], "already there: not twice");
    let r = job("publish").release.as_ref().unwrap();
    assert_eq!(
        (r.tag_name.as_str(), r.name.as_deref(), r.description.as_deref()),
        ("v1.0-0123abcd", Some("Release main"), Some("Built by CI"))
    );
    assert_eq!((r.links[0].url.as_str(), r.links[0].link_type.as_deref()), ("https://dl.example/0123abcd", Some("package")));

    let refused =
        |job: &str| errs(&format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  d:\n    steps: [{{ run: x }}]\n{job}")).to_string();
    assert!(refused("    release: { name: x }\n").contains("tag-name"));
    assert!(refused("    release: { tag_name: v1 }\n").contains("`tag-name`"));
    assert!(refused("    pages: { publish: ../x }\n").contains("folder of the workspace"));
    assert!(refused("    release: { tag-name: \"${{ steps.a.outputs.v }}\" }\n").contains("only known while the job runs"));
}

#[test]
fn concurrency_groups() {
    let wf = ok(r#"
on: push
concurrency: { group: "ci-${{ ref }}", cancel-in-progress: true }
defaults: { image: alpine }
jobs:
  deploy:
    concurrency: "deploy-${{ ref }}"
    steps: [{ run: ./deploy }]
  docs:
    concurrency: { group: docs, cancel-in-progress: true }
    steps: [{ run: ./docs }]
"#);
    assert_eq!(forgust_workflows::plan::concurrency(&wf, &push("main")).unwrap(), Some(("ci-main".into(), true)));
    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    let group = |n: &str| jobs.iter().find(|j| j.name == n).unwrap().resource_group.clone();
    assert_eq!((group("deploy"), group("docs")), (Some("deploy-main".into()), Some("docs".into())));
    let cancels = |n: &str| jobs.iter().find(|j| j.name == n).unwrap().cancel_in_progress;
    assert_eq!((cancels("deploy"), cancels("docs")), (false, true), "asked for on the job, not taken from the workflow");
    let plain = ok("on: push\nconcurrency: deploy\ndefaults: { image: alpine }\njobs:\n  a: { steps: [{ run: x }] }\n");
    assert_eq!(forgust_workflows::plan::concurrency(&plain, &push("main")).unwrap(), Some(("deploy".into(), false)));

    let refused =
        |job: &str| errs(&format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  d:\n    steps: [{{ run: x }}]\n{job}")).to_string();
    assert!(refused("    concurrency: { cancel-in-progress: true }\n").contains("add the `group`"));
    assert!(refused("    concurrency: { group: g, cancel_in_progress: true }\n").contains("write `cancel-in-progress`"));
    // `github.head_ref` is a merge request's: a push would share one group with every branch's
    let wf = ok("on: push\ndefaults: { image: alpine }\njobs:\n  d: { concurrency: '${{ github.head_ref }}', steps: [{ run: x }] }\n");
    assert!(plan(&wf, &push("main")).unwrap_err().to_string().contains("the group's name is empty here"));
    let wf = ok("on: push\nconcurrency: '${{ github.head_ref }}'\ndefaults: { image: alpine }\njobs:\n  d: { steps: [{ run: x }] }\n");
    let refused_group = forgust_workflows::plan::concurrency(&wf, &push("main")).unwrap_err().to_string();
    assert!(refused_group.contains("the group's name is empty here"), "{refused_group}");
    assert!(refused("    resource_group: production\n").contains("concurrency: { group: NAME }"));
    assert!(refused("    interruptible: true\n").contains("cancel-in-progress"));
    assert!(refused("    concurrency: { cancel: true }\n").contains("`group`"));
}

#[test]
fn a_workflow_s_if_decides_whether_it_makes_a_pipeline() {
    let src = |cond: &str| {
        format!(
            "on: [push, manual]\nif: {cond}\nconcurrency: '${{{{ github.head_ref }}}}'\ndefaults: {{ image: alpine }}\njobs:\n  a: {{ steps: [{{ run: x }}] }}\n  b: {{ if: always(), steps: [{{ run: x }}] }}\n"
        )
    };
    let wf = ok(&src("github.ref_name == 'main' && vars.DEPLOY == 'yes'").replace("concurrency: '${{ github.head_ref }}'\n", ""));
    assert_eq!(names(&plan(&wf, &push("main")).unwrap()), ["a", "b"]);
    assert!(plan(&wf, &push("feature")).unwrap().is_empty(), "a job's `always()` too");
    assert!(plan(&ok(&src("false")), &push("main")).unwrap().is_empty());
    // decided first: a group it would have no name for is no error
    let group = |cond: &str| forgust_workflows::plan::concurrency(&ok(&src(cond)), &push("main"));
    assert_eq!(group("${{ github.head_ref != '' }}").unwrap(), None);
    assert!(group("true").is_err());

    // skipped, it isn't asked for its inputs, unless its `if:` reads them
    let asks = |cond: &str| {
        let wf = ok(&format!(
            "on: {{ manual: {{ inputs: {{ v: {{ required: true }} }} }} }}\nif: {cond}\ndefaults: {{ image: alpine }}\njobs:\n  a: {{ steps: [{{ run: x }}] }}\n"
        ));
        plan(&wf, &ctx(Event::Manual, GitRef::Branch("feature".into())))
    };
    assert!(asks("github.ref_name == 'main'").unwrap().is_empty());
    for cond in ["github.ref_name == 'feature'", "inputs.v == 'x'"] {
        assert!(asks(cond).unwrap_err().to_string().contains("input `v` is required"), "{cond}");
    }

    for (cond, says) in [
        ("success()", "a workflow's `if:` is decided when the pipeline is created, and `success()`"),
        ("always()", "a workflow's `if:` is decided"),
        ("env.X == 'y'", "a workflow's `if:` is decided"),
        ("secrets.X != ''", "a workflow's `if:` is decided"),
        ("nope.x == 'y'", "nope"),
    ] {
        let e = errs(&src(cond)).to_string();
        assert!(e.contains(":2:5: if: ") && e.contains(says), "{cond}: {e}");
    }
    let e = match parse(&src("matrix.os == 'x'"), FILE) {
        Ok(wf) => plan(&wf, &push("main")).expect_err("no matrix here"),
        Err(e) => e,
    };
    assert!(e.to_string().contains("matrix"), "{e}");
    assert!(errs("on: push\nrules: []\njobs: {}\n").to_string().contains("`if:`"));
}

#[test]
fn a_job_s_exists_looks_through_the_commit_s_files() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  image: { exists: Dockerfile, steps: [{ run: x }] }
  docs: { exists: ["docs/**", "!docs/old/**"], steps: [{ run: x }] }
  push: { needs: image, steps: [{ run: x }] }
  report: { needs: [{ job: image, optional: true }], steps: [{ run: x }] }
  main: { exists: Dockerfile, if: "github.ref_name == 'main'", steps: [{ run: x }] }
  any: { steps: [{ run: x }] }
"#);
    let of = |branch: &str, files: &[&str]| {
        let mut c = push(branch);
        c.files = Ok(files.iter().map(|f| f.to_string()).collect());
        let mut n: Vec<String> = plan(&wf, &c).unwrap().into_iter().map(|j| j.name).collect();
        n.sort();
        n.join(" ")
    };
    assert_eq!(of("main", &["src/main.rs", "sub/Dockerfile", "docs/old/a.md"]), "any report", "from the root; `!` leaves out");
    assert_eq!(of("main", &["Dockerfile", "docs/a.md"]), "any docs image main push report");
    assert_eq!(of("dev", &["Dockerfile"]), "any image push report", "its `if:` too");
    // files that can't be listed are no reason to leave a job out in silence
    let mut c = push("main");
    c.files = Err("the commit has more than 5 files".into());
    assert!(plan(&wf, &c).unwrap_err().to_string().contains("jobs.image.exists: the commit has more than 5 files"));
    assert!(plan(&wf, &push("main")).is_err());

    for (exists, says) in [
        ("[]", "name a file"),
        ("['!a']", "name a file"),
        ("''", "an empty pattern"),
        ("['a[']", "not a valid pattern"),
        ("./Dockerfile", "from the repository's root"),
        ("/Dockerfile", "from the repository's root"),
        ("docker/", "write `docker/**`"),
        ("'${{ ref }}.txt'", "written out"),
    ] {
        let src = format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  a:\n    exists: {exists}\n    steps: [{{ run: x }}]\n");
        let e = errs(&src).to_string();
        assert!(e.contains(says), "{exists}: {e}");
    }
    // dotfiles are files like others
    ok("on: push\ndefaults: { image: alpine }\njobs:\n  a: { exists: .eslintrc, steps: [{ run: x }] }\n");
}

#[test]
fn an_image_s_pull_policy_and_platform() {
    use forgust_runner_protocol::job::PullPolicy;
    let wf = ok(r#"
on: push
defaults: { image: { name: alpine, pull-policy: always } }
jobs:
  a: { steps: [{ run: x }] }
  b:
    matrix: { arch: [amd64, arm/v7] }
    image: { name: rust, platform: "linux/${{ matrix.arch }}" }
    services:
      db: { image: { name: postgres, platform: linux/arm64, pull-policy: never } }
      plain: valkey
    steps: [{ run: x }]
"#);
    let jobs = plan(&wf, &push("main")).unwrap();
    let options = |i: &forgust_runner_protocol::job::Image| (i.pull_policy, i.platform.clone());
    let image = |n: usize| options(jobs[n].image.as_ref().unwrap());
    assert_eq!(image(0), (Some(PullPolicy::Always), None));
    assert_eq!((image(1), image(2)), ((None, Some("linux/amd64".into())), (None, Some("linux/arm/v7".into()))));
    assert_eq!(options(&jobs[1].services[0].image), (Some(PullPolicy::Never), Some("linux/arm64".into())));
    assert!(!jobs[1].services[1].image.has_options());

    let src = |image: &str| format!("on: push\njobs:\n  a:\n    image: {{ name: x, {image} }}\n    steps: [{{ run: x }}]\n");
    assert!(errs(&src("pull-policy: sometimes")).to_string().contains("`sometimes` is not a pull policy: `always`"));
    assert!(errs(&src("pull_policy: always")).to_string().contains("write `pull-policy`"));
    let e = errs(&src("platform: arm64")).to_string();
    assert!(e.contains(":4:") && e.contains("`arm64` is not a platform: linux/amd64, linux/arm64"), "{e}");
}

#[test]
fn matrix_nodes_count_the_planned_jobs() {
    let wf = ok(
        "on: push\ndefaults: { image: alpine }\njobs:\n  t:\n    matrix: { shard: [1, 2, 3] }\n    if: ${{ matrix.shard != 2 }}\n    steps: [{ run: x }]\n",
    );
    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jobs.iter().map(|j| j.node).collect::<Vec<_>>(), [Some((1, 2)), Some((2, 2))], "shard 2 isn't planned");
}

#[test]
fn fail_fast_is_asked_for_on_the_matrix() {
    let planned = |matrix: &str| {
        let wf = ok(&format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  t:\n    matrix: {matrix}\n    steps: [{{ run: x }}]\n"));
        let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
        jobs.iter().map(|j| (j.name.clone(), j.fail_fast)).collect::<Vec<_>>()
    };
    let named = |on: bool| vec![("t (1)".to_owned(), on), ("t (2)".to_owned(), on)];
    assert_eq!(planned("{ shard: [1, 2], fail-fast: true }"), named(true), "no axis of its own");
    assert_eq!(planned("{ shard: [1, 2], fail-fast: false }"), named(false));
    assert_eq!(planned("{ shard: [1, 2] }"), named(false), "off unless asked for");

    let refused = |matrix: &str| {
        errs(&format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  t:\n    matrix: {matrix}\n    steps: [{{ run: x }}]\n"))
            .to_string()
    };
    assert!(refused("{ shard: [1, 2], fail_fast: true }").contains("write `fail-fast`"));
    assert!(refused("{ shard: [1, 2], fail-fast: [1] }").contains("fail-fast"));
    assert!(refused("{ fail-fast: true }").contains("at least one axis"));
    assert!(refused("{ shard: [1, 2], max-parallel: 1 }").contains("max-parallel"));
}

#[test]
fn optional_needs() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  docs:
    if: ${{ ref == 'release' }}
    steps: [{ run: make docs }]
  lint: { steps: [{ run: make lint }] }
  publish:
    needs: [lint, { job: docs, optional: true }]
    steps: [{ run: make publish }]
  strict:
    needs: [docs]
    steps: [{ run: x }]
"#);
    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    // docs isn't planned: publish runs without it, strict is skipped
    assert_eq!(names(&jobs), ["lint", "publish"]);
    assert_eq!(jobs[1].needs, ["lint"]);
    let jobs = plan(&wf, &push("release")).unwrap_or_else(|e| panic!("{e}"));
    let publish = jobs.iter().find(|j| j.name == "publish").unwrap();
    assert_eq!(publish.needs, ["lint", "docs"], "when docs runs, publish waits for it");
}

#[test]
fn a_download_from_an_optional_need_left_out() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  build:
    if: ${{ ref == 'release' }}
    steps: [{ run: make }, { uses: actions/upload-artifact@v4, with: { name: bin, path: out } }]
  deploy:
    needs: [{ job: build, optional: true }]
    steps: [{ uses: actions/download-artifact@v4, with: { name: bin } }, { run: ./deploy }]
"#);
    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(names(&jobs), ["deploy"]);
    assert!(!jobs[0].steps.iter().any(|s| matches!(s.kind, StepKind::DownloadArtifacts { .. })), "nothing to download");
    let jobs = plan(&wf, &push("release")).unwrap_or_else(|e| panic!("{e}"));
    assert!(jobs[1].steps.iter().any(|s| matches!(s.kind, StepKind::DownloadArtifacts { .. })));
}

#[test]
fn manual_confirmation() {
    let wf = ok(
        "on: push\ndefaults: { image: alpine }\njobs:\n  deploy: { when: manual, manual-confirmation: Deploy to production?, steps: [{ run: x }] }\n",
    );
    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(jobs[0].manual_confirmation.as_deref(), Some("Deploy to production?"));
    let e = errs("on: push\ndefaults: { image: alpine }\njobs:\n  deploy: { manual-confirmation: Sure?, steps: [{ run: x }] }\n");
    assert!(e.to_string().contains("add `when: manual`"), "{e}");
}

#[test]
fn submodules() {
    use forgust_runner_protocol::job::Submodules;
    let checkout = |src: &str| {
        let jobs = plan(&ok(src), &push("main")).unwrap_or_else(|e| panic!("{e}"));
        jobs[0].steps.iter().find_map(|s| match &s.kind {
            StepKind::Checkout(c) => Some(c.submodules),
            _ => None,
        })
    };
    let job = |c: &str| format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  t:\n{c}\n");
    assert_eq!(checkout(&job("    checkout: { submodules: true }\n    steps: [{ run: x }]")), Some(Some(Submodules::Normal)));
    assert_eq!(checkout(&job("    checkout: { submodules: recursive }\n    steps: [{ run: x }]")), Some(Some(Submodules::Recursive)));
    assert_eq!(
        checkout(&job("    steps: [{ uses: actions/checkout@v4, with: { submodules: recursive } }, { run: x }]")),
        Some(Some(Submodules::Recursive))
    );
    assert!(errs(&job("    checkout: { submodules: deep }\n    steps: [{ run: x }]")).to_string().contains("true, false or recursive"));
    let e =
        plan(&ok(&job("    steps: [{ uses: actions/checkout@v4, with: { submodules: deep } }, { run: x }]")), &push("main")).unwrap_err();
    assert!(e.to_string().contains("`submodules: deep`: expected true, false or recursive"), "{e}");
}

#[test]
fn regexes_in_if() {
    let wf = ok(
        "on: push\ndefaults: { image: alpine }\njobs:\n  release: { if: \"${{ matches(ref, '^release/') }}\", steps: [{ run: x }] }\n  always: { steps: [{ run: x }] }\n",
    );
    assert_eq!(names(&plan(&wf, &push("main")).unwrap()), ["always"]);
    assert_eq!(names(&plan(&wf, &push("release/1.2")).unwrap()), ["release", "always"]);
    // the step agent has no regexes
    let wf = ok(
        "on: push\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ id: a, run: x }, { if: \"${{ matches(steps.a.outputs.v, 'x') }}\", run: y }] }\n",
    );
    let e = plan(&wf, &push("main")).unwrap_err().to_string();
    assert!(e.contains("decided when the pipeline is created"), "{e}");
}

#[test]
fn job_paths() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  web: { paths: ["web/**"], steps: [{ run: npm test }] }
  server: { paths-ignore: ["web/**", "**/*.md"], steps: [{ run: cargo test }] }
  e2e: { needs: [web, server], steps: [{ run: x }] }
  lint: { needs: [{ job: web, optional: true }], steps: [{ run: x }] }
"#);
    let changed = |files: &[&str]| {
        let r = GitRef::Branch("main".into());
        let mut c = push("main");
        c.event = Event::Push { git_ref: r, changed: Some(files.iter().map(|f| f.to_string()).collect()) };
        names(&plan(&wf, &c).unwrap_or_else(|e| panic!("{e}"))).into_iter().map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(changed(&["web/app.ts"]), ["web", "lint"], "server skipped, so e2e too");
    assert_eq!(changed(&["src/main.rs", "README.md"]), ["server", "lint"]);
    assert_eq!(changed(&["web/a.ts", "src/b.rs"]), ["web", "server", "e2e", "lint"]);
    // not known (a new branch, a tag, a manual run): every job
    assert_eq!(names(&plan(&wf, &push("main")).unwrap()), ["web", "server", "e2e", "lint"]);
    let e = errs("on: push\ndefaults: { image: alpine }\njobs:\n  t: { changes: [a], steps: [{ run: x }] }\n");
    assert!(e.to_string().contains("use `paths:`"), "{e}");
}

#[test]
fn secrets_of_secret_storage() {
    let wf = ok(r#"
on: push
defaults: { image: alpine }
jobs:
  deploy:
    secrets:
      DB_PASSWORD: { path: secret/my-app/db, field: password }
      API_KEY: { path: /secret/api, field: key, role: deploy }
    steps: [{ run: ./deploy }]
"#);
    let jobs = plan(&wf, &push("main")).unwrap_or_else(|e| panic!("{e}"));
    let got: Vec<_> = jobs[0].secrets.iter().map(|s| (s.name.as_str(), s.path.as_str(), s.field.as_str(), s.role.as_deref())).collect();
    assert_eq!(got, [("DB_PASSWORD", "secret/my-app/db", "password", None), ("API_KEY", "/secret/api", "key", Some("deploy"))]);

    let refused = |secrets: &str| {
        errs(&format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  d:\n    steps: [{{ run: x }}]\n    secrets: {secrets}\n"))
            .to_string()
    };
    assert!(refused("{ A: { field: x } }").contains("add `path:`"));
    assert!(refused("{ A: { path: secret/x } }").contains("add `field:`"));
    assert!(refused("{ A: { path: 'secret/${{ ref }}', field: x } }").contains("not read here"));
    assert!(refused("{ A: { path: 'secret/x#y', field: x } }").contains("no `#`"));
    assert!(refused("{ 1A: { path: secret/x, field: x } }").contains("a variable name"));
    assert!(refused("{ GITHUB_TOKEN: { path: secret/x, field: x } }").contains("job token"));
    assert!(refused("{ A: { path: secret/x, field: x, engine: kv } }").contains("engine"));

    // a variable read when the job starts has no value before
    let wf = ok("on: push\ndefaults: { image: alpine }\njobs:\n  d:\n    if: vars.REGION == 'eu'\n    steps: [{ run: x }]\n");
    let mut ctx = push("main");
    ctx.unread_vars.insert("REGION".into());
    let e = plan(&wf, &ctx).unwrap_err().to_string();
    assert!(e.contains("`secrets.REGION`"), "{e}");
}

#[test]
fn what_a_plan_holds_is_bounded() {
    let src = |jobs: usize, rest: &str| {
        let axis = (0..jobs).map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
        format!("on: push\ndefaults: {{ image: alpine }}\njobs:\n  a:\n    matrix: {{ n: [{axis}] }}\n    steps: [{{ run: x }}]\n{rest}")
    };
    // each of the matrix's jobs has 800 KB, of a few lines or of what the file says once
    let made = (0..2).fold("'0123456789'".to_owned(), |e, _| format!("format('{}', {e})", "{0}".repeat(280)));
    let long = "x".repeat(400_000);
    for (rest, at) in [
        (format!("    env:\n      A: \"${{{{ {made} }}}}\"\n"), "jobs.a.env.A"),
        (format!("    env:\n      A: &a {long}\n      B: *a\n"), "jobs.a.env."),
        (format!("    services:\n      s: {{ image: b, command: [&a {long}, *a] }}\n"), "jobs.a"),
    ] {
        assert_eq!(plan(&ok(&src(20, &rest)), &push("main")).unwrap().len(), 20, "{at}");
        let e = plan(&ok(&src(200, &rest)), &push("main")).unwrap_err().to_string();
        assert!(e.contains(at) && e.matches("more than 64 MiB").count() == 1, "{at}: {}", &e[..e.len().min(500)]);
    }
}
