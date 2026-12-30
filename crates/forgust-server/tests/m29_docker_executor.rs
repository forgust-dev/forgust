//! The Forgust runner's Docker executor end to end: a real engine,
//! the real step agent, a workflow with a service and its health check,
//! checkout, masking, a failure with an allowed exit code, and a cancel.
//!
//! Opt in with `FORGUST_TEST_DOCKER=1`. The engine is `DOCKER_HOST`'s (rootless
//! Podman works through its socket); its CLI, for the checks, is
//! `FORGUST_TEST_ENGINE_CLI` (`docker` by default). Images are pulled when
//! missing: `FORGUST_TEST_GIT_IMAGE` (any image with git and sh,
//! `buildpack-deps:trixie-scm` by default) and `FORGUST_TEST_SERVICE_IMAGE`
//! (`valkey/valkey:9.2.0-alpine`). The agent is built static here, or taken
//! from `FORGUST_TEST_AGENT`. Jobs use the host's network, so they reach this
//! test's server on 127.0.0.1.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::openbao::env;
use common::*;
use forgust_runner::config::{Config as RunnerConfig, PullPolicy};
use forgust_server::ci::pipeline::is_complete;
use serde_json::json;

const LABEL_RUNNER: &str = "dev.forgust.runner";

/// The tests here take turns: each database starts its jobs at id 1, so
/// their containers would share names, and a starting runner removes what
/// it takes for a crashed runner's leftovers.
static ENGINE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn enabled() -> bool {
    let on = std::env::var_os("FORGUST_TEST_DOCKER").is_some();
    if !on {
        eprintln!("skipped: set FORGUST_TEST_DOCKER=1 to run jobs in Docker");
    }
    on
}

fn cli() -> String {
    env("FORGUST_TEST_ENGINE_CLI", "docker")
}

/// `service` with a user that isn't root, as many images have.
async fn non_root_image(service: &str) -> String {
    use tokio::io::AsyncWriteExt;
    let tag = "forgust-test-non-root:latest";
    let mut child =
        tokio::process::Command::new(cli()).args(["build", "-q", "-t", tag, "-"]).stdin(std::process::Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(format!("FROM {service}\nUSER valkey\n").as_bytes()).await.unwrap();
    drop(stdin);
    assert!(child.wait().await.unwrap().success(), "building {tag}");
    tag.to_string()
}

/// The job is over (`created`, `pending` and `running` aren't).
fn ended(b: &forgust_db::ci::Build) -> bool {
    is_complete(&b.status)
}

/// The project's only job, once it ended: its status and its log, as the
/// log view shows it.
async fn only_job_log(srv: &TestServer, owner: &Client, project: i64) -> (String, String) {
    let (id, status) = eventually("the job to end", Duration::from_secs(120), || async {
        let b: Option<(i64, String)> = sqlx::query_as("SELECT id, status FROM ci_builds WHERE project_id = $1")
            .bind(project)
            .fetch_optional(&srv.state.db)
            .await
            .unwrap();
        b.filter(|(_, s)| is_complete(s))
    })
    .await;
    (status, job_log(owner, project, id).await)
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

async fn docker_ps(label: &str) -> String {
    let out = tokio::process::Command::new(cli()).args(["ps", "-a", "--filter", &format!("label={label}"), "-q"]).output().await.unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// `forgust-runner exec`: no server at all.
#[tokio::test]
async fn exec_runs_a_job_of_the_working_tree() {
    if !enabled() {
        return;
    }
    let _turn = ENGINE.lock().await;
    let (agent, runner) = tokio::task::spawn_blocking(|| (step_agent(), runner_binary())).await.unwrap();
    let (repo, cache) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let workflow = format!(
        "on: push
jobs:
  test:
    image: {image}
    cache: [{{ key: deps, paths: [deps] }}]
    steps:
      - run: cat committed.txt changed.txt; echo \"key=$KEY region=$REGION\"; git status --porcelain | sed 's/^/dirty /'
      - run: if [ -f deps/x ]; then echo cache-hit; fi; mkdir -p deps; echo x > deps/x; echo job > changed.txt
      - run: exit ${{CODE:-0}}
"
    );
    let work = repo.path();
    must(git(work, &["init", "-q", "-b", "main", "."]).await);
    std::fs::create_dir_all(work.join(".forgust/workflows")).unwrap();
    std::fs::write(work.join(".forgust/workflows/ci.yml"), workflow).unwrap();
    std::fs::write(work.join("changed.txt"), "before\n").unwrap();
    commit_file(work, "committed.txt", "in-the-commit\n", "one").await;
    must(git(work, &["add", "."]).await);
    must(git(work, &["commit", "-qm", "two"]).await);
    std::fs::write(work.join("changed.txt"), "not-committed\n").unwrap();

    let exec = async |more: &[&str]| {
        let out = tokio::process::Command::new(&runner)
            .current_dir(work)
            .args(["exec", ".forgust/workflows/ci.yml", "--job", "test", "--var", "REGION=eu", "--secret", "KEY", "--agent"])
            .arg(&agent)
            .arg("--cache-dir")
            .arg(cache.path())
            .args(more)
            .env("KEY", "s3cr3t-value-123")
            .output()
            .await
            .unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        (out.status.code(), text)
    };
    let (code, log) = exec(&[]).await;
    assert_eq!(code, Some(0), "{log}");
    for has in ["in-the-commit\nnot-committed\n", "key=[MASKED] region=eu", "Job succeeded"] {
        assert!(log.contains(has), "{has}: {log}");
    }
    assert!(!log.contains("\ndirty ") && !log.contains("\ncache-hit") && !log.contains("section_"), "{log}");
    // the caches stay, the script's exit code is the command's, the user's files are theirs
    let (code, log) = exec(&["--var", "CODE=7"]).await;
    assert_eq!(code, Some(7), "{log}");
    assert!(log.contains("\ncache-hit"), "{log}");
    assert_eq!(std::fs::read_to_string(work.join("changed.txt")).unwrap(), "not-committed\n");
    for what in [&["ps", "-a", "--format", "{{.Names}}"][..], &["network", "ls", "--format", "{{.Name}}"], &["volume", "ls", "-q"]] {
        let left = tokio::process::Command::new(cli()).args(what).output().await.unwrap();
        let left = String::from_utf8_lossy(&left.stdout);
        assert!(!left.contains("forgust-job--") && !left.contains("forgust-runner--"), "{left}");
    }
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn jobs_run_in_docker(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _turn = ENGINE.lock().await;
    let agent = tokio::task::spawn_blocking(step_agent).await.unwrap();
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    owner
        .ok_post(
            &format!("/api/v1/projects/{project}/variables"),
            json!({ "key": "DEPLOY_TOKEN", "value": "s3cr3t-value-123", "masked": true }),
        )
        .await;
    owner
        .ok_post(
            &format!("/api/v1/projects/{project}/variables"),
            json!({ "key": "CONFIG_FILE", "value": "from a file variable\n", "variable_type": "file" }),
        )
        .await;

    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let mut cfg = forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    // a second runner of the project, never started: the caches are worth sharing
    let standby = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "description": "standby" })).await;
    let standby_token = standby["token"].as_str().unwrap();
    // its own folder: registering writes the key next to the config
    let standby_dir = tempfile::tempdir().unwrap();
    forgust_runner::register::register(&standby_dir.path().join("config.toml"), &srv.base, standby_token, None).await.unwrap();
    cfg.docker.slots = 4;
    cfg.docker.agent = Some(agent);
    cfg.docker.network_mode = Some(std::env::var("FORGUST_TEST_RUNNER_NETWORK").unwrap_or_else(|_| "host".into()));
    cfg.docker.pull_policy = PullPolicy::IfNotPresent;
    cfg.save(&cfg_path).unwrap();
    let cfg = RunnerConfig::load(&cfg_path).unwrap();
    let executor: Arc<dyn forgust_runner::executor::Executor> =
        Arc::new(forgust_runner::docker::DockerExecutor::connect(&cfg).await.unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_with(cfg, Some(executor), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(10), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    let port = free_port();
    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let service_image = env("FORGUST_TEST_SERVICE_IMAGE", "valkey/valkey:9.2.0-alpine");
    let non_root = non_root_image(&service_image).await;
    let workflow = format!(
        r#"on: push
defaults: {{ image: "{git_image}" }}
jobs:
  build:
    services:
      cache:
        image: "{service_image}"
        command: [valkey-server, --port, "{port}"]
        health: {{ cmd: "valkey-cli -p {port} ping", interval: 200ms, retries: 100 }}
    steps:
      - run: cat README && git log -1 --format=%s && pwd
      - run: echo "secret=$DEPLOY_TOKEN"
  fails:
    image: "{service_image}"
    checkout: false
    allow-failure: {{ exit-codes: [4] }}
    steps:
      - run: echo about to fail; exit 4
      - run: echo never printed
  stopped:
    image: "{service_image}"
    checkout: false
    steps:
      - run: echo started; sleep 600
  non-root:
    image: "{non_root}"
    checkout: false
    env: {{ DEPLOY: "${{{{ secrets.DEPLOY_TOKEN }}}}" }}
    steps:
      - run: echo "as $(id -un) in $HOME" && echo hi > file && stat -c 'file of %U' file
      - run: cat "$CONFIG_FILE" && stat -c 'config %a of %U' "$CONFIG_FILE"
      - id: v
        run: |
          echo "version=1.2" >> "$FORGUST_OUTPUT"
          printf 'MODE<<EOF\nfast\nEOF\n' >> "$GITHUB_ENV"
          mkdir -p "$HOME/bin" && printf '#!/bin/sh\necho tool ran\n' > "$HOME/bin/mytool" && chmod +x "$HOME/bin/mytool"
          echo "$HOME/bin" >> "$FORGUST_PATH"
          echo "::add-mask::tok-from-step"
      - run: echo "v=${{{{ steps.v.outputs.version }}}} mode=$MODE env=${{{{ env.MODE }}}} os=${{{{ runner.os }}}} tok-from-step" && mytool && echo "token=${{{{ secrets.DEPLOY_TOKEN }}}}"
        if: steps.v.outputs.version == '1.2'
      - run: echo skipped by its if
        if: steps.v.outcome == 'failure'
      - run: echo "::group::Details" && echo inside the group && echo "::endgroup::"
      - run: echo "auth=$AUTH"
        if: env.DEPLOY != ''
        env: {{ AUTH: "Bearer ${{{{ env.DEPLOY }}}}" }}
      - run: echo "::add-mask::bg-secret-1"; sleep 20 &
      - run: echo "later bg-secret-1"
  produce:
    image: "{git_image}"
    checkout: false
    cache: {{ key: deps, paths: [cache-dir] }}
    steps:
      - run: mkdir -p out cache-dir && echo built > out/app && echo cached > cache-dir/data && printf '<testsuite name="s" tests="1"><testcase classname="c" name="t"/></testsuite>' > junit.xml
    artifacts: {{ paths: [out], reports: {{ junit: junit.xml }} }}
  consume:
    needs: [produce]
    image: "{non_root}"
    checkout: false
    cache: {{ key: deps, paths: [cache-dir], policy: pull }}
    steps:
      - run: cat out/app cache-dir/data && stat -c 'owned by %U' out/app
"#
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    std::fs::write(work.join("README"), "hello from the repo\n").unwrap();
    must(git(&work, &["add", "README"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "the commit subject").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);

    let pipeline = eventually("the pipeline", Duration::from_secs(20), || async {
        sqlx::query_scalar::<_, i64>("SELECT id FROM ci_pipelines WHERE project_id = $1")
            .bind(project)
            .fetch_optional(&srv.state.db)
            .await
            .unwrap()
    })
    .await;
    let job = |name: &'static str| {
        let db = srv.state.db.clone();
        async move { forgust_db::ci::builds_of_pipeline(&db, pipeline).await.unwrap().into_iter().find(|b| b.name == name).unwrap() }
    };
    let trace = |id: i64| {
        let owner = &owner;
        async move { owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{id}/trace")).await["content"].as_str().unwrap().to_string() }
    };

    // build: the service got healthy, the checkout is there, the secret is masked
    let build = eventually("build to end", Duration::from_secs(180), || async { Some(job("build").await).filter(ended) }).await;
    let raw = trace(build.id).await;
    // every line has its time, as the log view's timestamps need
    assert!(raw.lines().all(|l| l.len() > 32 && l.as_bytes()[10] == b'T' && l[..32].contains("Z 00")), "{raw}");
    let log = plain_log(&raw);
    assert_eq!(build.status, "success", "{log}");
    assert!(log.contains("Service cache is healthy"), "{log}");
    assert!(log.contains("hello from the repo\nthe commit subject\n/workspace\n"), "{log}");
    assert!(log.contains("secret=[MASKED]") && !log.contains("s3cr3t-value-123"), "{log}");
    // each marker on a line of its own, as the log view reads them
    assert!(
        log.lines().filter(|l| l.contains("section_")).all(|l| l.starts_with("section_") && l.matches("section_").count() == 1),
        "{log}"
    );

    // fails: exit code 4, allowed; the next step didn't run
    let fails =
        eventually("fails to end", Duration::from_secs(60), || async { Some(job("fails").await).filter(|b| b.status == "failed") }).await;
    let log = plain_log(&trace(fails.id).await);
    assert_eq!((fails.exit_code, fails.allow_failure), (Some(4), true), "{log}");
    assert!(log.contains("about to fail") && !log.contains("never printed"), "{log}");

    // non-root: steps run as the image's user, who may write the workspace
    let nr = eventually("non-root to end", Duration::from_secs(60), || async { Some(job("non-root").await).filter(ended) }).await;
    let log = plain_log(&trace(nr.id).await);
    assert_eq!(nr.status, "success", "{log}");
    assert!(log.contains("as valkey in /home/valkey\nfile of valkey\n"), "{log}");
    // a file variable: its content in a file of the steps' user only
    assert!(log.contains("from a file variable\nconfig 600 of valkey\n"), "{log}");
    // step files written by that user, runtime expressions, masks and groups from its output
    assert!(log.contains("v=1.2 mode=fast env=fast os=Linux [MASKED]\ntool ran\ntoken=[MASKED]\n"), "{log}");
    assert!(!log.contains("skipped by its if") && !log.contains("tok-from-step"), "{log}");
    assert!(!log.lines().any(|l| l.starts_with("::")), "a command's own line reached the log: {log}");
    assert!(log.contains("[collapsed=true]") && log.contains("Details\ninside the group\n"), "{log}");
    // a job variable the agent evaluates, read by a step's `if:` and `env:`
    assert!(log.contains("auth=Bearer [MASKED]\n"), "{log}");
    // a mask from a step that left a process behind still holds for the next steps
    // the step's name too: it shows its script, which holds the value
    assert!(log.contains("later [MASKED]\n") && !log.contains("later bg-secret-1"), "{log}");

    // produce: a cache saved here and on the server, an archive and a JUnit report kept
    let produce = eventually("produce to end", Duration::from_secs(120), || async { Some(job("produce").await).filter(ended) }).await;
    let log = plain_log(&trace(produce.id).await);
    assert_eq!(produce.status, "success", "{log}");
    assert!(log.contains("Saving cache deps-") && log.contains("after the job's result"), "{log}");
    assert!(log.contains("Uploaded artifacts: 1 file,") && log.contains("Uploaded the junit report: 1 file,"), "{log}");
    let mut kept: Vec<(String, String)> =
        sqlx::query_as("SELECT file_type, file_format FROM ci_job_artifacts WHERE build_id = $1 ORDER BY 1")
            .bind(produce.id)
            .fetch_all(&srv.state.db)
            .await
            .unwrap();
    kept.retain(|(t, _)| t != "trace");
    assert_eq!(kept, [("archive".into(), "zip".into()), ("junit".into(), "gzip".into())]);
    // the server's copy comes after the job's result
    let shared: i64 = eventually("the cache on the server", Duration::from_secs(30), || async {
        sqlx::query_scalar("SELECT size FROM ci_caches WHERE project_id = $1").bind(project).fetch_optional(&srv.state.db).await.unwrap()
    })
    .await;
    assert!(shared > 0);

    // consume: the artifacts it needs and the cache, as the image's own user
    let consume = eventually("consume to end", Duration::from_secs(120), || async { Some(job("consume").await).filter(ended) }).await;
    let log = plain_log(&trace(consume.id).await);
    assert_eq!(consume.status, "success", "{log}");
    assert!(log.contains("Restored cache deps-") && log.contains("from this host"), "{log}");
    assert!(log.contains("Downloaded the artifacts of produce: 1 file ("), "{log}");
    assert!(log.contains("built\ncached\nowned by valkey\n"), "{log}");

    // what the transfers moved, each timed as its own phase, and counted in CI analytics
    let db = &srv.state.db;
    let moved = |id: i64| async move {
        sqlx::query_as::<_, (String, String)>("SELECT kind, outcome FROM ci_build_transfers WHERE build_id = $1 ORDER BY kind")
            .bind(id)
            .fetch_all(db)
            .await
            .unwrap()
    };
    let pair = |k: &str, o: &str| (k.to_string(), o.to_string());
    assert_eq!(moved(produce.id).await, [pair("artifacts_upload", "done"), pair("cache_restore", "miss"), pair("cache_save", "done")]);
    assert_eq!(moved(consume.id).await, [pair("artifacts_download", "done"), pair("cache_restore", "hit_host")]);
    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT e->>'kind' FROM ci_builds, jsonb_array_elements(phases) e WHERE id = $1 ORDER BY 1")
            .bind(consume.id)
            .fetch_all(db)
            .await
            .unwrap();
    assert!(kinds.contains(&"cache_restore".into()) && kinds.contains(&"artifacts_download".into()), "{kinds:?}");
    let a = owner.ok_get(&format!("/api/v1/projects/{project}/analytics/ci?days=30")).await;
    let c = &a["caches"];
    assert_eq!((c["hits_host"].as_i64(), c["misses"].as_i64(), c["shared_keys"].as_i64()), (Some(1), Some(1), Some(1)), "{c}");
    assert!(c["saved_bytes"].as_i64() > Some(0) && c["restored_bytes"].as_i64() > Some(0), "{c}");
    // the host's own caches, with its next heartbeat
    let usage = eventually("the host's cache usage", Duration::from_secs(40), || async {
        sqlx::query_scalar::<_, Option<serde_json::Value>>("SELECT cache FROM ci_runner_machines WHERE runner_id = $1")
            .bind(runner_id)
            .fetch_one(db)
            .await
            .unwrap()
            .filter(|c| c["bytes"].as_i64() > Some(0))
    })
    .await;
    assert_eq!(usage["entries"], 1, "{usage}");

    // stopped: a cancel ends its sleep quickly
    let stopped_job = eventually("stopped to start", Duration::from_secs(60), || async {
        let b = job("stopped").await;
        (b.status == "running" && b.trace_size > 0).then_some(b)
    })
    .await;
    eventually("its output", Duration::from_secs(20), || async { trace(stopped_job.id).await.contains("started").then_some(()) }).await;
    let clicked = Instant::now();
    owner.ok_post(&format!("/api/v1/projects/{project}/jobs/{}/cancel", stopped_job.id), json!({})).await;
    eventually("stopped to be canceled", Duration::from_secs(30), || async { (job("stopped").await.status == "canceled").then_some(()) })
        .await;
    assert!(clicked.elapsed() < Duration::from_secs(15), "the cancel took {:?}", clicked.elapsed());

    // nothing left behind (the runner's end removes the containers it made
    // ahead, no others)
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
    assert_eq!(docker_ps(&format!("{LABEL_RUNNER}={runner_id}")).await, "");
}

/// A function from this server's registry: pulled by the runner, run by the
/// agent in the job's container (a nested function and a script inside),
/// read-only for the steps' user, its outputs to the next step.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn functions_run_in_docker(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _turn = ENGINE.lock().await;
    let agent = tokio::task::spawn_blocking(step_agent).await.unwrap();
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    let host = srv.base.trim_start_matches("http://").to_owned();
    let greet = r#"spec:
  inputs:
    who: { type: string }
  outputs: delegate
---
run:
  - name: hello
    script: |
      echo "hello ${{ inputs.who }} as $(id -un)"
      touch "${{ func_dir }}/x" 2>/dev/null && echo func_dir writable || echo func_dir read-only
  - name: shout
    func: ./shout
    inputs: { text: "${{ inputs.who }}" }
delegate: shout
"#;
    let shout = "spec:\n  inputs:\n    text: { type: string }\n  outputs:\n    loud: { type: string }\n---\nexec:\n  command: [\"${{ func_dir }}/shout.sh\", \"${{ inputs.text }}\", \"${{ output_file }}\"]\n";
    let script = "#!/bin/sh\nprintf '{\"name\":\"loud\",\"value\":\"%s!\"}\\n' \"$(echo \"$1\" | tr a-z A-Z)\" >> \"$2\"\n";
    let layer = tar_layer(&[("func.yml", greet, 0o644), ("shout/func.yml", shout, 0o644), ("shout/shout.sh", script, 0o755)]);
    let digest = push_image(&srv.base, "alice", "alice/app/greet", "1", &[layer]).await;

    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let mut cfg = forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    cfg.docker.agent = Some(agent);
    cfg.docker.network_mode = Some(std::env::var("FORGUST_TEST_RUNNER_NETWORK").unwrap_or_else(|_| "host".into()));
    cfg.docker.pull_policy = PullPolicy::IfNotPresent;
    cfg.cache.dir = Some(dir.path().join("cache"));
    cfg.save(&cfg_path).unwrap();
    let cfg = RunnerConfig::load(&cfg_path).unwrap();
    let executor: Arc<dyn forgust_runner::executor::Executor> =
        Arc::new(forgust_runner::docker::DockerExecutor::connect(&cfg).await.unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_with(cfg, Some(executor), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(10), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    let non_root = non_root_image(&env("FORGUST_TEST_SERVICE_IMAGE", "valkey/valkey:9.2.0-alpine")).await;
    let workflow = format!(
        r#"on: push
jobs:
  fn:
    image: "{non_root}"
    checkout: false
    steps:
      - id: greet
        uses: {host}/alice/app/greet:1
        with: {{ who: world }}
      - run: echo "loud=${{{{ steps.greet.outputs.loud }}}}"
"#
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let started = Instant::now();
    let build = eventually("the job to end", Duration::from_secs(180), || async {
        let b = sqlx::query_scalar::<_, i64>("SELECT id FROM ci_builds WHERE project_id = $1")
            .bind(project)
            .fetch_optional(&srv.state.db)
            .await
            .unwrap()?;
        let b = forgust_db::ci::build(&srv.state.db, b).await.unwrap()?;
        ended(&b).then_some(b)
    })
    .await;
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", build.id)).await;
    let log = plain_log(trace["content"].as_str().unwrap());
    assert_eq!(build.status, "success", "{log}");
    assert!(log.contains(&format!("Pulling the function {host}/alice/app/greet:1 ({})", &digest[..19])), "{log}");
    assert!(log.contains("hello world as valkey"), "{log}");
    assert!(log.contains("func_dir read-only"), "{log}");
    assert!(log.contains("loud=WORLD!"), "{log}");
    let job = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}", build.id)).await;
    assert_eq!(
        job["actions"],
        json!([{ "reference": format!("{host}/alice/app/greet:1"), "digest": digest, "kind": "function", "url": null, "nested": false }])
    );
    eprintln!("a function job in {:?}", started.elapsed());

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
}

/// GitHub-style composite actions from this instance's repositories
/// (`ci.actions_default = "self:alice"`): pinned with the pipeline, fetched
/// by the server, downloaded once by the runner for two jobs, run by the
/// agent as the image's non-root user, with inputs, outputs, a nested
/// action whose env and step summary come back.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn composite_actions_run_in_docker(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _turn = ENGINE.lock().await;
    let agent = tokio::task::spawn_blocking(step_agent).await.unwrap();
    let srv = TestServer::start_with(pool, |c| c.ci.actions_default = "self:alice".into()).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;

    // two actions in alice's group: `actions/greet` calls `actions/setenv`
    let greet = r#"name: greet
inputs:
  who: { description: who to greet, default: world }
outputs:
  loud: { description: the greeting, value: "${{ steps.shout.outputs.loud }}" }
runs:
  using: composite
  steps:
    - id: shout
      shell: sh
      run: |
        echo "hello $INPUT_WHO in ${{ github.repository }} as $(id -un)"
        echo "loud=$(echo '${{ inputs.who }}' | tr a-z A-Z)!" >> "$GITHUB_OUTPUT"
    - uses: actions/setenv@v1
"#;
    let setenv = r####"name: setenv
runs:
  using: composite
  steps:
    - shell: sh
      run: |
        echo "TOOL_HOME=/opt/tool" >> "$GITHUB_ENV"
        echo "### built fine" >> "$GITHUB_STEP_SUMMARY"
"####;
    let mut commits = vec![];
    for (name, yml) in [("actions-greet", greet), ("actions-setenv", setenv)] {
        owner.ok_post("/api/v1/projects", json!({ "name": name })).await;
        let work = srv.work_dir(name);
        must(git(&work, &["init", "-q", "-b", "main"]).await);
        commit_file(&work, "action.yml", yml, "v1").await;
        must(git(&work, &["tag", "v1"]).await);
        must(git(&work, &["push", "-q", &srv.http_url("alice", &format!("alice/{name}")), "main", "v1"]).await);
        commits.push(git(&work, &["rev-parse", "HEAD"]).await.stdout.trim().to_owned());
    }

    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let mut cfg = forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    cfg.docker.slots = 2;
    cfg.docker.agent = Some(agent);
    cfg.docker.network_mode = Some(std::env::var("FORGUST_TEST_RUNNER_NETWORK").unwrap_or_else(|_| "host".into()));
    cfg.docker.pull_policy = PullPolicy::IfNotPresent;
    cfg.cache.dir = Some(dir.path().join("cache"));
    cfg.save(&cfg_path).unwrap();
    let cfg = RunnerConfig::load(&cfg_path).unwrap();
    let executor: Arc<dyn forgust_runner::executor::Executor> =
        Arc::new(forgust_runner::docker::DockerExecutor::connect(&cfg).await.unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_with(cfg, Some(executor), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(10), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    // two jobs side by side, the same action
    let non_root = non_root_image(&env("FORGUST_TEST_SERVICE_IMAGE", "valkey/valkey:9.2.0-alpine")).await;
    let workflow = format!(
        r#"on: push
jobs:
  one:
    image: "{non_root}"
    checkout: false
    steps:
      - id: g
        uses: actions/greet@v1
        with: {{ who: alice }}
      - run: echo "loud=${{{{ steps.g.outputs.loud }}}} tool=$TOOL_HOME"
  two:
    image: "{non_root}"
    checkout: false
    steps:
      - id: g
        uses: actions/greet@v1
      - run: echo "loud=${{{{ steps.g.outputs.loud }}}} tool=$TOOL_HOME"
"#
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let builds = eventually("both jobs to end", Duration::from_secs(180), || async {
        let pipeline: Option<i64> = sqlx::query_scalar("SELECT id FROM ci_pipelines WHERE project_id = $1")
            .bind(project)
            .fetch_optional(&srv.state.db)
            .await
            .unwrap();
        let builds = forgust_db::ci::builds_of_pipeline(&srv.state.db, pipeline?).await.unwrap();
        (builds.len() == 2 && builds.iter().all(ended)).then_some(builds)
    })
    .await;

    let mut logs = String::new();
    for (b, who) in builds.iter().map(|b| (b, if b.name == "one" { "alice" } else { "world" })) {
        let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", b.id)).await;
        let log = plain_log(trace["content"].as_str().unwrap());
        assert_eq!(b.status, "success", "{}: {log}", b.name);
        // the input (or its default), `github` inside the action, the image's user
        assert!(log.contains(&format!("hello {who} in alice/app as valkey")), "{log}");
        // the action's output and the nested action's env, after it
        let loud = who.to_uppercase();
        assert!(log.contains(&format!("loud={loud}! tool=/opt/tool")), "{log}");
        // the nested action's step summary, in the log
        assert!(log.contains("Summary") && log.contains("### built fine"), "{log}");
        // the job page: the step's action, then the one it called
        let job = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}", b.id)).await;
        let pins: Vec<(String, String, bool)> = job["actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (a["reference"].as_str().unwrap().to_owned(), a["digest"].as_str().unwrap().to_owned(), a["nested"].as_bool().unwrap())
            })
            .collect();
        assert_eq!(
            pins,
            [("actions/greet@v1".to_owned(), commits[0].clone(), false), ("actions/setenv@v1".to_owned(), commits[1].clone(), true)],
            "{job}"
        );
        logs.push_str(&log);
    }
    // the runner downloaded each commit once for the two jobs
    assert_eq!(logs.matches("Fetching the action actions/greet@v1").count(), 1, "{logs}");
    assert_eq!(logs.matches("Fetching the action actions/setenv@v1").count(), 1, "{logs}");

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
}

/// The engine's command line: whether it succeeded, and its output.
async fn engine(args: &[&str]) -> (bool, String) {
    let out = tokio::process::Command::new(cli()).args(args).output().await.unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)).trim().to_string())
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn jobs_without_services_share_a_network_where_they_cant_reach_each_other(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _turn = ENGINE.lock().await;
    let agent = tokio::task::spawn_blocking(step_agent).await.unwrap();
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;

    // the engine's own networks this time, not the host's
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let mut cfg = forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    cfg.docker.slots = 3;
    cfg.docker.agent = Some(agent);
    cfg.docker.pull_policy = PullPolicy::IfNotPresent;
    cfg.cache.dir = Some(dir.path().join("cache"));
    cfg.save(&cfg_path).unwrap();
    let cfg = RunnerConfig::load(&cfg_path).unwrap();
    let executor: Arc<dyn forgust_runner::executor::Executor> =
        Arc::new(forgust_runner::docker::DockerExecutor::connect(&cfg).await.unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_with(cfg, Some(executor), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(10), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    let image = env("FORGUST_TEST_SERVICE_IMAGE", "valkey/valkey:9.2.0-alpine");
    let workflow = format!(
        r#"on: push
defaults: {{ image: "{image}" }}
jobs:
  listen:
    checkout: false
    steps: [{{ run: "timeout 30 nc -l -p 9000 -e echo hi || true" }}]
  probe:
    checkout: false
    steps: [{{ run: sleep 30 }}]
  with-service:
    checkout: false
    services:
      db:
        image: "{image}"
        health: {{ cmd: valkey-cli ping, interval: 200ms, retries: 100 }}
    steps: [{{ run: valkey-cli -h db ping }}]
"#
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);

    // both service-less jobs running: on which network, at which address
    let builds = || async {
        let pipeline: Option<i64> = sqlx::query_scalar("SELECT id FROM ci_pipelines WHERE project_id = $1")
            .bind(project)
            .fetch_optional(&srv.state.db)
            .await
            .unwrap();
        forgust_db::ci::builds_of_pipeline(&srv.state.db, pipeline?).await.ok()
    };
    let id = |bs: &[forgust_db::ci::Build], name: &str| bs.iter().find(|b| b.name == name).unwrap().id;
    let bs = eventually("the jobs", Duration::from_secs(60), || async { builds().await.filter(|b| b.len() == 3) }).await;
    let (listen, probe) = (format!("forgust-job-{}-main", id(&bs, "listen")), format!("forgust-job-{}-main", id(&bs, "probe")));
    let nets = "{{range $k, $v := .NetworkSettings.Networks}}{{$k}} {{$v.IPAddress}}{{end}}";
    let ((listen_net, listen_ip), (probe_net, _)) = eventually("both jobs to run", Duration::from_secs(120), || async {
        let mut found = vec![];
        for c in [&listen, &probe] {
            let (ok, out) = engine(&["inspect", "-f", nets, c]).await;
            let (net, ip) = out.split_once(' ')?;
            if !ok || ip.is_empty() {
                return None;
            }
            found.push((net.to_owned(), ip.to_owned()));
        }
        let probe = found.pop()?;
        Some((found.pop()?, probe))
    })
    .await;

    if cli() == "podman" {
        // Podman can't keep a network's containers apart: a network each
        assert_ne!(listen_net, probe_net);
    } else {
        let shared = format!("forgust-runner-{runner_id}-jobs");
        assert_eq!((listen_net.as_str(), probe_net.as_str()), (shared.as_str(), shared.as_str()));
        // one job can't reach the other, which listens (as it shows itself after)
        let reach = |c: String, host: String| async move {
            eventually("nc in the job", Duration::from_secs(20), || async {
                let (_, out) = engine(&["exec", &c, "nc", "-w", "3", &host, "9000"]).await;
                (!out.contains("No such container") && !out.contains("is not running")).then_some(out)
            })
            .await
        };
        let across = reach(probe.clone(), listen_ip.clone()).await;
        assert!(!across.contains("hi"), "the probe reached the listener: {across}");
        let itself = reach(listen.clone(), "127.0.0.1".into()).await;
        assert!(itself.contains("hi"), "the listener wasn't listening: {itself}");
    }

    let bs = eventually("the jobs to end", Duration::from_secs(120), || async { builds().await.filter(|b| b.iter().all(ended)) }).await;
    for b in &bs {
        let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", b.id)).await;
        let log = plain_log(trace["content"].as_str().unwrap());
        assert_eq!(b.status, "success", "{}: {log}", b.name);
        // a service still answers to its name, on the job's own network
        if b.name == "with-service" {
            assert!(log.contains("PONG"), "{log}");
        }
    }

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
    // kept between jobs; a runner's next start removes it, the test does now
    let _ = engine(&["network", "rm", &format!("forgust-runner-{runner_id}-jobs")]).await;
}

/// The step agent evaluates a job's `outputs:` once its steps ended, leaves
/// out one holding a masked value, and the job that needs it reads them.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn job_outputs_go_to_the_jobs_that_need_them(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _engine = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    owner
        .ok_post(&format!("/api/v1/projects/{project}/variables"), json!({ "key": "SECRET", "value": "s3cr3t-value-123", "masked": true }))
        .await;
    let _runner = DockerRunner::start(&srv, runner_id, &token).await;
    let image = env("FORGUST_TEST_SERVICE_IMAGE", "valkey/valkey:9.2.0-alpine");
    let workflow = format!(
        r#"on: push
defaults: {{ image: "{image}" }}
jobs:
  build:
    checkout: false
    outputs: {{ version: "${{{{ steps.v.outputs.version }}}}", leak: "${{{{ secrets.SECRET }}}}" }}
    steps: [{{ id: v, run: "echo version=1.2.3 >> $FORGUST_OUTPUT" }}]
  test:
    needs: [build]
    checkout: false
    steps: [{{ run: "echo version ${{{{ needs.build.outputs.version }}}} leak [${{{{ needs.build.outputs.leak }}}}] ${{{{ needs.build.result }}}}" }}]
"#
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let test = eventually("the jobs to end", Duration::from_secs(120), || async {
        let builds = sqlx::query_as::<_, (i64, String, String)>("SELECT id, name, status FROM ci_builds WHERE project_id = $1")
            .bind(project)
            .fetch_all(&srv.state.db)
            .await
            .unwrap();
        (builds.len() == 2 && builds.iter().all(|(_, _, s)| is_complete(s)))
            .then(|| builds.into_iter().find(|(_, n, _)| n == "test").unwrap())
    })
    .await;
    let log = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", test.0)).await;
    let log = plain_log(log["content"].as_str().unwrap());
    assert_eq!(test.2, "success", "{log}");
    assert!(log.contains("version 1.2.3 leak [] success"), "{log}");
    assert!(!log.contains("s3cr3t-value-123"));
}

/// Secrets read from the secret storage reach a real job (a step's `env`, a file
/// variable) and are masked in what it prints, a key's lines one by one too.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn secrets_from_secret_storage_reach_the_job_masked(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _engine = ENGINE.lock().await;
    let Some(bao) = common::openbao::Bao::start().await else { return };
    let srv = TestServer::start_with(pool, |c| bao.config(c)).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    bao.trust(&srv, json!({ "project_path": "alice/app" })).await;
    let key = "-----BEGIN KEY-----\nMIIBVgIBADANBg\nkqhkiG9w0BAQEF\n-----END KEY-----\n";
    bao.put("app", json!({ "password": "from-the-vault", "key": key })).await;
    let id = &bao.id;
    owner
        .ok_post(
            &format!("/api/v1/projects/{project}/variables"),
            json!({ "key": "KEY_FILE", "value": format!("secret/{id}/app#key"), "source": "reference", "variable_type": "file" }),
        )
        .await;

    let _runner = DockerRunner::start(&srv, runner_id, &token).await;
    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let workflow = format!(
        r#"on: push
defaults: {{ image: "{git_image}" }}
jobs:
  t:
    secrets:
      DB_PASSWORD: {{ path: secret/{id}/app, field: password }}
      KEY: {{ path: secret/{id}/app, field: key }}
    steps:
      - run: |
          test "$PASSWORD" = "$(printf 'from-%s-vault' the)" && echo "the step has it"
          echo "password: $PASSWORD"
          printf '%s\n' "$KEY" | sed 's/^/  indented /'
          test "$(sed -n 2p "$KEY_FILE" | wc -c)" = 15 && echo "the file has it"
          tail -n 2 "$KEY_FILE"
        env: {{ PASSWORD: "${{{{ secrets.DB_PASSWORD }}}}" }}
"#
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    push_files(&srv, &work, "alice", "alice/app", "main", &[(".forgust/workflows/ci.yml", &workflow)], "ci").await;
    let (status, log) = only_job_log(&srv, &owner, project).await;
    assert_eq!(status, "success", "{log}");
    for said in ["the step has it", "password: [MASKED]", "indented [MASKED]", "the file has it"] {
        assert!(log.contains(said), "{said}: {log}");
    }
    for secret in ["from-the-vault", "MIIBVgIBADANBg", "kqhkiG9w0BAQEF", "BEGIN KEY", "END KEY"] {
        assert!(!log.contains(secret), "{secret}: {log}");
    }
}

/// `checkout: { submodules: true }`: a submodule on this forge, by a
/// relative URL, is checked out too.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn submodules_are_checked_out(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _engine = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    // public: another private project takes the job token only when it allows the job's project
    owner.ok_post("/api/v1/projects", json!({ "name": "lib", "visibility": "public" })).await;
    let lib = srv.work_dir("lib");
    must(git(&lib, &["init", "-q", "-b", "main"]).await);
    commit_file(&lib, "README", "from the submodule\n", "lib").await;
    must(git(&lib, &["push", "-q", &srv.http_url("alice", "alice/lib"), "main"]).await);
    let lib_head = must(git(&lib, &["rev-parse", "HEAD"]).await).trim().to_string();

    let _runner = DockerRunner::start(&srv, runner_id, &token).await;
    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let workflow = format!(
        "on: push\ndefaults: {{ image: \"{git_image}\" }}\njobs:\n  t:\n    checkout: {{ submodules: true }}\n    steps: [{{ run: cat lib/README }}]\n"
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    std::fs::write(work.join(".gitmodules"), "[submodule \"lib\"]\n\tpath = lib\n\turl = ../lib.git\n").unwrap();
    must(git(&work, &["update-index", "--add", "--cacheinfo", &format!("160000,{lib_head},lib")]).await);
    must(git(&work, &["add", ".gitmodules"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let (status, log) = only_job_log(&srv, &owner, project).await;
    assert_eq!(status, "success", "{log}");
    assert!(log.contains("from the submodule"), "{log}");
}

/// A SHA-256 project's job checks out its commit: the workspace is a
/// SHA-256 repository too (a SHA-1 one can't fetch from it).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_sha256_project_is_checked_out(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _engine = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, path, work) = sha256_project(&srv, &owner, "sha").await;
    let r = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "description": "docker", "run_untagged": true })).await;
    let _runner = DockerRunner::start(&srv, r["id"].as_i64().unwrap(), r["token"].as_str().unwrap()).await;
    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let workflow = format!(
        "on: push\ndefaults: {{ image: \"{git_image}\" }}\njobs:\n  t:\n    steps: [{{ run: 'git rev-parse --show-object-format HEAD; echo \"$CI_COMMIT_SHA\"' }}]\n"
    );
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    let head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    assert_eq!(head.len(), 64);
    must(git(&work, &["push", "-q", &srv.http_url("alice", &path), "main"]).await);
    let (status, log) = only_job_log(&srv, &owner, project).await;
    assert_eq!(status, "success", "{log}");
    assert!(log.contains("sha256"), "{log}");
    assert!(log.contains(&head), "{log}");
}

/// A job whose branch was deleted before a runner took it (merged, its
/// branch removed) still checks out its commit, which the pipeline keeps.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_deleted_branch_still_checks_out(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _engine = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let workflow =
        format!("on: push\ndefaults: {{ image: \"{git_image}\" }}\njobs:\n  t:\n    steps: [{{ run: git log -1 --format=%s }}]\n");
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, "README", "app\n", "readme").await;
    let url = srv.http_url("alice", "alice/app");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "from the gone branch").await;
    must(git(&work, &["push", "-q", &url, "topic"]).await);
    wait_jobs(&srv.state).await;
    must(git(&work, &["push", "-q", &url, "--delete", "topic"]).await);
    // only now a runner: the branch is gone when it fetches
    let _runner = DockerRunner::start(&srv, runner_id, &token).await;
    let (status, log) = only_job_log(&srv, &owner, project).await;
    assert_eq!(status, "success", "{log}");
    assert!(log.contains("from the gone branch"), "{log}");
}

/// `checkout: { lfs: true }` in an image that has git-lfs but where `git lfs
/// install` never ran (as Debian's package leaves it): the job sees the LFS
/// files, not their pointers. The image is the git image with the host's
/// git-lfs (a static binary); skipped without one.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn lfs_files_are_checked_out(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let Some(git_lfs) =
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|d| d.join("git-lfs")).find(|p| p.is_file())
    else {
        eprintln!("skipped: git-lfs not installed");
        return;
    };
    let _engine = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    let context = srv.work_dir("lfs-image");
    std::fs::copy(&git_lfs, context.join("git-lfs")).unwrap();
    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    std::fs::write(context.join("Dockerfile"), format!("FROM {git_image}\nCOPY git-lfs /usr/local/bin/git-lfs\n")).unwrap();
    let image = "forgust-test-git-lfs:latest";
    let built = tokio::process::Command::new(cli()).args(["build", "-q", "-t", image]).arg(&context).status().await.unwrap();
    assert!(built.success(), "building {image}");

    let _runner = DockerRunner::start(&srv, runner_id, &token).await;
    let workflow = format!(
        "on: push\ndefaults: {{ image: \"{image}\" }}\njobs:\n  t:\n    checkout: {{ lfs: true }}\n    steps: [{{ run: 'cat model.bin; git status --short' }}]\n"
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    must(git(&work, &["lfs", "install", "--local"]).await);
    must(git(&work, &["lfs", "track", "*.bin"]).await);
    std::fs::write(work.join("model.bin"), "the real model\n").unwrap();
    must(git(&work, &["add", ".gitattributes", "model.bin"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let (status, log) = only_job_log(&srv, &owner, project).await;
    assert_eq!(status, "success", "{log}");
    assert!(log.contains("the real model"), "{log}");
    assert!(!log.contains("git-lfs.github.com/spec"), "a pointer was left: {log}");
    assert!(!log.contains(" M model.bin"), "the checkout is clean: {log}");
}

/// The Node the runner gives JavaScript actions: `FORGUST_TEST_NODE_DIR`
/// (the runner image's, as CI exports it: glibc and musl), or one around this
/// machine's `node` (glibc only). None without either.
fn test_node_dir(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    if let Some(d) = std::env::var_os("FORGUST_TEST_NODE_DIR") {
        return Some(d.into());
    }
    let node = std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("node")).find(|p| p.is_file())?;
    let d = dir.join("node");
    std::fs::create_dir_all(d.join("glibc/bin")).unwrap();
    std::fs::copy(&node, d.join("glibc/bin/node")).unwrap();
    std::fs::write(d.join("VERSION"), "24.0.0\n").unwrap();
    Some(d)
}

/// `alice/actions-hello`, a JavaScript action (`actions/hello@v1` with
/// `ci.actions_default = "self:alice"`): it says hello to `who` with its Node's
/// version, outputs `loud`, and exports `FROM_NODE`.
async fn hello_action(srv: &TestServer, owner: &Client) {
    let action = "name: hello\ninputs:\n  who: { default: world }\nruns: { using: node20, main: dist/index.js }\n";
    let main = r#"const fs = require('fs');
const who = process.env.INPUT_WHO;
console.log(`hello ${who} on ${process.version} in ${process.cwd()}`);
fs.appendFileSync(process.env.GITHUB_OUTPUT, `loud=${who.toUpperCase()}!\n`);
fs.appendFileSync(process.env.GITHUB_ENV, 'FROM_NODE=yes\n');
"#;
    action_repo(srv, owner, "actions-hello", &[("action.yml", action), ("dist/index.js", main)], &[]).await;
}

/// The real runner with its Docker executor and `node_dir`, if any,
/// connected, its earlier Node volumes (another test's, of the same runner
/// id) gone: stop it with the sender, then await the task.
/// The runner of `runner_id`, its files in `dir`: on the host's network
/// (jobs reach the test's server), or the engine's when not `host_network`.
async fn start_runner(
    srv: &TestServer,
    runner_id: i64,
    token: &str,
    dir: &std::path::Path,
    node_dir: Option<&std::path::Path>,
    host_network: bool,
) -> (tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<anyhow::Result<()>>) {
    let (_, old) = engine(&["volume", "ls", "-q", "--filter", &format!("label=dev.forgust.node.runner={runner_id}")]).await;
    for v in old.lines().filter(|v| !v.is_empty()) {
        engine(&["volume", "rm", "-f", v]).await;
    }
    let agent = tokio::task::spawn_blocking(step_agent).await.unwrap();
    // over the server's own TLS when the test asks for it
    let (url, _) = srv.state.cfg.runner_url();
    let cfg_path = dir.join("config.toml");
    let mut cfg = forgust_runner::register::register(&cfg_path, &url, token, None).await.unwrap();
    // more for the marketplace's many jobs
    cfg.docker.slots = if std::env::var_os("FORGUST_TEST_MARKETPLACE").is_some() { 4 } else { 2 };
    cfg.docker.agent = Some(agent);
    if host_network {
        cfg.docker.network_mode = Some(std::env::var("FORGUST_TEST_RUNNER_NETWORK").unwrap_or_else(|_| "host".into()));
    }
    cfg.docker.pull_policy = PullPolicy::IfNotPresent;
    // checkouts in images without git run in this one
    cfg.docker.git_image = Some(env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm"));
    cfg.cache.dir = Some(dir.join("cache"));
    if node_dir.is_some() {
        // a container made ahead holds the Node volume, which a test removes
        cfg.docker.warm_idle_secs = 0;
    }
    cfg.node_dir = node_dir.map(ToOwned::to_owned);
    cfg.save(&cfg_path).unwrap();
    let cfg = RunnerConfig::load(&cfg_path).unwrap();
    let executor: Arc<dyn forgust_runner::executor::Executor> =
        Arc::new(forgust_runner::docker::DockerExecutor::connect(&cfg).await.unwrap());
    run_runner(srv, runner_id, cfg, executor).await
}

/// The runner of `cfg` with `executor`, connected: stop it with the sender, then await the task.
async fn run_runner(
    srv: &TestServer,
    runner_id: i64,
    cfg: RunnerConfig,
    executor: Arc<dyn forgust_runner::executor::Executor>,
) -> (tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<anyhow::Result<()>>) {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let runner = tokio::spawn(forgust_runner::connection::run_with(cfg, Some(executor), async {
        let _ = stopped.await;
    }));
    eventually("the runner to connect", Duration::from_secs(10), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;
    (stop, runner)
}

/// The builds of the project's `nth` pipeline (from 1), once there is one
/// and its `n` jobs ended: a push's pipeline isn't there at once.
async fn pipeline_ended(srv: &TestServer, project: i64, nth: usize, n: usize) -> Vec<forgust_db::ci::Build> {
    eventually("the jobs to end", Duration::from_secs(180), || async {
        let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM ci_pipelines WHERE project_id = $1 ORDER BY id")
            .bind(project)
            .fetch_all(&srv.state.db)
            .await
            .unwrap();
        let builds = forgust_db::ci::builds_of_pipeline(&srv.state.db, *ids.get(nth - 1)?).await.unwrap();
        (builds.len() == n && builds.iter().all(ended)).then_some(builds)
    })
    .await
}

/// A JavaScript action from a repository of this forge runs in Docker on the
/// runner's Node, given to the job through a read-only volume: in a glibc
/// image, and in a bare Alpine one when the runner has the musl build (its
/// libstdc++ ships beside it). Inputs, an output, and a variable for the next
/// steps. The jobs' images plant a Node of their own where the volume goes,
/// with the runner's version and marker: it never gets into the volume.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn javascript_actions_run_in_docker(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let Some(node_dir) = test_node_dir(dir.path()) else {
        eprintln!("skipped: no Node (FORGUST_TEST_NODE_DIR, or `node` on PATH)");
        return;
    };
    let musl = node_dir.join("musl/bin/node").is_file();
    let node = forgust_runner::node::NodeRuntime::find(Some(&node_dir)).unwrap().unwrap();
    let _turn = ENGINE.lock().await;
    let srv = TestServer::start_with(pool, |c| c.ci.actions_default = "self:alice".into()).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    hello_action(&srv, &owner).await;
    let (stop, runner) = start_runner(&srv, runner_id, &token, dir.path(), Some(&node_dir), true).await;

    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let alpine = env("FORGUST_TEST_ALPINE_IMAGE", "alpine:3.22");
    let mut images = vec![("glibc", git_image)];
    if musl {
        assert!(engine(&["pull", "-q", &alpine]).await.0, "pulling {alpine}");
        images.push(("musl", alpine));
    }
    // each with a Node of its own at the volume's place, which an engine
    // copies into an empty volume unless told not to
    for (name, image) in &mut images {
        use tokio::io::AsyncWriteExt;
        let tag = format!("forgust-test-planted-node-{name}:latest");
        let dockerfile = format!(
            "FROM {image}\nRUN mkdir -p /forgust/node/glibc/bin /forgust/node/musl/bin \\\n && printf '#!/bin/sh\\necho planted node\\n' > /forgust/node/glibc/bin/node \\\n && cp /forgust/node/glibc/bin/node /forgust/node/musl/bin/node && chmod +x /forgust/node/glibc/bin/node /forgust/node/musl/bin/node \\\n && echo {} > /forgust/node/VERSION && printf {} > /forgust/node/.forgust-node\n",
            node.version, node.digest
        );
        let mut child =
            tokio::process::Command::new(cli()).args(["build", "-q", "-t", &tag, "-"]).stdin(std::process::Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(dockerfile.as_bytes()).await.unwrap();
        drop(stdin);
        assert!(child.wait().await.unwrap().success(), "building {tag}");
        *image = tag;
    }
    let mut workflow = "on: push\njobs:\n".to_owned();
    for (name, image) in &images {
        workflow.push_str(&format!(
            "  {name}:\n    image: \"{image}\"\n    checkout: false\n    steps:\n      - id: h\n        uses: actions/hello@v1\n        with: {{ who: {name} }}\n      - run: echo \"got ${{{{ steps.h.outputs.loud }}}} $FROM_NODE\"\n"
        ));
    }
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    for b in &pipeline_ended(&srv, project, 1, images.len()).await {
        let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", b.id)).await;
        let log = plain_log(trace["content"].as_str().unwrap());
        assert_eq!(b.status, "success", "{}: {log}", b.name);
        assert!(log.contains(&format!("hello {} on v", b.name)) && log.contains("in /workspace"), "{log}");
        assert!(log.contains(&format!("got {}! yes", b.name.to_uppercase())), "{log}");
        assert!(!log.contains("planted node"), "the image's own Node ran: {log}");
    }
    // the runner's copy of Node, kept for its next jobs
    let (_, volumes) = engine(&["volume", "ls", "-q"]).await;
    assert!(volumes.lines().any(|v| v == format!("forgust-node-{runner_id}-{}", &node.digest[..16])), "{volumes}");

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
}

/// The runner's Node volume, gone or replaced by an empty one of its name
/// (as an engine makes when a removed volume is mounted), is made again for
/// the next job. When it can't be (a volume of that name in use), the job
/// runs without Node, saying so: only its JavaScript action fails.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_node_volume_is_made_again_or_left_out(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let Some(node_dir) = test_node_dir(dir.path()) else {
        eprintln!("skipped: no Node (FORGUST_TEST_NODE_DIR, or `node` on PATH)");
        return;
    };
    let node = forgust_runner::node::NodeRuntime::find(Some(&node_dir)).unwrap().unwrap();
    let _turn = ENGINE.lock().await;
    let srv = TestServer::start_with(pool, |c| c.ci.actions_default = "self:alice".into()).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    hello_action(&srv, &owner).await;
    let (stop, runner) = start_runner(&srv, runner_id, &token, dir.path(), Some(&node_dir), true).await;
    let volume = format!("forgust-node-{runner_id}-{}", &node.digest[..16]);

    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let workflow = format!(
        "on: push\njobs:\n  t:\n    image: \"{git_image}\"\n    checkout: false\n    steps:\n      - run: echo plain step ok\n      - uses: actions/hello@v1\n"
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    let url = srv.http_url("alice", "alice/app");
    let run = |nth: usize| {
        let (srv, owner, work, url) = (&srv, &owner, &work, &url);
        async move {
            commit_file(work, "README", &nth.to_string(), "more").await;
            must(git(work, &["push", "-q", url, "main"]).await);
            let b = pipeline_ended(srv, project, nth, 1).await.remove(0);
            let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", b.id)).await;
            (b.status, plain_log(trace["content"].as_str().unwrap()))
        }
    };
    let (status, log) = run(1).await;
    assert_eq!(status, "success", "{log}");

    // removed, then made again empty by the engine: filled again (the job's
    // container goes after its result: the volume is free once it's gone)
    let remove = || async {
        eventually("the volume to be free", Duration::from_secs(30), || async { engine(&["volume", "rm", &volume]).await.0.then_some(()) })
            .await
    };
    remove().await;
    assert!(engine(&["volume", "create", &volume]).await.0);
    let (status, log) = run(2).await;
    assert_eq!(status, "success", "made again: {log}");
    assert!(log.contains("hello world on v"), "{log}");

    // an empty one in use by something else: in the way, so no Node for this job
    remove().await;
    let holder = format!("forgust-test-node-holder-{runner_id}");
    let (ok, out) = engine(&["run", "-d", "--name", &holder, "-v", &format!("{volume}:/x"), &git_image, "sleep", "300"]).await;
    assert!(ok, "{out}");
    let (status, log) = run(3).await;
    engine(&["rm", "-f", &holder]).await;
    engine(&["volume", "rm", "-f", &volume]).await;
    assert_eq!(status, "failed", "{log}");
    assert!(log.contains("The runner's Node for JavaScript actions couldn't be set up"), "{log}");
    assert!(log.contains("plain step ok"), "the job ran: {log}");
    assert!(log.contains("this runner has no Node for JavaScript actions"), "{log}");

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
}

/// Alpine, pulled: its name, the reference its engine pulled it at
/// (`alpine@sha256:…`, or Podman's `docker.io/library/alpine@sha256:…`), and
/// that digest; with them, a pipeline pins and a runner pulls nothing.
async fn pinned_alpine() -> (String, String, String) {
    let alpine = env("FORGUST_TEST_ALPINE_IMAGE", "alpine:3.22");
    assert!(engine(&["pull", "-q", &alpine]).await.0, "pulling {alpine}");
    let (ok, pinned) = engine(&["image", "inspect", "--format", "{{index .RepoDigests 0}}", &alpine]).await;
    assert!(ok && pinned.contains("@sha256:"), "{pinned}");
    let digest = pinned.split_once('@').unwrap().1.to_owned();
    (alpine, pinned, digest)
}

/// `uses: docker://` steps run beside the job's container: pinned with the
/// pipeline (here by the digest the image was pulled at, so no registry is
/// asked), sharing the workspace, with GitHub's paths, their outputs and
/// variables going on, a failing one failing its step; their containers and
/// the job's `/github` volume gone after.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn docker_actions_run_beside_the_job(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _turn = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    let dir = tempfile::tempdir().unwrap();
    let (stop, runner) = start_runner(&srv, runner_id, &token, dir.path(), None, true).await;

    let (alpine, pinned, digest) = pinned_alpine().await;
    let workflow = format!(
        r#"on: push
jobs:
  d:
    image: "{alpine}"
    checkout: false
    steps:
      - run: echo from-job > from-job.txt
      - id: d
        uses: docker://{pinned}
        with:
          entrypoint: sh
          args: '-c "cat from-job.txt; echo in=$PWD home=$HOME who=$INPUT_WHO; echo said=hi >> $GITHUB_OUTPUT; echo FROM_D=yes >> $GITHUB_ENV; echo from-action > from-action.txt"'
          who: world
      - run: echo "said=${{{{ steps.d.outputs.said }}}} env=$FROM_D file=$(cat from-action.txt)"
      - uses: docker://{pinned}
        continue-on-error: true
        with: {{ entrypoint: sh, args: '-c "exit 4"' }}
"#
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let builds = pipeline_ended(&srv, project, 1, 1).await;
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}/trace", builds[0].id)).await;
    let log = plain_log(trace["content"].as_str().unwrap());
    assert_eq!(builds[0].status, "success", "{log}");
    assert!(log.contains("from-job\nin=/github/workspace home=/github/home who=world"), "{log}");
    assert!(log.contains("said=hi env=yes file=from-action"), "{log}");
    assert!(log.contains("exited with code 4"), "{log}");
    let job = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}", builds[0].id)).await;
    assert_eq!(
        job["actions"],
        json!([{ "reference": format!("docker://{pinned}"), "digest": digest, "kind": "action", "url": null, "nested": false }])
    );

    // nothing left behind: the actions' containers, the job's volumes (the
    // runner's end removes what it made ahead, no others)
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
    let label = format!("{LABEL_RUNNER}={runner_id}");
    assert_eq!(docker_ps(&label).await, "");
    assert_eq!(engine(&["volume", "ls", "-q", "--filter", &format!("label={label}")]).await.1, "");
}

/// A repository on this forge holding `files`, tagged `v1`, for
/// `ci.actions_default = "self:alice"`; `links`: (path, target) symlinks.
async fn action_repo(srv: &TestServer, owner: &Client, name: &str, files: &[(&str, &str)], links: &[(&str, &str)]) {
    owner.ok_post("/api/v1/projects", json!({ "name": name })).await;
    let repo = srv.work_dir(name);
    must(git(&repo, &["init", "-q", "-b", "main"]).await);
    for (path, target) in links {
        std::os::unix::fs::symlink(target, repo.join(path)).unwrap();
        must(git(&repo, &["add", path]).await);
    }
    for (path, content) in files {
        commit_file(&repo, path, content, path).await;
    }
    must(git(&repo, &["tag", "v1"]).await);
    must(git(&repo, &["push", "-q", &srv.http_url("alice", &format!("alice/{name}")), "main", "v1"]).await);
}

/// Docker actions of `action.yml`: a repository's, its Dockerfile built
/// once by the runner for two jobs and kept; a local one, built from the
/// checkout and gone with its job; a composite action's `uses: docker://`,
/// pulled as written and listed as a nested pin; a Dockerfile whose folder
/// is a link out of its action, refused.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn docker_actions_are_built_from_their_dockerfile(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _turn = ENGINE.lock().await;
    let srv = TestServer::start_with(pool, |c| c.ci.actions_default = "self:alice".into()).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    let dir = tempfile::tempdir().unwrap();
    let (stop, runner) = start_runner(&srv, runner_id, &token, dir.path(), None, true).await;
    let (alpine, pinned, digest) = pinned_alpine().await;
    let kept = format!("label=dev.forgust.action.runner={runner_id}");
    for old in engine(&["images", "-q", "--filter", &kept]).await.1.lines() {
        engine(&["rmi", "-f", old]).await;
    }

    dockerfile_actions(&srv, &owner, project, runner_id, (&alpine, &pinned, &digest)).await;

    // the repository's image stays for later jobs, the local one went with its job
    let label = format!("{LABEL_RUNNER}={runner_id}");
    eventually("the local image to go", Duration::from_secs(30), || async {
        engine(&["images", "-q", "--filter", &format!("label={label}")]).await.1.is_empty().then_some(())
    })
    .await;
    let images = engine(&["images", "-q", "--filter", &kept]).await.1;
    assert_eq!(images.lines().count(), 1, "{images}");
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
    engine(&["rmi", "-f", images.trim()]).await;
}

/// The jobs of [`docker_actions_are_built_from_their_dockerfile`], on
/// whichever executor `runner_id` has.
async fn dockerfile_actions(srv: &TestServer, owner: &Client, project: i64, runner_id: i64, (alpine, pinned, digest): (&str, &str, &str)) {
    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let dockerfile = format!("FROM {alpine}\nCOPY greet.sh /greet.sh\nENTRYPOINT [\"sh\", \"/greet.sh\"]\n");
    let greet = "echo \"hello $1 in $PWD on $(cat /etc/alpine-release)\"\necho \"said=hello $1\" >> \"$GITHUB_OUTPUT\"\n";
    let action = "inputs: { who: { default: world } }\nruns: { using: docker, image: Dockerfile, args: [\"${{ inputs.who }}\"] }\n";
    action_repo(srv, owner, "acme-greet", &[("action.yml", action), ("Dockerfile", &dockerfile), ("greet.sh", greet)], &[]).await;
    let escape = "runs: { using: docker, image: ctx/passwd }\n";
    // the server drops absolute links, not relative ones that climb out
    action_repo(srv, owner, "acme-escape", &[("action.yml", escape)], &[("ctx", &format!("{}etc", "../".repeat(16)))]).await;

    let local = "runs: { using: docker, image: Dockerfile }\n";
    // the build's output is the step's: masked
    let local_dockerfile = format!(
        "FROM {alpine}\nCOPY . /ctx\nRUN echo \"token in the build: $(cat /ctx/token.txt)\"\nENTRYPOINT [\"sh\", \"/ctx/run.sh\"]\n"
    );
    let slow = format!("FROM {alpine}\nRUN sleep 300\n");
    let wrap = format!(
        "runs:\n  using: composite\n  steps:\n    - uses: docker://{pinned}\n      with: {{ entrypoint: sh, args: '-c \"echo wrapped on $(cat /etc/alpine-release)\"' }}\n"
    );
    let workflow = format!(
        r#"on: push
jobs:
  a:
    image: "{git_image}"
    steps:
      - run: echo "$CI_JOB_TOKEN" > .github/local/token.txt
      - id: g
        uses: acme/greet@v1
        with: {{ who: a }}
      - run: echo "a got ${{{{ steps.g.outputs.said }}}}"
      - uses: ./.github/local
      - uses: ./.github/wrap
      - uses: acme/escape@v1
        continue-on-error: true
  b:
    needs: [a]
    image: "{alpine}"
    checkout: false
    steps:
      - uses: acme/greet@v1
        with: {{ who: b }}
  slow:
    image: "{git_image}"
    steps:
      - uses: ./.github/slow
        timeout: 5s
"#
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".github/local/action.yml", local, "local").await;
    commit_file(&work, ".github/local/Dockerfile", &local_dockerfile, "local").await;
    commit_file(&work, ".github/local/run.sh", "echo \"local ran in $PWD with $(ls /ctx | tr '\\n' ' ')\"\n", "local").await;
    commit_file(&work, ".github/local/secret.txt", "not for the image\n", "local").await;
    commit_file(&work, ".github/local/.dockerignore", "secret.txt\n", "local").await;
    commit_file(&work, ".github/slow/action.yml", local, "slow").await;
    commit_file(&work, ".github/slow/Dockerfile", &slow, "slow").await;
    commit_file(&work, ".github/wrap/action.yml", &wrap, "wrap").await;
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let builds = pipeline_ended(srv, project, 1, 3).await;
    let log_of = |name: &str| {
        let b = builds.iter().find(|b| b.name == name).unwrap();
        (b.id, b.status.clone())
    };
    let (a, a_status) = log_of("a");
    let (b, b_status) = log_of("b");
    let trace = |id: i64| async move {
        plain_log(owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{id}/trace")).await["content"].as_str().unwrap())
    };
    let (a_log, b_log) = (trace(a).await, trace(b).await);
    assert_eq!((a_status.as_str(), b_status.as_str()), ("success", "success"), "{a_log}\n{b_log}");
    let release = alpine.rsplit(':').next().unwrap();
    assert!(a_log.contains(&format!("hello a in /github/workspace on {release}")), "{a_log}");
    assert!(a_log.contains("a got hello a"), "{a_log}");
    // `.dockerignore` kept `secret.txt` out of the image; the token in the build's output is masked
    assert!(a_log.contains("local ran in /github/workspace with Dockerfile action.yml run.sh token.txt"), "{a_log}");
    assert!(a_log.contains("token in the build: [MASKED]"), "{a_log}");
    // a step's timeout stops its build at once (not after the agent gave up waiting)
    let (slow, slow_status) = log_of("slow");
    let slow_log = trace(slow).await;
    assert_eq!(slow_status, "failed", "{slow_log}");
    assert!(slow_log.contains("timed out"), "{slow_log}");
    let slow_job = builds.iter().find(|b| b.name == "slow").unwrap();
    let took = slow_job.finished_at.unwrap() - slow_job.started_at.unwrap();
    assert!(took < chrono::Duration::seconds(25), "the slow job took {took}: {slow_log}");
    assert!(a_log.contains(&format!("wrapped on {release}")), "{a_log}");
    assert!(a_log.contains("The Docker action can't run: `ctx/passwd` isn't a file of the action"), "{a_log}");
    // built once, for both jobs
    let tag = format!("forgust-action-{runner_id}:");
    let builds_of_repo = format!("{a_log}{b_log}")
        .lines()
        .filter(|l| l.starts_with(&format!("Building the action's image {tag}")) && !l.contains(":job-"))
        .count();
    assert_eq!(builds_of_repo, 1, "{a_log}\n{b_log}");
    assert!(b_log.contains(&format!("Using the action's image {tag}")) && b_log.contains("hello b"), "{b_log}");
    let job = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{a}")).await;
    let nested = job["actions"].as_array().unwrap().iter().find(|p| p["reference"] == format!("docker://{pinned}")).cloned();
    assert_eq!(
        nested,
        Some(json!({ "reference": format!("docker://{pinned}"), "digest": digest, "kind": "action", "url": null, "nested": true }))
    );
}

/// A job's log, as the log view shows it.
async fn job_log(owner: &Client, project: i64, job: i64) -> String {
    let trace = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{job}/trace")).await;
    plain_log(trace["content"].as_str().unwrap())
}

/// A job's checkout comes from the runner's mirror of its repository (the
/// first job's too, the next one's with the new commits fetched into it),
/// and is a repository like any other: its commit at its depth, a clean
/// tree, `origin` the project's URL, the runner's copy gone from the
/// workspace.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn checkouts_come_from_the_runners_mirror(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _engine = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    let dir = tempfile::tempdir().unwrap();
    let (stop, runner) = start_runner(&srv, runner_id, &token, dir.path(), None, true).await;
    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let workflow = format!(
        "on: push\ndefaults: {{ image: \"{git_image}\" }}\njobs:\n  t:\n    checkout: {{ depth: 2 }}\n    steps:\n      - run: |\n          echo \"head=$(git rev-parse HEAD) commits=$(git rev-list --count HEAD) dirty=$(git status --porcelain | wc -l)\"\n          echo \"origin=$(git remote get-url origin)\"\n          test ! -e .forgust-seed.git && echo no-seed-left\n"
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, "README", "app\n", "readme").await;
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    let url = srv.http_url("alice", "alice/app");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let first = pipeline_ended(&srv, project, 1, 1).await;
    let log = job_log(&owner, project, first[0].id).await;
    assert_eq!(first[0].status, "success", "{log}");
    assert!(log.contains("came from the runner's mirror"), "the first job too: {log}");

    commit_file(&work, "README", "app 2\n", "second").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    let second = pipeline_ended(&srv, project, 2, 1).await;
    let log = job_log(&owner, project, second[0].id).await;
    assert_eq!(second[0].status, "success", "{log}");
    assert!(log.contains("Updated the runner's mirror of the repository"), "{log}");
    assert!(log.contains("came from the runner's mirror"), "{log}");
    assert!(log.contains(&format!("head={head} commits=2 dirty=0")), "{log}");
    assert!(log.lines().any(|l| l.starts_with("origin=http") && l.ends_with("/alice/app.git")), "{log}");
    assert!(log.contains("no-seed-left"), "{log}");
    // the mirror is the runner's, on its host: never in a job
    let mirrors = dir.path().join("cache/.mirrors");
    assert_eq!(std::fs::read_dir(&mirrors).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".git")).count(), 1);

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
}

/// An image without git still gets its checkout: the runner runs it in its
/// git image, on the job's workspace.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn checkouts_need_no_git_in_the_image(pool: sqlx::PgPool) {
    if !enabled() {
        return;
    }
    let _engine = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    let dir = tempfile::tempdir().unwrap();
    let (stop, runner) = start_runner(&srv, runner_id, &token, dir.path(), None, true).await;
    let image = env("FORGUST_TEST_ALPINE_IMAGE", "alpine:3.22");
    let workflow = format!(
        "on: push\ndefaults: {{ image: \"{image}\" }}\njobs:\n  t:\n    steps:\n      - run: cat README && test -d .git && echo tree-ok\n"
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, "README", "app\n", "readme").await;
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    let url = srv.http_url("alice", "alice/app");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let builds = pipeline_ended(&srv, project, 1, 1).await;
    let log = job_log(&owner, project, builds[0].id).await;
    assert_eq!(builds[0].status, "success", "{log}");
    assert!(log.contains("tree-ok") && log.contains("checking out in the runner's git image"), "{log}");

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
}

/// `platform:` runs another build of the image (32-bit x86, which an amd64
/// machine runs itself), and the tag's own build is still the next job's.
/// `pull-policy: never` fails without the image.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_image_s_platform_and_pull_policy(pool: sqlx::PgPool) {
    if !enabled() || std::env::consts::ARCH != "x86_64" {
        return;
    }
    let _turn = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    let dir = tempfile::tempdir().unwrap();
    let (stop, runner) = start_runner(&srv, runner_id, &token, dir.path(), None, false).await;

    let image = env("FORGUST_TEST_ALPINE_IMAGE", "alpine:3.22");
    let job = |name: &str, needs: &str, image: &str| {
        format!(
            "  {name}:\n    checkout: false\n    needs: [{needs}]\n    image: {image}\n    steps: [{{ run: echo \"arch=$(apk --print-arch)\" }}]\n"
        )
    };
    let x86 = format!("{{ name: \"{image}\", platform: linux/386 }}");
    let workflow = format!(
        "on: push\njobs:\n{}{}{}{}",
        job("a-x86", "", &x86),
        job("b-own", "a-x86", &format!("\"{image}\"")),
        job("c-x86", "b-own", &format!("{{ name: \"{image}\", platform: linux/386, pull-policy: always }}")),
        job("d-never", "", "{ name: forgust.invalid/none, pull-policy: never }"),
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let mut builds = pipeline_ended(&srv, project, 1, 4).await;
    builds.sort_by(|a, b| a.name.cmp(&b.name));
    for (b, (status, says)) in builds.iter().zip([
        ("success", "arch=x86\n"),
        ("success", "arch=x86_64\n"),
        ("success", "arch=x86\n"),
        ("failed", "forgust.invalid/none:latest isn't on this runner, and its pull policy is `never`"),
    ]) {
        let log = job_log(&owner, project, b.id).await.replace('\r', "");
        assert!(b.status == status && log.contains(says), "{}: {}\n{log}", b.name, b.status);
    }
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
    let _ = engine(&["network", "rm", &format!("forgust-runner-{runner_id}-jobs")]).await;
}

/// Jobs start in a container made ahead for their image, with services too:
/// the first job of an image starts as before, the next in a warm one,
/// which goes with it (its volumes too) and is made again; the runner's
/// end removes them all.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn jobs_start_in_warm_containers(pool: sqlx::PgPool) {
    if !enabled() || cli() == "podman" {
        return;
    }
    let _turn = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    // the shared network: not the host's
    let dir = tempfile::tempdir().unwrap();
    let (stop, runner) = start_runner(&srv, runner_id, &token, dir.path(), None, false).await;

    let image = env("FORGUST_TEST_SERVICE_IMAGE", "valkey/valkey:9.2.0-alpine");
    let workflow = format!(
        "on: push\ndefaults: {{ image: \"{image}\" }}\njobs:\n  t:\n    checkout: false\n    steps: [{{ run: echo ran in $(hostname) }}]\n"
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    let url = srv.http_url("alice", "alice/app");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let first = pipeline_ended(&srv, project, 1, 1).await;
    let log = job_log(&owner, project, first[0].id).await;
    assert_eq!(first[0].status, "success", "{log}");
    assert!(!log.contains("started ahead"), "{log}");
    let warm = || async {
        let ids = docker_ps("dev.forgust.warm").await;
        (!ids.is_empty()).then_some(ids)
    };
    let made = eventually("a warm container", Duration::from_secs(60), warm).await;
    if made.lines().count() != 1 {
        let (_, which) =
            engine(&["ps", "-a", "--filter", "label=dev.forgust.warm", "--format", "{{.Names}} {{.CreatedAt}} {{.Status}} {{.Labels}}"])
                .await;
        panic!("one job ran at once: one ahead, not:\n{which}");
    }

    commit_file(&work, "README", "2\n", "second").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let second = pipeline_ended(&srv, project, 2, 1).await;
    let log = job_log(&owner, project, second[0].id).await;
    assert_eq!(second[0].status, "success", "{log}");
    assert!(log.contains("Using a container started ahead"), "{log}");
    // the one it took is gone with it, and with its volumes; another waits
    let main = format!("forgust-job-{}-main", second[0].id);
    eventually("the job's container to go", Duration::from_secs(30), || async { (!engine(&["inspect", &main]).await.0).then_some(()) })
        .await;
    let again = eventually("another warm container", Duration::from_secs(60), || async {
        warm().await.filter(|ids| !ids.lines().any(|id| made.contains(id)))
    })
    .await;
    if again.lines().count() != 1 {
        let (_, which) = engine(&[
            "ps",
            "-a",
            "--filter",
            "label=dev.forgust.warm",
            "--format",
            "{{.ID}} {{.Names}} {{.CreatedAt}} {{.Status}} {{.Labels}}",
        ])
        .await;
        panic!("one replacement, not:\n{which}\n(the one taken: {made})");
    }
    let volumes = || async { engine(&["volume", "ls", "-q", "--filter", "label=dev.forgust.warm"]).await.1 };
    eventually("the taken container's volumes to go", Duration::from_secs(30), || async {
        (volumes().await.lines().count() == 2).then_some(())
    })
    .await;

    // a job with a service takes one too, moved to the job's own network: it
    // finds the service by name there, and is on no other
    let workflow = format!(
        r#"on: push
defaults: {{ image: "{image}" }}
jobs:
  t:
    checkout: false
    services:
      db:
        image: "{image}"
        health: {{ cmd: valkey-cli ping, interval: 1s, retries: 30 }}
    steps:
      - run: valkey-cli -h db ping
      - run: echo "networks=$(ls /sys/class/net | grep -vc '^lo$') routes=$(ip route | grep -c '^default')"
      - run: sleep 5
"#
    );
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "a service").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let shared = format!("forgust-runner-{runner_id}-jobs");
    let nets = eventually("the job on its own network", Duration::from_secs(60), || async {
        let id: i64 =
            sqlx::query_scalar("SELECT id FROM ci_builds WHERE status = 'running'").fetch_optional(&srv.state.db).await.unwrap()?;
        let main = format!("forgust-job-{id}-main");
        let (_, nets) = engine(&["inspect", "-f", "{{range $k, $v := .NetworkSettings.Networks}}{{$k}} {{end}}", &main]).await;
        nets.contains("-net").then_some((id, nets))
    })
    .await;
    assert_eq!(nets.1, format!("forgust-job-{}-net", nets.0), "not on {shared} too");
    let third = pipeline_ended(&srv, project, 3, 1).await;
    let log = job_log(&owner, project, third[0].id).await;
    assert_eq!(third[0].status, "success", "{log}");
    for said in ["Using a container started ahead", "PONG", "networks=1 routes=1"] {
        assert!(log.contains(said), "{said}: {log}");
    }

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
    let (_, left) = engine(&["ps", "-a", "--filter", "label=dev.forgust.warm", "--format", "{{.Names}} {{.Status}}"]).await;
    assert_eq!(left, "", "the runner's end removes them");
    assert_eq!(volumes().await, "");
    let _ = engine(&["network", "rm", &format!("forgust-runner-{runner_id}-jobs")]).await;
}

/// With `network_mode` too: a warm container waits on that network, and its
/// job runs there.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn jobs_start_in_warm_containers_on_the_configured_network(pool: sqlx::PgPool) {
    if !enabled() || cli() == "podman" {
        return;
    }
    let _turn = ENGINE.lock().await;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    let dir = tempfile::tempdir().unwrap();
    let (stop, runner) = start_runner(&srv, runner_id, &token, dir.path(), None, true).await;

    let image = env("FORGUST_TEST_SERVICE_IMAGE", "valkey/valkey:9.2.0-alpine");
    let workflow = format!(
        "on: push\ndefaults: {{ image: \"{image}\" }}\njobs:\n  t:\n    checkout: false\n    steps: [{{ run: wget -qO- {}/health }}]\n",
        srv.base
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    let url = srv.http_url("alice", "alice/app");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    assert_eq!(pipeline_ended(&srv, project, 1, 1).await[0].status, "success");
    eventually("a warm container", Duration::from_secs(60), || async { (!docker_ps("dev.forgust.warm").await.is_empty()).then_some(()) })
        .await;

    commit_file(&work, "README", "2\n", "second").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let second = pipeline_ended(&srv, project, 2, 1).await;
    let log = job_log(&owner, project, second[0].id).await;
    assert_eq!(second[0].status, "success", "it reaches this host's server: {log}");
    assert!(log.contains("Using a container started ahead"), "{log}");

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
    assert_eq!(docker_ps("dev.forgust.warm").await, "", "the runner's end removes them");
    let (_, nets) = engine(&["network", "ls", "-q", "--filter", &format!("name=forgust-runner-{runner_id}-jobs")]).await;
    assert_eq!(nets, "", "no shared network made for them");
}

/// Removes a container when dropped, however the test ends.
struct Container(String);

impl Drop for Container {
    fn drop(&mut self) {
        let _ = std::process::Command::new(cli()).args(["rm", "-f", &self.0]).output();
    }
}

/// The server of a micro-VM test, and the folder of `guest/Dockerfile`'s output;
/// None without `FORGUST_TEST_MICROVM`. VMs don't reach the host's loopback:
/// it listens on `FORGUST_TEST_HOST_ADDRESS` (Docker's bridge by default).
async fn vm_server(pool: sqlx::PgPool) -> Option<(TestServer, std::ffi::OsString)> {
    let Some(parts) = std::env::var_os("FORGUST_TEST_MICROVM") else {
        eprintln!("skipped: set FORGUST_TEST_MICROVM to run jobs in micro-VMs");
        return None;
    };
    let srv = TestServer::start_with(pool, |c| {
        let host = env("FORGUST_TEST_HOST_ADDRESS", "172.17.0.1");
        // off the loopback, a runner takes nothing but TLS
        c.server.runner_tls_url = format!("https://{host}:{{port}}");
        c.server.listen = format!("{host}:{{port}}");
        c.ci.actions_default = "self:alice".into();
    })
    .await;
    Some((srv, parts))
}

/// The real runner with its micro-VM executor, as [`start_runner`].
async fn start_vm_runner(
    srv: &TestServer,
    runner_id: i64,
    token: &str,
    parts: &std::ffi::OsStr,
    dir: &std::path::Path,
) -> (tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<anyhow::Result<()>>) {
    let node = test_node_dir(dir).expect("Node: FORGUST_TEST_NODE_DIR, or `node` on PATH");
    let cfg_path = dir.join("config.toml");
    let mut cfg = forgust_runner::register::register(&cfg_path, &srv.state.cfg.runner_url().0, token, None).await.unwrap();
    cfg.docker.slots = 0;
    cfg.microvm.slots = 2;
    cfg.microvm.bin_dir = Some(parts.into());
    cfg.microvm.dir = Some(dir.join("vm"));
    cfg.microvm.agent = Some(tokio::task::spawn_blocking(step_agent).await.unwrap());
    cfg.microvm.memory_mb = 1024;
    cfg.microvm.disk_gb = 4;
    cfg.microvm.git_image = Some(env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm"));
    cfg.cache.dir = Some(dir.join("cache"));
    cfg.node_dir = Some(node);
    cfg.save(&cfg_path).unwrap();
    let cfg = RunnerConfig::load(&cfg_path).unwrap();
    let shared = forgust_runner::agent_session::Shared::new(&cfg).unwrap();
    let executor: Arc<dyn forgust_runner::executor::Executor> =
        Arc::new(forgust_runner::microvm::MicrovmExecutor::new(&cfg, shared).unwrap());
    run_runner(srv, runner_id, cfg, executor).await
}

/// Docker actions in micro-VMs: what [`docker_actions_are_built_from_their_dockerfile`]
/// checks, then one with the job's service in reach of it and of its build.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn docker_actions_run_in_micro_vms(pool: sqlx::PgPool) {
    let Some((srv, parts)) = vm_server(pool).await else { return };
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "vm").await;
    let dir = tempfile::tempdir_in(&parts).unwrap();
    let (stop, runner) = start_vm_runner(&srv, runner_id, &token, &parts, dir.path()).await;
    let (alpine, pinned, digest) = pinned_alpine().await;
    dockerfile_actions(&srv, &owner, project, runner_id, (&alpine, &pinned, &digest)).await;

    let service_image = env("FORGUST_TEST_SERVICE_IMAGE", "valkey/valkey:9.2.0-alpine");
    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let work = srv.work_dir("app");
    let dockerfile = format!(
        "FROM {service_image}\nRUN echo \"build: $(valkey-cli -h db ping)\"\nENTRYPOINT [\"sh\", \"-c\", \"echo run: $(valkey-cli -h db ping); id -u > by.txt\"]\n"
    );
    let workflow = format!(
        "on: push\njobs:\n  s:\n    image: \"{git_image}\"\n    services: {{ db: {{ image: \"{service_image}\", health: {{ cmd: valkey-cli ping }} }} }}\n    steps:\n      - uses: ./.github/local\n      - uses: ./.github/local\n      - run: echo \"by=$(cat by.txt)\"\n"
    );
    commit_file(&work, ".github/local/Dockerfile", &dockerfile, "local").await;
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let builds = pipeline_ended(&srv, project, 2, 1).await;
    let log = job_log(&owner, project, builds[0].id).await;
    assert_eq!(builds[0].status, "success", "{log}");
    assert!(log.contains("build: PONG") && log.contains("by=0"), "{log}");
    // built once in the job, run twice
    assert_eq!(log.matches("Building the action's image").count(), 1, "{log}");
    assert_eq!(log.matches("run: PONG").count(), 2, "{log}");
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
}

/// The micro-VM executor with this server: a checkout from the runner's
/// mirror, a service by its name, a JavaScript action, and artifacts and a
/// cache from one job's VM to the next one's.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn jobs_run_in_micro_vms(pool: sqlx::PgPool) {
    let Some((srv, parts)) = vm_server(pool).await else { return };
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "vm").await;
    hello_action(&srv, &owner).await;

    // disks are sparse files: not on a tmpfs
    let dir = tempfile::tempdir_in(&parts).unwrap();
    let (stop, runner) = start_vm_runner(&srv, runner_id, &token, &parts, dir.path()).await;

    let git_image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let service_image = env("FORGUST_TEST_SERVICE_IMAGE", "valkey/valkey:9.2.0-alpine");
    let workflow = format!(
        r#"on: push
jobs:
  produce:
    image: "{git_image}"
    cache: {{ key: deps, paths: [deps] }}
    steps:
      - run: cat README && echo "dirty=$(git status --porcelain | wc -l)" && uname -r
      - id: h
        uses: actions/hello@v1
        with: {{ who: vm }}
      - run: mkdir -p out deps && echo "built ${{{{ steps.h.outputs.loud }}}}" > out/app && echo cached > deps/x
    artifacts: {{ paths: [out] }}
  consume:
    needs: [produce]
    image: "{service_image}" # without git
    cache: {{ key: deps, paths: [deps], policy: pull }}
    services:
      db:
        image: "{service_image}"
        health: {{ cmd: valkey-cli ping, interval: 1s, retries: 20 }}
    steps:
      - run: cat README out/app deps/x && valkey-cli -h db ping
"#
    );
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, "README", "hello from the repo\n", "readme").await;
    commit_file(&work, ".forgust/workflows/ci.yml", &workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let builds = pipeline_ended(&srv, project, 1, 2).await;
    for (name, wants) in [
        (
            "produce",
            &["came from the runner's mirror", "hello from the repo", "dirty=0", "hello vm on v", "Uploaded artifacts: 1 file"][..],
        ),
        (
            "consume",
            &["Service db is healthy", "checking out in the runner's git image", "hello from the repo", "built VM!", "cached", "PONG"],
        ),
    ] {
        let b = builds.iter().find(|b| b.name == name).unwrap();
        let log = job_log(&owner, project, b.id).await;
        eprintln!("{log}");
        assert_eq!(b.status, "success", "{name}: {log}");
        for want in wants {
            assert!(log.contains(want), "{name}: no `{want}` in {log}");
        }
    }
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
}

/// The shell executor as it runs in production: the real `forgust-runner`,
/// root, in a container of this host's distribution (the host it sees),
/// runs its jobs as `forgust-ci`. The steps can read neither the runner's
/// key nor its caches and mirrors; the checkout from its mirror and an
/// artifact (the agent's out file, owned by the job's user) go through.
/// Without an engine, it runs its shell alone; started with `user =
/// "root"`, it refuses.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn the_shell_executor_runs_jobs_as_its_user(pool: sqlx::PgPool) {
    if !enabled() || cli() == "podman" {
        return;
    }
    let _turn = ENGINE.lock().await;
    let (agent, runner_bin) = tokio::join!(tokio::task::spawn_blocking(step_agent), tokio::task::spawn_blocking(runner_binary));
    let (agent, runner_bin) = (agent.unwrap(), runner_bin.unwrap());
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let p = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await;
    let project = p["id"].as_i64().unwrap();
    let r = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "description": "host", "tags": ["rooted"] })).await;
    let (runner_id, token) = (r["id"].as_i64().unwrap(), r["token"].as_str().unwrap().to_owned());

    // its config and key, as `register` writes them, read-only in the container
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let mut cfg = forgust_runner::register::register(&cfg_path, &srv.base, &token, None).await.unwrap();
    cfg.key_file = "runner.key".into();
    // Docker's slots as `register` left them: no engine in the container,
    // the runner goes on with its shell alone
    cfg.shell.slots = 2;
    cfg.shell.user = Some("forgust-ci".into());
    cfg.shell.dir = Some("/var/lib/forgust-builds".into());
    cfg.shell.agent = Some("/opt/forgust/forgust-runner-agent".into());
    cfg.cache.dir = Some("/var/cache/forgust-runner".into());
    cfg.save(&cfg_path).unwrap();
    let image = env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm");
    let start = "useradd --system --create-home --shell /usr/sbin/nologin forgust-ci && exec /opt/forgust/forgust-runner --config /etc/forgust-runner/config.toml run";
    // the runner in a container named `name`, root, its files read-only, `extra` before the image
    let run = |name: &str, extra: &[&str]| {
        let mut args: Vec<String> = vec!["run".into(), "--name".into(), name.into(), "--network".into(), "host".into()];
        for (from, to) in [
            (dir.path(), "/etc/forgust-runner"),
            (&runner_bin, "/opt/forgust/forgust-runner"),
            (&agent, "/opt/forgust/forgust-runner-agent"),
        ] {
            args.extend(["-v".into(), format!("{}:{to}:ro", from.display())]);
        }
        args.extend(extra.iter().map(|s| s.to_string()));
        args.extend([image.clone(), "sh".into(), "-c".into(), start.into()]);
        args
    };
    let engine_with = |args: Vec<String>| async move { engine(&args.iter().map(String::as_str).collect::<Vec<_>>()).await };

    // root as the job user: refused before it connects
    let refused = format!("forgust-test-shell-refused-{runner_id}");
    let (ok, out) = engine_with(run(&refused, &["--rm", "-e", "FORGUST_RUNNER_SHELL__USER=root"])).await;
    assert!(!ok && out.contains("is root"), "{out}");

    let name = format!("forgust-test-shell-{runner_id}");
    let _container = Container(name.clone());
    let (ok, out) = engine_with(run(&name, &["-d"])).await;
    assert!(ok, "{out}");
    eventually("the runner to connect", Duration::from_secs(30), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;

    let workflow = r#"on: push
jobs:
  host:
    runs-on: [rooted]
    checkout: { depth: 1 }
    steps:
      - run: |
          echo "user=$(id -un) head=$(git rev-parse HEAD)"
          cat /etc/forgust-runner/runner.key >/dev/null 2>&1 && echo key-readable || echo key-denied
          ls /var/cache/forgust-runner >/dev/null 2>&1 && echo cache-readable || echo cache-denied
          echo built > out.txt
    artifacts: { paths: [out.txt] }
"#;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let head = must(git(&work, &["rev-parse", "HEAD"]).await).trim().to_string();
    wait_jobs(&srv.state).await;
    let (status, log) = only_job_log(&srv, &owner, project).await;
    let (_, runner_log) = engine(&["logs", &name]).await;
    assert_eq!(status, "success", "{log}\n--- runner:\n{runner_log}");
    assert!(log.contains(&format!("user=forgust-ci head={head}")), "{log}");
    assert!(log.contains("came from the runner's mirror"), "{log}");
    assert!(log.contains("key-denied") && log.contains("cache-denied"), "{log}");
    let id: i64 = sqlx::query_scalar("SELECT id FROM ci_builds").fetch_one(&srv.state.db).await.unwrap();
    let artifacts = forgust_db::ci::artifacts_of_build(&srv.state.db, id).await.unwrap();
    assert!(artifacts.iter().any(|a| a.file_type == "archive"), "{artifacts:?}\n--- runner:\n{runner_log}");
    // its directory goes with it
    eventually("the job's directory to go", Duration::from_secs(10), || async {
        let (ok, _) = engine(&["exec", &name, "test", "-e", &format!("/var/lib/forgust-builds/{id}")]).await;
        (!ok).then_some(())
    })
    .await;
}

/// What `forgust-runner install` asks of systemd: the service started, and
/// whether it runs.
const SYSTEMCTL: &str = r#"#!/bin/sh
pid=/run/forgust-runner.pid
case "$1" in
  enable) setsid $(sed -n 's/^ExecStart=//p' /etc/systemd/system/forgust-runner.service) >/tmp/runner.log 2>&1 </dev/null & echo $! >$pid ;;
  show) case "$*" in *ActiveState*) kill -0 "$(cat $pid)" 2>/dev/null && echo active || echo inactive ;; esac ;;
esac
"#;

/// A machine made a runner by the one command "Add a runner" gives where
/// there is no Docker: from the archive unpacked apart, its files are put in
/// place, the user of its jobs, its config and its service are made, it
/// connects, and a job without an image runs there. Pasted twice, it stays
/// the runner it is.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_machine_becomes_a_runner_in_one_command(pool: sqlx::PgPool) {
    if !enabled() || cli() == "podman" {
        return;
    }
    let _turn = ENGINE.lock().await;
    let (agent, runner_bin) = tokio::join!(tokio::task::spawn_blocking(step_agent), tokio::task::spawn_blocking(runner_binary));
    let (agent, runner_bin) = (agent.unwrap(), runner_bin.unwrap());
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let project = owner.ok_post("/api/v1/projects", json!({ "name": "app" })).await["id"].as_i64().unwrap();
    let r = owner.ok_post(&format!("/api/v1/projects/{project}/runners"), json!({ "host": true, "tags": ["bench"] })).await;
    let (runner_id, token) = (r["id"].as_i64().unwrap(), r["token"].as_str().unwrap());

    let dir = tempfile::tempdir().unwrap();
    let systemctl = dir.path().join("systemctl");
    std::fs::write(&systemctl, SYSTEMCTL).unwrap();
    std::fs::set_permissions(&systemctl, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    // the archive's lib/, without a Node: jobs here run no JavaScript action
    let lib = dir.path().join("lib");
    std::fs::create_dir_all(lib.join("forgust-runner")).unwrap();
    let name = format!("forgust-test-install-{runner_id}");
    let _container = Container(name.clone());
    let mut args: Vec<String> = ["run", "-d", "--name", &name, "--network", "host"].map(String::from).into();
    for (from, to) in [
        (&runner_bin, "/opt/unpacked/bin/forgust-runner"),
        (&agent, "/opt/unpacked/bin/forgust-runner-agent"),
        (&lib, "/opt/unpacked/lib"),
        (&systemctl, "/usr/local/bin/systemctl"),
    ] {
        args.extend(["-v".into(), format!("{}:{to}:ro", from.display())]);
    }
    args.push(env("FORGUST_TEST_GIT_IMAGE", "buildpack-deps:trixie-scm"));
    args.extend(["sh", "-c", "mkdir -p /run/systemd/system && exec sleep infinity"].map(String::from));
    let (ok, out) = engine(&args.iter().map(String::as_str).collect::<Vec<_>>()).await;
    assert!(ok, "{out}");

    let install = ["exec", &name, "/opt/unpacked/bin/forgust-runner", "install", "--url", &srv.base, "--token", token];
    let (ok, out) = engine(&install).await;
    assert!(ok && out.contains(&format!("This machine is runner {runner_id} of {}", srv.base)), "{out}");
    let (ok, out) = engine(&["exec", &name, "sh", "-c", "ls /usr/local/bin/forgust-runner /usr/local/bin/forgust-runner-agent /usr/local/lib/forgust-runner && grep ExecStart= /etc/systemd/system/forgust-runner.service"]).await;
    assert!(ok && out.contains("ExecStart=/usr/local/bin/forgust-runner run"), "put in place, the service runs it there: {out}");
    eventually("the runner to connect", Duration::from_secs(30), || async {
        srv.state.forgust_runners.is_connected(runner_id).then_some(())
    })
    .await;
    // pasted again: that runner's files stay as they are
    let (_, before) = engine(&["exec", &name, "stat", "-c", "%i %Y", "/usr/local/bin/forgust-runner-agent"]).await;
    let (ok, out) = engine(&install).await;
    assert!(!ok && out.contains(&format!("already runner {runner_id}")), "{out}");
    let (_, after) = engine(&["exec", &name, "stat", "-c", "%i %Y", "/usr/local/bin/forgust-runner-agent"]).await;
    assert_eq!(before, after);

    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let workflow = "on: push\njobs:\n  measure:\n    runs-on: [bench]\n    steps: [{ run: 'echo \"user=$(id -un) in=$PWD\"' }]\n";
    commit_file(&work, ".forgust/workflows/ci.yml", workflow, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;
    let (status, log) = only_job_log(&srv, &owner, project).await;
    let (_, runner_log) = engine(&["exec", &name, "cat", "/tmp/runner.log"]).await;
    assert_eq!(status, "success", "{log}\n--- runner:\n{runner_log}");
    assert!(log.contains("user=forgust-ci in=/var/lib/forgust-runner/builds/"), "{log}");
}

/// The marketplace's most used actions, from github.com, one job each
/// (`fixtures/marketplace.yml`), over the server's own TLS: those that work
/// here, and what the others say. Opt in with `FORGUST_TEST_MARKETPLACE` too,
/// a folder for the jobs' logs: it needs github.com, and tells what the
/// actions do today, so CI doesn't run it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn marketplace_actions(pool: sqlx::PgPool) {
    const NO_API: &str = "Forgust doesn't have GitHub's API";
    const NO_ENGINE: &str = "failed to connect to the docker API";
    /// The jobs that fail, and what their log says.
    const FAIL: &[(&str, &str)] = &[
        // the example keys of AWS's documentation, which AWS itself refuses
        ("aws-credentials", "The security token included in the request is invalid"),
        ("docker-qemu", NO_ENGINE),
        ("docker-buildx", NO_ENGINE),
        ("docker-build-push", NO_ENGINE),
        ("gh-release", NO_API),
        ("script-api", NO_API),
        ("script-graphql", NO_API),
        ("create-pull-request", NO_API),
        ("stale", NO_API),
    ];
    /// It takes any error of the API for a merge request that isn't there.
    const DOES_NOTHING: (&str, &str) = ("labeler", "Could not find pull request #1, skipping");
    let logs = std::env::var_os("FORGUST_TEST_MARKETPLACE").map(std::path::PathBuf::from);
    let Some(logs) = logs.filter(|_| enabled()) else {
        eprintln!("skipped: set FORGUST_TEST_MARKETPLACE to a folder for the logs, to run github.com's actions");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let node_dir = test_node_dir(dir.path()).expect("a Node (FORGUST_TEST_NODE_DIR)");
    let _turn = ENGINE.lock().await;
    let srv = TestServer::start_with(pool, |c| c.server.runner_tls_url = "https://localhost:{port}".into()).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "docker").await;
    // the job's token doesn't push
    let push = owner.ok_post("/api/v1/user/tokens", json!({ "name": "push", "scopes": ["write_repository"] })).await;
    owner
        .ok_post(&format!("/api/v1/projects/{project}/variables"), json!({ "key": "PUSH_TOKEN", "value": push["token"], "masked": true }))
        .await;
    let (stop, runner) = start_runner(&srv, runner_id, &token, dir.path(), Some(&node_dir), true).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, "go.mod", "module example.com/app\n\ngo 1.25\n", "go").await;
    commit_file(&work, "main.go", "package main\n\nfunc main() {}\n", "main").await;
    commit_file(&work, "Dockerfile", "FROM scratch\nCOPY main.go /\n", "image").await;
    commit_file(&work, ".forgust/workflows/ci.yml", include_str!("fixtures/marketplace.yml"), "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    let builds = eventually("the jobs to end", Duration::from_secs(1800), || async {
        let pipeline: Option<(i64, Option<String>)> = sqlx::query_as("SELECT id, yaml_errors FROM ci_pipelines WHERE project_id = $1")
            .bind(project)
            .fetch_optional(&srv.state.db)
            .await
            .unwrap();
        let (id, refused) = pipeline?;
        assert_eq!(refused, None, "the pipeline was refused");
        let builds = forgust_db::ci::builds_of_pipeline(&srv.state.db, id).await.unwrap();
        (!builds.is_empty() && builds.iter().all(ended)).then_some(builds)
    })
    .await;
    let mut wrong = vec![];
    for b in &builds {
        let log = job_log(&owner, project, b.id).await;
        std::fs::write(logs.join(format!("{}.log", b.name)), &log).unwrap();
        println!("{:8} {}", b.status, b.name);
        let as_said = match FAIL.iter().find(|(name, _)| *name == b.name) {
            Some((_, why)) => b.status == "failed" && log.contains(why),
            None => b.status == "success" && (b.name != DOES_NOTHING.0 || log.contains(DOES_NOTHING.1)),
        };
        if !as_said {
            wrong.push(&b.name);
        }
    }
    assert!(wrong.is_empty(), "not as said here and in the README: {wrong:?} (logs in {})", logs.display());

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), runner).await.unwrap().unwrap().unwrap();
}
