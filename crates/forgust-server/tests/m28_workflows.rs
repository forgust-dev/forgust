//! `.forgust/workflows` pipelines: one source of CI per commit,
//! one pipeline per triggered workflow, jobs for Forgust runners only.

mod common;

use common::*;
use serde_json::json;

const GITLAB_CI: &str = "test:\n  image: alpine\n  script: [echo from gitlab-ci]\n";

const CI: &str = r#"name: CI
on:
  push: { branches: [main] }
defaults: { image: "alpine:3.20" }
jobs:
  lint:
    steps:
      - run: echo lint
  test:
    needs: [lint]
    matrix: { n: [1, 2] }
    steps:
      - run: echo test ${{ matrix.n }} on ${{ ref }}
  deploy:
    needs: [test]
    when: manual
    steps:
      - run: ./deploy
"#;

const RELEASE: &str = "on: { push: { tags: ['v*'] } }\ndefaults: { image: alpine }\njobs:\n  publish: { steps: [{ run: make publish }] }\n";

const BROKEN: &str = "on: push\njobs:\n  x:\n    image: alpine\n    stepz: []\n";

/// (id, workflow, status, yaml_errors) of the project's pipelines, oldest first.
async fn pipelines(srv: &TestServer, project: i64) -> Vec<(i64, Option<String>, String, Option<String>)> {
    sqlx::query_as("SELECT id, workflow, status, yaml_errors FROM ci_pipelines WHERE project_id = $1 ORDER BY id")
        .bind(project)
        .fetch_all(&srv.state.db)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn workflows_are_the_ci_and_gitlab_ci_is_ignored(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("wf");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    std::fs::write(work.join(".gitlab-ci.yml"), GITLAB_CI).unwrap();
    commit_file(&work, ".forgust/workflows/ci.yml", CI, "ci").await;
    commit_file(&work, ".forgust/workflows/release.yaml", RELEASE, "release").await;
    commit_file(&work, ".forgust/workflows/broken.yml", BROKEN, "broken").await;
    commit_file(&work, ".forgust/workflows/README.md", "not a workflow", "readme").await;
    must(git(&work, &["add", ".gitlab-ci.yml"]).await);
    must(git(&work, &["commit", "-q", "-m", "gitlab-ci"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    wait_jobs(&srv.state).await;

    // broken.yml fails, ci.yml runs; release.yaml (tags only) doesn't, nor does .gitlab-ci.yml
    let p = pipelines(&srv, project).await;
    assert_eq!(p.len(), 2, "{p:?}");
    let (broken, ci) = (&p[0], &p[1]);
    assert_eq!((broken.1.as_deref(), broken.2.as_str()), (Some("broken"), "failed"));
    let err = broken.3.as_deref().unwrap();
    assert!(err.contains(".forgust/workflows/broken.yml:5:5: jobs.x.stepz: unknown key `stepz` (did you mean `steps`?)"), "{err}");
    assert_eq!((ci.1.as_deref(), ci.2.as_str(), ci.3.as_deref()), (Some("CI"), "pending", None));
    // the commit failed, and leads to the pipeline that did, not to the newer one
    let sha = must(git(&work, &["rev-parse", "HEAD"]).await);
    let st = owner.ok_get(&format!("/api/v1/projects/{project}/commit_statuses?shas={sha}")).await;
    assert_eq!(
        st,
        json!([{ "sha": sha, "status": "failed", "pipeline_iid": 1, "pipelines": [
            { "iid": 2, "workflow": "CI", "status": "pending" }, { "iid": 1, "workflow": "broken", "status": "failed" }] }])
    );
    // their badges: the commit's, and each workflow's (its name, or its file's)
    for (query, key, value) in [
        ("", "pipeline", "failed"),
        ("?workflow=CI", "CI", "pending"),
        ("?workflow=ci.yml&key_text=tests", "tests", "pending"),
        ("?workflow=Nope", "Nope", "unknown"),
    ] {
        let (status, svg) = owner.get_bytes(&format!("/acme/platform/api/-/badges/main/pipeline.svg{query}")).await;
        let svg = String::from_utf8(svg).unwrap();
        assert!(status == 200 && svg.contains(&format!("aria-label=\"{key}: {value}\"")), "{query}: {svg}");
    }
    assert_eq!(Client::new(&srv.base).get_bytes("/acme/platform/api/-/badges/main/pipeline.svg").await.0, 404, "a private project");
    let pipeline = forgust_db::ci::pipeline(&srv.state.db, ci.0).await.unwrap().unwrap();
    assert_eq!((pipeline.workflow.as_str(), pipeline.workflow_file.as_str()), ("CI", ".forgust/workflows/ci.yml"));

    let builds = forgust_db::ci::builds_of_pipeline(&srv.state.db, ci.0).await.unwrap();
    let shown: Vec<_> = builds.iter().map(|b| (b.name.as_str(), b.status.as_str(), b.depth, b.when_.as_str())).collect();
    assert_eq!(
        shown,
        [
            ("lint", "pending", 0, "on_success"),
            ("test (1)", "created", 1, "on_success"),
            ("test (2)", "created", 1, "on_success"),
            ("deploy", "created", 2, "manual"),
        ]
    );
    // one column per depth in `needs`, each listed once;
    // the pipeline page groups jobs by `depth`
    let iid: i64 = sqlx::query_scalar("SELECT iid FROM ci_pipelines WHERE id = $1").bind(ci.0).fetch_one(&srv.state.db).await.unwrap();
    let p = owner.ok_get(&format!("/api/v1/projects/{project}/pipelines/{iid}")).await;
    assert_eq!(p["columns"], json!([0, 1, 2]));
    // where it comes from
    assert_eq!((&p["workflow"], &p["workflow_file"]), (&json!("CI"), &json!(".forgust/workflows/ci.yml")));
    // a pending job names its file
    let job = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{}", builds[0].id)).await;
    assert_eq!((&job["workflow_file"], &job["image"]), (&json!(".forgust/workflows/ci.yml"), &json!("alpine:3.20")));
    assert_eq!(builds[3].needs, ["test (1)", "test (2)"]);
    let planned = forgust_server::ci::workflows::planned_job(&builds[2]).expect("a workflow job");
    assert!(planned.steps.iter().any(|s| matches!(&s.kind,
        forgust_runner_protocol::job::StepKind::Run { script, .. } if script.as_plain() == Some("echo test 2 on main"))));

    // queued for a runner
    let queued: Vec<(i64,)> = sqlx::query_as("SELECT build_id FROM ci_pending_jobs").fetch_all(&srv.state.db).await.unwrap();
    assert_eq!(queued, [(builds[0].id,)]);

    // a tag runs release.yaml (and broken.yml, which runs on every push)
    must(git(&work, &["tag", "v1.0"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "v1.0"]).await);
    wait_jobs(&srv.state).await;
    let p = pipelines(&srv, project).await;
    let new: Vec<_> = p[2..].iter().map(|p| (p.1.as_deref().unwrap(), p.2.as_str())).collect();
    assert_eq!(new, [("broken", "failed"), ("release", "pending")]);

    // without workflow files, no CI: .gitlab-ci.yml is an ordinary file
    must(git(&work, &["rm", "-q", "-r", ".forgust"]).await);
    must(git(&work, &["commit", "-q", "-m", "only gitlab-ci"]).await);
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(pipelines(&srv, project).await.len(), 4);

    // whether the commit broke main: only what its push there started says so
    let on = async |branch: &str| {
        let st = owner.ok_get(&format!("/api/v1/projects/{project}/commit_statuses?shas={sha}&ref={branch}")).await;
        (st[0]["status"].clone(), st[0]["on_ref"].clone())
    };
    let told = |status: &str, iid: i64| (json!("failed"), json!({ "status": status, "pipeline_iid": iid }));
    assert_eq!(on("main").await, told("failed", 1));
    assert_eq!(on("another").await, (json!("failed"), json!(null)));
    // that went through: the tag's own, which failed, and one that runs each night are not main's
    sqlx::query("UPDATE ci_pipelines SET status = 'success' WHERE NOT tag").execute(&srv.state.db).await.unwrap();
    let failed = async |source: &str, file: &str| {
        let add = "INSERT INTO ci_pipelines (project_id, iid, ref, sha, source, status, workflow, workflow_file)
                   SELECT $1, max(iid) + 1, 'main', $2, $3, 'failed', $4, $4 FROM ci_pipelines WHERE project_id = $1";
        sqlx::query(add).bind(project).bind(&sha).bind(source).bind(file).execute(&srv.state.db).await.unwrap();
    };
    failed("schedule", ".forgust/workflows/nightly.yml").await;
    assert_eq!(on("main").await, told("success", 2));
    // one of its own, run again by hand
    failed("web", ".forgust/workflows/ci.yml").await;
    assert_eq!(on("main").await, told("failed", 6));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_manual_run_takes_inputs(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("wf");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let wf = "on:\n  manual:\n    inputs:\n      target: { type: choice, options: [staging, production], required: true }\n\
              defaults: { image: alpine }\njobs:\n  go: { steps: [{ run: 'deploy ${{ inputs.target }}' }] }\n";
    commit_file(&work, ".forgust/workflows/deploy.yml", wf, "deploy").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    wait_jobs(&srv.state).await;
    assert!(pipelines(&srv, project).await.is_empty(), "a push doesn't trigger it");

    let run = |vars: serde_json::Value| {
        let owner = &owner;
        async move { owner.post(&format!("/api/v1/projects/{project}/pipelines"), json!({ "ref": "main", "variables": vars })).await }
    };
    let (status, body) = run(json!([{ "key": "target", "value": "staging" }])).await;
    assert_eq!(status, 200, "{body}");
    let p = pipelines(&srv, project).await;
    assert_eq!((p[0].1.as_deref(), p[0].2.as_str()), (Some("deploy"), "pending"));
    let b = &forgust_db::ci::builds_of_pipeline(&srv.state.db, p[0].0).await.unwrap()[0];
    let job = forgust_server::ci::workflows::planned_job(b).unwrap();
    assert!(job.steps.iter().any(|s| matches!(&s.kind,
        forgust_runner_protocol::job::StepKind::Run { script, .. } if script.as_plain() == Some("deploy staging"))));

    // a wrong input makes a failed pipeline that says so
    let (status, _) = run(json!([{ "key": "target", "value": "moon" }])).await;
    assert_eq!(status, 200);
    let last = pipelines(&srv, project).await.pop().unwrap();
    assert_eq!(last.2, "failed");
    assert!(last.3.unwrap().contains("`moon` is not one of staging, production"));
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_workflows_file_that_isnt_a_folder_is_no_ci(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("wf");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    std::fs::write(work.join(".gitlab-ci.yml"), GITLAB_CI).unwrap();
    must(git(&work, &["add", ".gitlab-ci.yml"]).await);
    // `.forgust/workflows` is a file here, not a folder of workflows
    commit_file(&work, ".forgust/workflows", "not a folder", "odd").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    wait_jobs(&srv.state).await;
    assert!(pipelines(&srv, project).await.is_empty());
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_workflow_whose_if_is_false_makes_no_pipeline(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, _, _) = project_runner(&owner, "forgust").await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let wf = |cond: &str| {
        format!(
            "on: [push, manual]\nif: {cond}\nconcurrency: one\ndefaults: {{ image: alpine }}\njobs:\n  j: {{ steps: [{{ run: x }}] }}\n"
        )
    };
    let (main, other) = (wf("github.ref_name == 'main'"), wf("github.ref_name != 'main'"));
    let files = [(".forgust/workflows/main.yml", main.as_str()), (".forgust/workflows/other.yml", other.as_str())];
    push_files(&srv, &work, "alice", "alice/app", "main", &files, "ci").await;
    let made = pipelines(&srv, project).await;
    assert_eq!(made.iter().map(|p| p.1.as_deref()).collect::<Vec<_>>(), [Some("main")], "no failed one either");
    // run by hand, it says why nothing ran
    let url = format!("/api/v1/projects/{project}/pipelines");
    let (status, body) = owner.post(&url, json!({ "ref": "main", "workflow": ".forgust/workflows/other.yml" })).await;
    assert_eq!((status, body.to_string().contains("`if:`")), (400, true), "{body}");
    assert_eq!(pipelines(&srv, project).await.len(), 1);
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn each_manual_workflow_takes_its_own_inputs(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("wf");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    // also on push: a required input doesn't stop it (inputs are empty there)
    let deploy = "on:\n  push:\n  manual:\n    inputs:\n      target: { type: choice, options: [staging, production], required: true }\n\
                  defaults: { image: alpine }\njobs:\n  go: { steps: [{ run: 'deploy [${{ inputs.target }}]' }] }\n";
    let docs = "on:\n  manual:\n    inputs:\n      lang: { default: en }\n\
                defaults: { image: alpine }\njobs:\n  build: { steps: [{ run: 'docs ${{ inputs.lang }}' }] }\n";
    commit_file(&work, ".forgust/workflows/deploy.yml", deploy, "deploy").await;
    commit_file(&work, ".forgust/workflows/docs.yml", docs, "docs").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    wait_jobs(&srv.state).await;
    let script = |b: &forgust_db::ci::Build| {
        let job = forgust_server::ci::workflows::planned_job(b).unwrap();
        job.steps
            .iter()
            .find_map(|s| match &s.kind {
                forgust_runner_protocol::job::StepKind::Run { script, .. } => script.as_plain().map(str::to_owned),
                _ => None,
            })
            .unwrap()
    };
    let p = pipelines(&srv, project).await;
    assert_eq!(p.len(), 1, "{p:?}");
    assert_eq!((p[0].1.as_deref(), p[0].2.as_str()), (Some("deploy"), "pending"), "{:?}", p[0].3);
    let b = &forgust_db::ci::builds_of_pipeline(&srv.state.db, p[0].0).await.unwrap()[0];
    assert_eq!(script(b), "deploy []");

    // one run, both workflows: each takes the variables it declares; the
    // others (and an ordinary CI variable) stay pipeline variables
    let vars = json!([
        { "key": "target", "value": "staging" },
        { "key": "lang", "value": "fr" },
        { "key": "VERBOSE", "value": "1" },
    ]);
    let (status, body) = owner.post(&format!("/api/v1/projects/{project}/pipelines"), json!({ "ref": "main", "variables": vars })).await;
    assert_eq!(status, 200, "{body}");
    let p = pipelines(&srv, project).await;
    let new: Vec<_> = p[1..].iter().map(|p| (p.1.as_deref().unwrap(), p.2.as_str(), p.3.as_deref())).collect();
    assert_eq!(new, [("deploy", "pending", None), ("docs", "pending", None)]);
    let deploy_b = &forgust_db::ci::builds_of_pipeline(&srv.state.db, p[1].0).await.unwrap()[0];
    let docs_b = &forgust_db::ci::builds_of_pipeline(&srv.state.db, p[2].0).await.unwrap()[0];
    assert_eq!((script(deploy_b), script(docs_b)), ("deploy [staging]".to_string(), "docs fr".to_string()));
    let enc = forgust_db::ci::pipeline_variables(&srv.state.db, p[2].0).await.unwrap().unwrap();
    let stored: Vec<(String, String)> = srv.state.secrets.decrypt_json(&enc).unwrap();
    assert!(stored.contains(&("VERBOSE".into(), "1".into())), "{stored:?}");
}

/// What Run pipeline's form reads: the workflows run by hand and their typed
/// inputs; and a run of the one it chose, an input's `-` in its name too.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_manual_workflow_says_its_inputs_and_runs_alone(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let deploy = "name: Deploy\non:\n  manual:\n    inputs:\n      target: { type: choice, options: [staging, production], required: true, description: Where to }\n      \
                  dry-run: { type: boolean, default: true }\n      count: { type: number }\n      note: {}\n\
                  defaults: { image: alpine }\njobs:\n  go: { steps: [{ run: 'deploy ${{ inputs.target }} ${{ inputs.dry-run }}' }] }\n";
    let docs = "on: manual\ndefaults: { image: alpine }\njobs:\n  d: { steps: [{ run: docs }] }\n";
    let files = [
        (".forgust/workflows/a.yml", deploy),
        (".forgust/workflows/b.yml", docs),
        (".forgust/workflows/c.yml", RELEASE),
        (".forgust/workflows/d.yml", BROKEN),
    ];
    push_files(&srv, &work, "alice", "alice/app", "main", &files, "ci").await;
    let url = format!("/api/v1/projects/{project}/manual_workflows?ref=");
    let w = owner.ok_get(&format!("{url}main")).await;
    let named: Vec<_> = w.as_array().unwrap().iter().map(|w| (w["name"].as_str().unwrap(), w["error"].is_null())).collect();
    assert_eq!(named, [("Deploy", true), ("b", true), (".forgust/workflows/d.yml", false)], "{w}");
    let input = |name: &str, kind: &str, required: bool| json!({ "name": name, "kind": kind, "required": required, "description": null, "default": null, "options": [] });
    let mut target = input("target", "choice", true);
    target["description"] = json!("Where to");
    target["options"] = json!(["staging", "production"]);
    let mut dry = input("dry-run", "boolean", false);
    dry["default"] = json!("true");
    assert_eq!(w[0]["inputs"], json!([target, dry, input("count", "number", false), input("note", "string", false)]));
    assert_eq!(owner.get(&format!("{url}nope")).await.0, 404);
    // a private project's stay its own
    let bob = srv.user("bob", false).await;
    assert_eq!(bob.get(&format!("{url}main")).await.0, 404);
    // whoever may not run them there knows it beforehand
    let protected = json!({ "name": "main", "push_access_level": "maintainer", "merge_access_level": "maintainer" });
    owner.ok_post(&format!("/api/v1/projects/{project}/protected_branches"), protected).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "bob", "access_level": "developer" })).await;
    let may = async |c: &Client| c.ok_get(&format!("{url}main")).await[0]["can_run"].clone();
    assert_eq!((may(&owner).await, may(&bob).await), (json!(true), json!(false)));

    let before = pipelines(&srv, project).await.len();
    let run = |workflow: &str| {
        json!({ "ref": "main", "workflow": workflow,
                "variables": [{ "key": "target", "value": "staging" }, { "key": "dry-run", "value": "false" }] })
    };
    let pipelines_url = format!("/api/v1/projects/{project}/pipelines");
    let p = owner.ok_post(&pipelines_url, run(".forgust/workflows/a.yml")).await;
    assert_eq!(p["workflow"], "Deploy", "{p}");
    assert_eq!(pipelines(&srv, project).await.len(), before + 1, "it alone, not the broken one either");
    let job = runner.next_where(&srv, |j| j.job.name == "go").await;
    assert_eq!(job.job.steps[1].name, "Run deploy staging false", "after the checkout");
    assert_eq!((job.value("target"), job.value("dry-run")), (Some("staging"), None), "no variable has a dash in its name");
    // a dash is an input's only: misspelled, it would reach no job
    let mut wrong = run(".forgust/workflows/a.yml");
    wrong["variables"][1]["key"] = json!("dry-runs");
    let (status, body) = owner.post(&pipelines_url, wrong).await;
    assert_eq!((status, body.to_string().contains("dry-runs")), (400, true), "{body}");
    let (status, body) = owner
        .post(
            &pipelines_url,
            json!({ "ref": "main", "workflow": ".forgust/workflows/b.yml", "variables": [{ "key": "dry-run", "value": "true" }] }),
        )
        .await;
    assert_eq!(status, 400, "another workflow's: {body}");
    let schedule =
        |key: &str| json!({ "description": "s", "cron": "0 3 * * *", "ref": "main", "variables": [{ "key": key, "value": "true" }] });
    let schedules = format!("/api/v1/projects/{project}/pipeline_schedules");
    assert_eq!(owner.post(&schedules, schedule("dry-runs")).await.0, 400);
    owner.ok_post(&schedules, schedule("dry-run")).await;
    // one workflow, or all that run by hand
    let mut one = schedule("target");
    one["variables"][0]["value"] = json!("production");
    one["workflow"] = json!(".forgust/workflows/a.yml");
    let s = owner.ok_post(&schedules, one.clone()).await;
    assert_eq!((&s["workflow"], &s["workflow_file"]), (&one["workflow"], &json!(null)), "{s}");
    let before = pipelines(&srv, project).await.len();
    owner.ok_post(&format!("{schedules}/{}/play", s["id"]), json!({})).await;
    assert_eq!(pipelines(&srv, project).await.len(), before + 1, "it alone");
    let job = runner.next_where(&srv, |j| j.job.name == "go").await;
    assert_eq!(job.job.steps[1].name, "Run deploy production true", "its input, and the other's default");
    // one that does not run by hand is refused, but for a paused schedule: it may be gone since
    let mut gone = one.clone();
    gone["workflow"] = json!(".forgust/workflows/c.yml");
    assert_eq!(owner.post(&schedules, gone.clone()).await.0, 400);
    gone["active"] = json!(false);
    let url = format!("{schedules}/{}", s["id"]);
    assert_eq!(owner.ok_put(&url, gone).await["workflow"], ".forgust/workflows/c.yml");
    // played, it fails and says why
    owner.ok_post(&format!("{url}/play"), json!({})).await;
    let (_, _, status, why) = pipelines(&srv, project).await.into_iter().max_by_key(|p| p.0).unwrap();
    let why = why.unwrap_or_default();
    assert_eq!((status.as_str(), why.contains("no longer runs by hand")), ("failed", true), "{why}");
    // nor without what its workflow requires, or with what it refuses
    let mut without = one.clone();
    without["variables"] = json!([]);
    assert!(owner.post(&schedules, without).await.1.to_string().contains("`target` is required"));
    let mut wrong = one.clone();
    wrong["variables"][0]["value"] = json!("moon");
    assert_eq!(owner.post(&schedules, wrong).await.0, 400);
    // without one: all of them, as before
    one.as_object_mut().unwrap().remove("workflow");
    assert_eq!(owner.ok_put(&url, one).await["workflow"], json!(null));
    let before = pipelines(&srv, project).await.len();
    owner.ok_post(&format!("{url}/play"), json!({})).await;
    assert_eq!(pipelines(&srv, project).await.len(), before + 3, "the broken file's too");
    // paused, it is not checked: its workflow may have lost the input since
    let mut paused = schedule("dry-runs");
    paused["active"] = json!(false);
    owner.ok_post(&schedules, paused).await;
    // one that is not run by hand
    let (status, body) = owner.post(&pipelines_url, run(".forgust/workflows/c.yml")).await;
    assert_eq!(status, 400, "{body}");
}

#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_failed_insert_leaves_the_pipelines_before_it_running(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("olivia", false).await;
    let (_org, _sub, project) = org_project(&owner).await;
    let work = srv.work_dir("wf");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/a.yml", RELEASE.replace("tags: ['v*']", "branches: [main]").as_str(), "a").await;
    // the database refuses b's job, so b's insert fails
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_boom() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF NEW.name = 'boom' THEN RAISE EXCEPTION 'boom'; END IF; RETURN NEW; END $$;
         CREATE TRIGGER refuse_boom BEFORE INSERT ON ci_builds FOR EACH ROW EXECUTE FUNCTION refuse_boom();",
    )
    .execute(&srv.state.db)
    .await
    .unwrap();
    let b = "on: push\ndefaults: { image: alpine }\njobs:\n  boom: { steps: [{ run: x }] }\n";
    commit_file(&work, ".forgust/workflows/b.yml", b, "b").await;
    must(git(&work, &["push", "-q", &srv.http_url("olivia", "acme/platform/api"), "main"]).await);
    wait_jobs(&srv.state).await;
    let p = pipelines(&srv, project).await;
    assert_eq!(p.len(), 1, "{p:?}");
    // a's pipeline was started before b's failed: not left `created`
    assert_eq!((p[0].1.as_deref(), p[0].2.as_str()), (Some("a"), "pending"));
}

/// A workflow job's `coverage` regex reads its log; the security reports a
/// project's own workflow uploads become findings;
/// the reports only Forgust's own pipelines upload are refused.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn coverage_and_security_reports_of_a_workflow_job(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  test:\n    coverage: '/Total: (\\d+(?:\\.\\d+)?)%/'\n    steps: [{ run: make test }]\n    artifacts: { reports: { sast: gl-sast.json } }\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);

    let job = runner.next().await;
    let id = job.job.id.0;
    job.line("Coverage report");
    job.line("Total: 87.5%");
    assert_eq!(job.upload("ai_review", b"{}").await, 400, "Forgust's own pipelines only");
    let sast = std::fs::read(format!("{}/tests/fixtures/security/semgrep-sast.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
    job.complete(&srv, &[("sast", &sast)], Outcome::Success).await;

    let coverage: Option<f64> =
        sqlx::query_scalar("SELECT coverage FROM ci_builds WHERE id = $1").bind(id).fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(coverage, Some(87.5));
    let found = owner.ok_get(&format!("/api/v1/projects/{project}/security/findings")).await;
    assert!(found["counts"]["high"].as_i64().unwrap_or(0) > 0, "{found}");
}

/// A job's outputs reach the jobs that need it, with how it ended, by its key
/// (a matrix's jobs as one).
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn job_outputs_reach_the_jobs_that_need_them(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = r#"on: push
defaults: { image: alpine }
jobs:
  build:
    matrix: { arch: [amd64, arm64] }
    outputs: { version: "${{ steps.v.outputs.version }}" }
    steps: [{ id: v, run: echo version=1.2.3 >> $FORGUST_OUTPUT }]
  test:
    needs: [build]
    env: { VERSION: "${{ needs.build.outputs.version }}" }
    steps: [{ run: "echo $VERSION ${{ needs.build.result }}" }]
"#;
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);

    for _ in 0..2 {
        let build = runner.next().await;
        assert_eq!(build.job.outputs.len(), 1, "the agent evaluates them: {:?}", build.job.outputs);
        let arch = if build.job.name.contains("amd64") { "amd64" } else { "arm64" };
        // its place in the matrix, as GitLab's `parallel:` jobs get it
        assert_eq!(build.value("CI_NODE_INDEX"), Some(if arch == "amd64" { "1" } else { "2" }));
        assert_eq!(build.value("CI_NODE_TOTAL"), Some("2"));
        build.finish_with_outputs(Outcome::Success, &[("version", "1.2.3"), ("arch", arch)]);
    }
    let test = runner.next().await;
    assert_eq!(test.job.name, "test");
    assert_eq!((test.value("CI_NODE_INDEX"), test.value("CI_NODE_TOTAL")), (None, Some("1")), "no matrix");
    let need = test.job.needs.get("build").unwrap_or_else(|| panic!("{:?}", test.job.needs));
    assert_eq!(need.result, "success");
    assert_eq!(need.outputs.get("version").map(String::as_str), Some("1.2.3"));
    assert!(need.outputs.contains_key("arch"), "the matrix's outputs merged: {need:?}");
    test.complete(&srv, &[], Outcome::Success).await;
}

/// A workflow job's `environment:` deploys as a `.gitlab-ci.yml` job's does
/// (its variables, its deployment, its stop job), and its `id-tokens` are
/// OIDC tokens that name the environment.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn environments_and_id_tokens_of_a_workflow(pool: sqlx::PgPool) {
    use base64::Engine as _;
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = r#"on: push
defaults: { image: alpine }
jobs:
  deploy:
    environment: { name: "review/${{ ref }}", url: "https://${{ ref }}.example.com", on-stop: stop, auto-stop-in: 1 week }
    id-tokens: { CLOUD_TOKEN: { aud: https://cloud.example } }
    steps: [{ run: ./deploy }]
  stop:
    name: Stop the review app
    environment: { name: "review/${{ ref }}", action: stop }
    when: manual
    steps: [{ run: ./teardown }]
"#;
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);

    let job = runner.next().await;
    assert_eq!(job.job.name, "deploy");
    assert_eq!(job.value("CI_ENVIRONMENT_NAME"), Some("review/main"));
    assert_eq!(job.value("CI_ENVIRONMENT_URL"), Some("https://main.example.com"));
    assert_eq!(job.value("CI_ENVIRONMENT_ACTION"), Some("start"));
    assert!(job.masked("CLOUD_TOKEN"));
    let jwt = job.get("CLOUD_TOKEN").unwrap();
    let claims: serde_json::Value =
        serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1).unwrap()).unwrap()).unwrap();
    assert_eq!((claims["aud"].as_str(), claims["environment"].as_str()), (Some("https://cloud.example"), Some("review/main")), "{claims}");
    // running once the server marked the job started, a moment after handing it out
    eventually("the deployment to run", std::time::Duration::from_secs(10), || async {
        let envs = owner.ok_get(&format!("/api/v1/projects/{project}/environments")).await;
        (envs[0]["name"] == "review/main" && envs[0]["last_deployment"]["status"] == "running").then_some(())
    })
    .await;
    let id = job.job.id.0;
    job.complete(&srv, &[], Outcome::Success).await;
    let envs = owner.ok_get(&format!("/api/v1/projects/{project}/environments")).await;
    let env = &envs[0];
    assert_eq!(env["last_deployment"]["status"], "success", "{env}");
    assert_eq!((env["state"].as_str(), env["external_url"].as_str()), (Some("available"), Some("https://main.example.com")));
    assert!(env["auto_stop_at"].is_string() && env["stop_build_id"].is_i64(), "{env}");
    let eid = env["id"].as_i64().unwrap();
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{id}")).await["environment"]["id"], eid);

    // stopping it runs the stop job
    owner.ok_post(&format!("/api/v1/projects/{project}/environments/{eid}/stop"), json!({})).await;
    let stop = runner.next().await;
    assert_eq!((stop.job.name.as_str(), stop.value("CI_ENVIRONMENT_ACTION")), ("Stop the review app", Some("stop")));
    stop.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{project}/environments/{eid}")).await["state"], "stopped");
}

/// A workflow job's `pages:` publishes its folder of the artifacts as the
/// project's site, and its `release:` makes the release once it passed.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn pages_and_releases_of_a_workflow(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.pages.domain = "pages.test".into();
        c.pages.http = true;
    })
    .await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    owner.ok_put(&format!("/api/v1/projects/{project}"), json!({ "name": "app", "description": "", "visibility": "public" })).await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = r#"on: push
defaults: { image: alpine }
jobs:
  site:
    pages: true
    release:
      tag-name: v1.0
      name: Release ${{ ref }}
      assets: { links: [{ name: site, url: "https://alice.pages.test/app" }] }
    steps: [{ run: make site }]
"#;
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);

    let job = runner.next().await;
    assert_eq!(job.value("CI_PAGES_URL"), Some("http://alice.pages.test/app"));
    let zip = zip_of(&srv.work_dir("site"), &[("public/index.html", "<h1>home</h1>")]).await;
    job.complete(&srv, &[("archive", &zip)], Outcome::Success).await;
    let info = owner.ok_get(&format!("/api/v1/projects/{project}/pages")).await;
    assert_eq!(info["deployment"]["publish"], "public", "{info}");
    let release = owner.ok_get(&format!("/api/v1/projects/{project}/releases/v1.0")).await;
    assert_eq!(release["name"], "Release main", "{release}");
    assert_eq!(release["links"][0]["name"], "site", "{release}");
}

/// The status of each of the project's pipelines, oldest first.
async fn statuses(srv: &TestServer, project: i64) -> Vec<String> {
    pipelines(srv, project).await.into_iter().map(|(_, _, s, _)| s).collect()
}

/// `concurrency`: on a job, one job of the group runs at a time; on the
/// workflow, one pipeline of the group runs, the newest waits (replacing
/// one that waited), and starts once the running one ends.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn concurrency_of_jobs_and_pipelines(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    let ci = r#"on: push
concurrency: "ci-${{ ref }}"
defaults: { image: alpine }
jobs:
  a: { concurrency: deploy, steps: [{ run: ./a }] }
  b: { concurrency: deploy, steps: [{ run: ./b }] }
"#;
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);

    // one job of the group at a time
    let first = runner.next().await;
    assert!(runner.idle().await, "the other job of `deploy` waits");
    let waiting: Vec<String> = sqlx::query_scalar("SELECT status FROM ci_builds WHERE project_id = $1 AND status = 'waiting_for_resource'")
        .bind(project)
        .fetch_all(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(waiting.len(), 1);

    // two more pushes while it runs: the last one waits, the one between is canceled
    for n in 1..=2 {
        commit_file(&work, "README.md", &format!("{n}\n"), "more").await;
        must(git(&work, &["push", "-q", &url, "main"]).await);
        wait_jobs(&srv.state).await;
    }
    assert_eq!(statuses(&srv, project).await, ["running", "canceled", "waiting_for_resource"]);
    assert!(runner.idle().await, "nothing of a waiting pipeline is handed out");

    first.complete(&srv, &[], Outcome::Success).await;
    let second = runner.next().await;
    let second_pipeline = second.job.pipeline_id;
    second.complete(&srv, &[], Outcome::Success).await;
    let pipelines_now = pipelines(&srv, project).await;
    assert_eq!(pipelines_now[0].2, "success");
    assert_eq!(second_pipeline, pipelines_now[0].0, "the first pipeline's other job");
    // the waiting pipeline goes once the first one ended
    let next = runner.next().await;
    assert_eq!(next.job.pipeline_id, pipelines_now[2].0);
    next.complete(&srv, &[], Outcome::Success).await;
    let last = runner.next().await;
    last.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(statuses(&srv, project).await, ["success", "canceled", "success"]);
}

/// Its job takes `prod`. As `a-hold.yml`, it's planned before `b-ci.yml`.
const HOLD_PROD: &str = "name: Hold\non: push\ndefaults: { image: alpine }\njobs:\n  h: { concurrency: prod, steps: [{ run: x }] }\n";
/// One pipeline at a time in `ci`, its job waiting for `prod`.
const CI_PROD: &str =
    "name: CI\non: push\nconcurrency: ci\ndefaults: { image: alpine }\njobs:\n  d: { concurrency: prod, steps: [{ run: x }] }\n";

/// The ids and statuses of the project's pipelines of workflow `name`, oldest first.
async fn workflow_pipelines(srv: &TestServer, project: i64, name: &str) -> (Vec<i64>, Vec<String>) {
    sqlx::query_as::<_, (i64, String)>("SELECT id, status FROM ci_pipelines WHERE project_id = $1 AND workflow = $2 ORDER BY id")
        .bind(project)
        .bind(name)
        .fetch_all(&srv.state.db)
        .await
        .unwrap()
        .into_iter()
        .unzip()
}

/// What holds a workflow's `concurrency` group: a pipeline whose job waits
/// for a resource group still does (it isn't canceled as one that waited);
/// one only a manual job is left to doesn't.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_holds_a_concurrency_group(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    // the next push would cancel the first one as redundant (none of its jobs started)
    let settings = format!("/api/v1/projects/{project}/ci/settings");
    let mut s = owner.ok_get(&settings).await;
    s["auto_cancel_redundant"] = json!(false);
    owner.ok_put(&settings, s).await;
    commit_file(&work, ".forgust/workflows/a-hold.yml", HOLD_PROD, "hold").await;
    commit_file(&work, ".forgust/workflows/b-ci.yml", CI_PROD, "ci").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let h = runner.next().await;
    assert_eq!(h.job.name, "h");
    let ci = || async { workflow_pipelines(&srv, project, "CI").await.1 };
    // its job waits for `prod`
    eventually("CI to wait for `prod`", std::time::Duration::from_secs(10), || async {
        (ci().await == ["waiting_for_resource"]).then_some(())
    })
    .await;
    // a new push of CI: the first one holds the group, it isn't canceled
    must(git(&work, &["rm", "-q", ".forgust/workflows/a-hold.yml"]).await);
    must(git(&work, &["commit", "-q", "-m", "no hold"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(ci().await, ["waiting_for_resource", "waiting_for_resource"]);
    h.complete(&srv, &[], Outcome::Success).await;
    let d = runner.next().await;
    assert_eq!(d.job.pipeline_id, workflow_pipelines(&srv, project, "CI").await.0[0]);
    d.complete(&srv, &[], Outcome::Success).await;
    let d = runner.next().await;
    d.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(ci().await, ["success", "success"]);

    // a pipeline left with a manual job doesn't hold the group
    let manual = "name: CI\non: push\nconcurrency: ci\ndefaults: { image: alpine }\njobs:\n  d: { when: manual, steps: [{ run: x }] }\n";
    commit_file(&work, ".forgust/workflows/b-ci.yml", manual, "manual").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    commit_file(&work, "README.md", "x\n", "more").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(ci().await, ["success", "success", "manual", "manual"]);
}

/// A pipeline that waits for its workflow's `concurrency` group still
/// auto-cancels (on by default) the older ones it makes redundant: one whose
/// job waits for a resource group is canceled, and the group goes to the new
/// one.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_waiting_pipeline_cancels_redundant_ones(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    commit_file(&work, ".forgust/workflows/a-hold.yml", HOLD_PROD, "hold").await;
    commit_file(&work, ".forgust/workflows/b-ci.yml", CI_PROD, "ci").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let h = runner.next().await;
    eventually("CI to wait for `prod`", std::time::Duration::from_secs(10), || async {
        (workflow_pipelines(&srv, project, "CI").await.1 == ["waiting_for_resource"]).then_some(())
    })
    .await;
    // the second push of CI would wait for the group: the first one, none of
    // whose jobs started, is redundant
    commit_file(&work, "README.md", "1\n", "more").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let (ids, statuses) = workflow_pipelines(&srv, project, "CI").await;
    assert_eq!(statuses, ["canceled", "waiting_for_resource"]);
    h.complete(&srv, &[], Outcome::Success).await;
    // the second one's job had only `prod` to wait for
    let mut d = runner.next().await;
    while d.job.name != "d" {
        d.complete(&srv, &[], Outcome::Success).await;
        d = runner.next().await;
    }
    assert_eq!(d.job.pipeline_id, ids[1]);
}

/// A retried or played job brings its pipeline back into its workflow's
/// `concurrency` group: it waits while another pipeline of the group runs
/// (another job played meanwhile too), and goes once that one ended.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn retried_and_played_jobs_wait_for_the_group(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    let ci = "on: push\nconcurrency: ci\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: ./t }] }\n  d: { needs: [t], when: manual, steps: [{ run: ./d }] }\n  e: { needs: [t], when: manual, steps: [{ run: ./e }] }\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let t1 = runner.next().await;
    let first = t1.job.pipeline_id;
    let t1_id = t1.job.id.0;
    t1.complete(&srv, &[], Outcome::Success).await;
    wait_jobs(&srv.state).await;
    // only its manual jobs are left: it doesn't hold the group, the next push runs
    commit_file(&work, "README.md", "1\n", "more").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let t2 = runner.next().await;
    let second = t2.job.pipeline_id;
    assert_ne!(second, first);
    let status_of = |id: i64| {
        let db = srv.state.db.clone();
        async move { forgust_db::ci::pipeline(&db, id).await.unwrap().unwrap().status }
    };
    let latest = |pipeline: i64, name: &'static str| {
        let db = srv.state.db.clone();
        async move {
            let builds = forgust_db::ci::builds_of_pipeline(&db, pipeline).await.unwrap();
            builds.into_iter().find(|b| b.name == name && !b.retried).unwrap().id
        }
    };
    let play = |id: i64| {
        let path = format!("/api/v1/projects/{project}/jobs/{id}/play");
        let owner = &owner;
        async move { owner.ok_post(&path, json!({})).await }
    };

    // playing the first one's deploy: it waits for the running one, and so
    // does the job played after it
    play(latest(first, "d").await).await;
    assert_eq!(status_of(first).await, "waiting_for_resource");
    play(latest(first, "e").await).await;
    assert_eq!(status_of(first).await, "waiting_for_resource");
    assert!(runner.idle().await, "the played jobs wait for the group");
    t2.complete(&srv, &[], Outcome::Success).await;
    let (a, b) = (runner.next().await, runner.next().await);
    let mut names = [a.job.name.clone(), b.job.name.clone()];
    names.sort();
    assert_eq!((a.job.pipeline_id, b.job.pipeline_id, names), (first, first, ["d".to_owned(), "e".to_owned()]));
    a.complete(&srv, &[], Outcome::Success).await;
    b.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(status_of(first).await, "success");

    // the second one runs again (a manual job played) while the first one is retried
    play(latest(second, "d").await).await;
    let running = runner.next().await;
    assert_eq!((running.job.pipeline_id, running.job.name.as_str()), (second, "d"));
    owner.ok_post(&format!("/api/v1/projects/{project}/jobs/{t1_id}/retry"), json!({})).await;
    assert_eq!(status_of(first).await, "waiting_for_resource");
    assert!(runner.idle().await, "the retried job waits for the group");

    // canceling a pipeline that waits ends it; retried again, it waits again
    let iid = forgust_db::ci::pipeline(&srv.state.db, first).await.unwrap().unwrap().iid;
    owner.ok_post(&format!("/api/v1/projects/{project}/pipelines/{iid}/cancel"), json!({})).await;
    assert_eq!(status_of(first).await, "canceled");
    owner.ok_post(&format!("/api/v1/projects/{project}/jobs/{}/retry", latest(first, "t").await), json!({})).await;
    assert_eq!(status_of(first).await, "waiting_for_resource");
    assert!(runner.idle().await);
    running.complete(&srv, &[], Outcome::Success).await;
    let again = runner.next().await;
    assert_eq!((again.job.pipeline_id, again.job.name.as_str()), (first, "t"));
    again.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(status_of(first).await, "success");
}

/// A delayed job whose time comes in a pipeline out of its `concurrency`
/// group (only a manual job left to it) takes the group's turn first: it
/// waits while another pipeline runs.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_delayed_job_waits_for_the_group(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    // planned first: left with its manual job, it doesn't hold the group
    let ci = r#"name: CI
on: push
concurrency: ci
defaults: { image: alpine }
jobs:
  approve: { when: manual, steps: [{ run: x }] }
  deploy: { needs: [approve], steps: [{ run: x }] }
  cleanup: { when: delayed, start-in: 1h, steps: [{ run: x }] }
"#;
    let hold = "name: Hold\non: push\nconcurrency: ci\ndefaults: { image: alpine }\njobs:\n  h: { steps: [{ run: x }] }\n";
    commit_file(&work, ".forgust/workflows/a-ci.yml", ci, "ci").await;
    commit_file(&work, ".forgust/workflows/b-hold.yml", hold, "hold").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let h = runner.next().await;
    assert_eq!(h.job.name, "h");
    let (ids, statuses) = workflow_pipelines(&srv, project, "CI").await;
    assert_eq!(statuses, ["manual"]);
    let builds = forgust_db::ci::builds_of_pipeline(&srv.state.db, ids[0]).await.unwrap();
    let cleanup = builds.iter().find(|b| b.name == "cleanup").unwrap().id;

    // its time comes (the sweep): the pipeline waits for its turn
    forgust_server::ci::pipeline::start_waiting(&srv.state, cleanup).await.unwrap();
    assert_eq!(workflow_pipelines(&srv, project, "CI").await.1, ["waiting_for_resource"]);
    assert_eq!(forgust_db::ci::build(&srv.state.db, cleanup).await.unwrap().unwrap().status, "scheduled");
    assert!(runner.idle().await, "the delayed job waits for the group");
    // the other one ended: the next sweep starts it
    h.complete(&srv, &[], Outcome::Success).await;
    forgust_server::ci::pipeline::start_waiting(&srv.state, cleanup).await.unwrap();
    let job = runner.next().await;
    assert_eq!((job.job.pipeline_id, job.job.name.as_str()), (ids[0], "cleanup"));
}

/// An environment's stop job runs at once, even while another pipeline holds
/// its pipeline's `concurrency` group: waiting, it would be canceled with its
/// pipeline by the next one, the environment left `stopping`.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_environment_stops_at_once(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    let ci = r#"on: push
concurrency: ci
defaults: { image: alpine }
jobs:
  deploy:
    environment: { name: "review/${{ ref }}", on-stop: stop }
    steps: [{ run: deploy }]
  stop:
    environment: { name: "review/${{ ref }}", action: stop }
    when: manual
    steps: [{ run: teardown }]
"#;
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    runner.next().await.complete(&srv, &[], Outcome::Success).await;
    // another branch's pipeline holds the group
    must(git(&work, &["checkout", "-q", "-b", "b"]).await);
    commit_file(&work, "README.md", "b\n", "b").await;
    must(git(&work, &["push", "-q", &url, "b"]).await);
    let deploy_b = runner.next().await;
    assert_eq!(deploy_b.value("CI_ENVIRONMENT_NAME"), Some("review/b"));

    let envs_path = format!("/api/v1/projects/{project}/environments");
    let envs = owner.ok_get(&envs_path).await;
    let main = envs.as_array().unwrap().iter().find(|e| e["name"] == "review/main").unwrap()["id"].as_i64().unwrap();
    owner.ok_post(&format!("{envs_path}/{main}/stop"), json!({})).await;
    let stop = runner.next().await;
    assert_eq!((stop.job.name.as_str(), stop.value("CI_ENVIRONMENT_NAME")), ("stop", Some("review/main")));
    stop.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(owner.ok_get(&format!("{envs_path}/{main}")).await["state"], "stopped");
    deploy_b.complete(&srv, &[], Outcome::Success).await;
}

/// `[skip ci]` (or `[ci skip]`, …) in a commit's message: its push starts no
/// pipeline; the next commit's does.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn skip_ci_in_the_commit_message(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, ..) = project_runner(&owner, "forgust").await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: ./t }] }\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci [skip ci]").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    assert!(pipelines(&srv, project).await.is_empty());
    commit_file(&work, "README.md", "x\n", "docs\n\nNothing to test.\n[CI SKIP]").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    assert!(pipelines(&srv, project).await.is_empty(), "in the body, in any case");
    commit_file(&work, "README.md", "y\n", "more").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    assert_eq!(pipelines(&srv, project).await.len(), 1);
}

/// `cancel-in-progress`: a new pipeline of the group cancels the running one.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn cancel_in_progress(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    let ci = "on: push\nconcurrency: { group: ci, cancel-in-progress: true }\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: ./t }] }\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let _first = runner.next().await;
    commit_file(&work, "README.md", "1\n", "more").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let second = runner.next().await;
    eventually("the first pipeline canceled", std::time::Duration::from_secs(20), || async {
        (statuses(&srv, project).await.first().map(String::as_str) == Some("canceled")).then_some(())
    })
    .await;
    second.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(statuses(&srv, project).await, ["canceled", "success"]);
}

/// A workflow's `concurrency` cancels no pipeline its user could not cancel by
/// hand, running or waiting: a feature branch waits for a protected one.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_feature_branch_cancels_no_pipeline_of_a_protected_one(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = |cancel: bool| {
        format!(
            "on: push\nconcurrency: {{ group: prod, cancel-in-progress: {cancel} }}\ndefaults: {{ image: alpine }}\njobs:\n  t: {{ steps: [{{ run: ./t }}] }}\n"
        )
    };
    let file = ".forgust/workflows/ci.yml";
    push_files(&srv, &work, "alice", "alice/app", "main", &[(file, &ci(false))], "ci").await;
    let protected = json!({ "name": "main", "push_access_level": "maintainer", "merge_access_level": "maintainer" });
    owner.ok_post(&format!("/api/v1/projects/{project}/protected_branches"), protected).await;
    srv.user("dave", false).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    let running = runner.next().await;
    push_files(&srv, &work, "alice", "alice/app", "release", &[("a", "a")], "waits").await;
    let protected = json!({ "name": "release", "push_access_level": "maintainer", "merge_access_level": "maintainer" });
    owner.ok_post(&format!("/api/v1/projects/{project}/protected_branches"), protected).await;
    assert_eq!(statuses(&srv, project).await, ["running", "waiting_for_resource"]);

    push_files(&srv, &work, "dave", "alice/app", "one", &[("b", "b")], "would replace the one that waits").await;
    assert_eq!(statuses(&srv, project).await, ["running", "waiting_for_resource", "waiting_for_resource"]);
    push_files(&srv, &work, "dave", "alice/app", "two", &[(file, &ci(true))], "would cancel them all").await;
    // their own they may
    assert_eq!(statuses(&srv, project).await, ["running", "waiting_for_resource", "canceled", "waiting_for_resource"]);
    // each has its turn
    running.complete(&srv, &[], Outcome::Success).await;
    runner.next().await.complete(&srv, &[], Outcome::Success).await;
    runner.next().await.complete(&srv, &[], Outcome::Success).await;
    assert_eq!(statuses(&srv, project).await, ["success", "success", "canceled", "success"]);
}

/// The workflow of the project's pipeline `iid`, and its source.
async fn pipeline_of(owner: &Client, project: i64, iid: &serde_json::Value) -> (String, String) {
    let p = owner.ok_get(&format!("/api/v1/projects/{project}/pipelines/{iid}")).await;
    (p["workflow"].as_str().unwrap_or_default().to_owned(), p["source"].as_str().unwrap_or_default().to_owned())
}

/// `on: schedule` lines of the default branch's workflows are schedules of
/// the project, each running its own workflow, changed with the file only; a
/// schedule made here runs the `on: manual` workflows, its variables their
/// inputs.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn schedules_of_workflows(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, ..) = project_runner(&owner, "forgust").await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    let nightly = "name: Nightly\non: { schedule: [{ cron: '0 3 * * *', timezone: Europe/Paris }] }\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: ./nightly }] }\n";
    // the same line in another workflow: each schedule runs its own
    let other = "name: Other\non: { schedule: ['0 3 * * *'] }\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: ./other }] }\n";
    let manual = "name: Release\non: { manual: { inputs: { version: { required: true } } } }\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: \"./release ${{ inputs.version }}\" }] }\n";
    commit_file(&work, ".forgust/workflows/nightly.yml", nightly, "nightly").await;
    commit_file(&work, ".forgust/workflows/other.yml", other, "other").await;
    commit_file(&work, ".forgust/workflows/release.yml", manual, "release").await;
    // an input the schedule below doesn't give: never run by it
    let needs = "name: Needs\non: { manual: { inputs: { token: { required: true } } } }\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: x }] }\n";
    commit_file(&work, ".forgust/workflows/needs.yml", needs, "needs").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;

    let base = format!("/api/v1/projects/{project}/pipeline_schedules");
    let list = owner.ok_get(&base).await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    let s = list.iter().find(|s| s["workflow_file"] == ".forgust/workflows/nightly.yml").unwrap();
    assert_eq!(
        (s["cron"].as_str(), s["cron_timezone"].as_str(), s["ref"].as_str()),
        (Some("0 3 * * *"), Some("Europe/Paris"), Some("main"))
    );
    assert_eq!((s["owner_username"].as_str(), s["description"].as_str()), (Some("alice"), Some("Nightly")), "run as who pushed it");
    let sid = s["id"].as_i64().unwrap();
    let edit = json!({ "ref": "main", "cron": "0 4 * * *" });
    assert_eq!(owner.put(&format!("{base}/{sid}"), edit).await.0, 409, "changed in its file only");
    assert_eq!(owner.delete(&format!("{base}/{sid}")).await.0, 409);
    let ran = owner.ok_post(&format!("{base}/{sid}/play"), json!({})).await;
    assert_eq!(pipeline_of(&owner, project, &ran["pipeline_iid"]).await, ("Nightly".to_owned(), "schedule".to_owned()));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM ci_pipelines WHERE project_id = $1 AND source = 'schedule'")
        .bind(project)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(count, 1, "not Other, whose line is the same");

    // a schedule made here: the `on: manual` workflows, its variables as their inputs
    let made = owner
        .ok_post(
            &base,
            json!({ "description": "weekly", "ref": "main", "cron": "0 5 * * 1", "variables": [{ "key": "version", "value": "2.0" }] }),
        )
        .await;
    let ran = owner.ok_post(&format!("{base}/{}/play", made["id"]), json!({})).await;
    assert_eq!(pipeline_of(&owner, project, &ran["pipeline_iid"]).await, ("Release".to_owned(), "schedule".to_owned()));
    let pipeline: i64 = sqlx::query_scalar("SELECT id FROM ci_pipelines WHERE project_id = $1 AND workflow = 'Release'")
        .bind(project)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    let build = forgust_db::ci::builds_of_pipeline(&srv.state.db, pipeline).await.unwrap().remove(0);
    let job = forgust_server::ci::workflows::planned_job(&build).expect("a workflow job");
    let script = serde_json::to_string(&job.steps).unwrap();
    assert!(script.contains("./release 2.0"), "{script}");
    let needs_ran: i64 = sqlx::query_scalar("SELECT count(*) FROM ci_pipelines WHERE project_id = $1 AND workflow = 'Needs'")
        .bind(project)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(needs_ran, 0, "a required input it doesn't give");

    // turned off (its owner could no longer run it): on again with the next push, as its pusher
    sqlx::query("UPDATE ci_pipeline_schedules SET active = false, owner_id = NULL WHERE id = $1")
        .bind(sid)
        .execute(&srv.state.db)
        .await
        .unwrap();
    commit_file(&work, "README.md", "0\n", "readme").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let s = owner.ok_get(&base).await.as_array().unwrap().iter().find(|s| s["id"] == sid).cloned().unwrap();
    assert_eq!((s["active"].as_bool(), s["owner_username"].as_str()), (Some(true), Some("alice")), "{s}");

    // the line removed from the file: its schedule goes, the one made here stays
    must(git(&work, &["rm", "-q", ".forgust/workflows/other.yml"]).await);
    must(git(&work, &["commit", "-q", "-m", "no other"]).await);
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let list = owner.ok_get(&base).await;
    let left: Vec<(&str, Option<&str>)> =
        list.as_array().unwrap().iter().map(|s| (s["description"].as_str().unwrap(), s["workflow_file"].as_str())).collect();
    assert_eq!(left, [("Nightly", Some(".forgust/workflows/nightly.yml")), ("weekly", None)]);
}

/// Asked for in a time zone, a project's schedules say what each day around today holds, counted in
/// runs (a pipeline for each workflow), how one fails, and that its branch is gone.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_schedule_around_today(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, ..) = project_runner(&owner, "forgust").await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    commit_file(&work, ".forgust/workflows/ci.yml", "on: manual\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: x }] }\n", "ci")
        .await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main", "main:topic"]).await);
    let base = format!("/api/v1/projects/{project}/pipeline_schedules");
    let nightly = owner.ok_post(&base, json!({ "description": "Nightly", "ref": "main", "cron": "0 3 * * *" })).await;
    let topic = owner.ok_post(&base, json!({ "description": "Topic", "ref": "topic", "cron": "0 * * * *" })).await;

    let db = &srv.state.db;
    let ran = [
        // begun before midnight, ended after: of the day it began
        (901, -4, "23:59:59", "build", "success"),
        (902, -3, "00:00:02", "lint", "failed"),
        // what it runs changed between one and the next: three runs
        (911, -3, "10:00:00", "all", "success"),
        (921, -3, "11:00:00", "build", "success"),
        (922, -3, "11:00:01", "lint", "success"),
        (931, -3, "12:00:00", "lint", "success"),
        (1000, -2, "03:00:00", "build", "success"),
        (1001, -2, "03:00:00", "lint", "success"),
        // yesterday, on its own (lint failed), then by hand twice: lint again, then canceled
        (1010, -1, "03:00:00", "build", "success"),
        (1011, -1, "03:00:00", "lint", "failed"),
        (1020, -1, "03:01:00", "build", "success"),
        (1021, -1, "03:01:00", "lint", "failed"),
        (1030, -1, "05:00:00", "build", "canceled"),
        (1031, -1, "05:00:00", "lint", "canceled"),
    ];
    for (id, day, time, workflow, status) in ran {
        sqlx::query(
            "INSERT INTO ci_pipelines (id, project_id, iid, ref, sha, source, status, workflow, workflow_file, schedule_id, created_at)
             VALUES ($1, $2, $1, 'main', 'abc', 'schedule', $3, $4, $4 || '.yml', $5, date_trunc('day', now(), 'UTC') + make_interval(days => $6) + $7::interval)",
        )
        .bind(i64::from(id))
        .bind(project)
        .bind(status)
        .bind(workflow)
        .bind(nightly["id"].as_i64())
        .bind(day)
        .bind(time)
        .execute(db)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE ci_pipeline_schedules SET last_pipeline_id = 1030 WHERE id = $1")
        .bind(nightly["id"].as_i64())
        .execute(db)
        .await
        .unwrap();
    for (name, status, key) in [("t", "success", "t"), ("fmt", "failed", "fmt"), ("clippy", "failed", "clippy")] {
        sqlx::query("INSERT INTO ci_builds (pipeline_id, project_id, name, depth, status, spec) VALUES (1021, $1, $2, 0, $3, jsonb_build_object('forgust_workflow', jsonb_build_object('key', $4::text)))")
            .bind(project)
            .bind(name)
            .bind(status)
            .bind(key)
            .execute(db)
            .await
            .unwrap();
    }
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), ":topic"]).await);

    let list = owner.ok_get(&format!("{base}?tz=UTC")).await;
    let weeks = &list[0]["weeks"];
    let days = weeks["days"].as_array().unwrap();
    let today = chrono::Utc::now().date_naive();
    assert_eq!((days.len(), &days[7]["date"]), (14, &json!(today)));
    let count = |day: usize| (days[day]["runs"].as_i64().unwrap(), days[day]["failed"].as_i64().unwrap());
    assert_eq!([2, 3, 4, 5, 6].map(count), [(0, 0), (1, 1), (3, 0), (1, 0), (3, 2)], "{days:?}");
    assert_eq!((&days[5]["last"]["status"], &days[5]["last"]["pipeline_iid"]), (&json!("success"), &json!(1001)));
    assert_eq!((&days[6]["last"]["status"], &days[2]["last"]), (&json!("canceled"), &json!(null)));
    assert_eq!((&days[3]["last"]["pipeline_iid"], &days[4]["last"]["pipeline_iid"]), (&json!(902), &json!(931)));
    for (day, ahead) in days[8..].iter().zip(1..) {
        let at = (today + chrono::Days::new(ahead)).and_hms_opt(3, 0, 0).unwrap().and_utc();
        assert_eq!((day["planned"].as_i64(), day["next_at"].as_str().unwrap().parse()), (Some(1), Ok(at)));
    }
    assert_eq!(weeks["last"]["pipeline_iid"], 1031, "its last run, canceled");
    // what was canceled says nothing of it
    let failing = &weeks["failing"];
    assert_eq!(
        (&failing["times"], &failing["pipeline_iid"], &failing["job"], &failing["more"]),
        (&json!(2), &json!(1021), &json!("fmt"), &json!(1))
    );
    assert!(failing["job_id"].is_number());

    let gone = &list[1]["weeks"];
    assert_eq!((&list[1]["id"], &gone["ref_gone"], &weeks["ref_gone"]), (&topic["id"], &json!(true), &json!(false)));
    assert!(gone["days"].as_array().unwrap().iter().all(|d| d["planned"] == 0), "{gone}");
    assert_eq!((&gone["last"], &gone["failing"]), (&json!(null), &json!(null)));

    // it can still be paused; neither resumed, nor sent to another one that is not there
    let becomes = async |git_ref: &str, active: bool| {
        let body = json!({ "description": "Topic", "ref": git_ref, "cron": "0 * * * *", "active": active });
        owner.put(&format!("{base}/{}", topic["id"]), body).await.0
    };
    assert_eq!((becomes("topic", true).await, becomes("nope", false).await, becomes("topic", false).await), (400, 400, 200));

    // passed since: nothing to say; and only a list asked for in a zone says all this
    sqlx::query("UPDATE ci_pipelines SET status = 'success' WHERE id >= 1030").execute(db).await.unwrap();
    assert_eq!(owner.ok_get(&format!("{base}?tz=Europe/Paris")).await[0]["weeks"]["failing"], json!(null));
    assert!(owner.ok_get(&base).await[0].get("weeks").is_none());
    assert_eq!(owner.get(&format!("{base}?tz=Mars/Olympus")).await.0, 400);
}

/// Reopening a merge request starts the workflows that listen for it.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_reopened_merge_request_starts_its_workflows(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, ..) = project_runner(&owner, "forgust").await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    let ci =
        "name: Reopened\non: { merge_request: { types: [reopened] } }\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: x }] }\n";
    commit_file(&work, ".forgust/workflows/reopened.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    must(git(&work, &["checkout", "-q", "-b", "topic"]).await);
    commit_file(&work, "README.md", "x\n", "topic").await;
    must(git(&work, &["push", "-q", &url, "topic"]).await);
    let mr =
        owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "topic", "title": "Topic" })).await;
    let iid = mr["iid"].as_i64().unwrap();
    wait_jobs(&srv.state).await;
    let by_workflow = |w: &'static str| {
        let db = srv.state.db.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ci_pipelines WHERE project_id = $1 AND workflow = $2")
                .bind(project)
                .bind(w)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };
    assert_eq!(by_workflow("Reopened").await, 0, "opened: not its event");
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests/{iid}/close"), json!({})).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/merge_requests/{iid}/reopen"), json!({})).await;
    wait_jobs(&srv.state).await;
    assert_eq!(by_workflow("Reopened").await, 1);

    // its author, a Reporter now, reopens it: nothing runs as them
    let dave = srv.user("dave", false).await;
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "dave", "access_level": "developer" })).await;
    must(git(&work, &["checkout", "-q", "-b", "dave-topic"]).await);
    commit_file(&work, "DAVE.md", "x\n", "dave").await;
    must(git(&work, &["push", "-q", &srv.http_url("dave", "alice/app"), "dave-topic"]).await);
    let mr = dave
        .ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "dave-topic", "title": "Dave" }))
        .await;
    let iid = mr["iid"].as_i64().unwrap();
    owner.ok_post(&format!("/api/v1/projects/{project}/members"), json!({ "username": "dave", "access_level": "reporter" })).await;
    let (s, b) = dave.post(&format!("/api/v1/projects/{project}/merge_requests/{iid}/close"), json!({})).await;
    assert_eq!(s, 200, "{b}");
    dave.ok_post(&format!("/api/v1/projects/{project}/merge_requests/{iid}/reopen"), json!({})).await;
    wait_jobs(&srv.state).await;
    assert_eq!(by_workflow("Reopened").await, 1, "not run as a Reporter");
}

/// A job's dotenv report gives variables to the jobs that download its
/// artifacts.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn dotenv_reports_reach_the_jobs_that_need_them(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (_, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = r#"on: push
defaults: { image: alpine }
jobs:
  build:
    steps: [{ run: echo VERSION=1.2.3 > build.env }]
    artifacts: { reports: { dotenv: build.env } }
  test:
    needs: [build]
    env: { VERSION: from-the-file }
    steps: [{ run: echo $VERSION }]
  lint:
    needs: [{ job: build, artifacts: false }]
    steps: [{ run: echo $VERSION }]
"#;
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);

    let build = runner.next().await;
    build.complete(&srv, &[("dotenv", b"VERSION=1.2.3\n")], Outcome::Success).await;
    for _ in 0..2 {
        let job = runner.next().await;
        match job.job.name.as_str() {
            "test" => assert_eq!(job.value("VERSION"), Some("1.2.3"), "over its own variable"),
            "lint" => assert_eq!(job.value("VERSION"), None, "it doesn't take build's artifacts"),
            other => panic!("{other}"),
        }
        job.complete(&srv, &[], Outcome::Success).await;
    }
}

/// `retry: { exit-codes }`: a job is tried again only when its script failed
/// with one of them.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn retries_on_exit_codes(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  oom: { retry: { max: 1, exit-codes: [137] }, steps: [{ run: x }] }\n  bug: { retry: { max: 1, exit-codes: [137] }, steps: [{ run: x }] }\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    for _ in 0..2 {
        let job = runner.next().await;
        let code = if job.job.name == "oom" { 137 } else { 1 };
        job.complete(&srv, &[], Outcome::ExitCode(code)).await;
    }
    // only the one that ended with 137 comes again
    let again = runner.next().await;
    assert_eq!(again.job.name, "oom");
    again.complete(&srv, &[], Outcome::Success).await;
    assert!(runner.idle().await, "exit code 1 isn't retried");
    let tries: Vec<(String, String)> = sqlx::query_as("SELECT name, status FROM ci_builds WHERE project_id = $1 ORDER BY id")
        .bind(project)
        .fetch_all(&srv.state.db)
        .await
        .unwrap();
    let names: Vec<(&str, &str)> = tries.iter().map(|(n, s)| (n.as_str(), s.as_str())).collect();
    assert_eq!(names.iter().filter(|(n, _)| *n == "oom").count(), 2, "{names:?}");
    assert_eq!(names.iter().filter(|(n, _)| *n == "bug").count(), 1, "{names:?}");
}

/// A manual workflow job's `manual-confirmation` is what its page asks before it runs.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn manual_confirmation_of_a_workflow_job(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, ..) = project_runner(&owner, "forgust").await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  deploy: { when: manual, manual-confirmation: Deploy to production?, steps: [{ run: x }] }\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    must(git(&work, &["push", "-q", &srv.http_url("alice", "alice/app"), "main"]).await);
    wait_jobs(&srv.state).await;
    let id: i64 =
        sqlx::query_scalar("SELECT id FROM ci_builds WHERE project_id = $1").bind(project).fetch_one(&srv.state.db).await.unwrap();
    let job = owner.ok_get(&format!("/api/v1/projects/{project}/jobs/{id}")).await;
    assert_eq!((job["status"].as_str(), job["manual_confirmation"].as_str()), (Some("manual"), Some("Deploy to production?")), "{job}");
}

/// A job's `exists:` looks at the commit's files, not at what changed, on a
/// manual run too.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn job_exists_of_a_commit(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, ..) = project_runner(&owner, "forgust").await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = "on: [push, manual]\ndefaults: { image: alpine }\njobs:\n  image: { exists: [Dockerfile, 'docker/**'], steps: [{ run: x }] }\n  test: { steps: [{ run: x }] }\n";
    let url = srv.http_url("alice", "alice/app");
    for (path, body) in [(".forgust/workflows/ci.yml", ci), ("docker/app/Dockerfile", "FROM alpine\n"), ("README.md", "x\n")] {
        commit_file(&work, path, body, "change").await;
        must(git(&work, &["push", "-q", &url, "main"]).await);
        wait_jobs(&srv.state).await;
    }
    owner.ok_post(&format!("/api/v1/projects/{project}/pipelines"), json!({ "ref": "main" })).await;
    let jobs: Vec<String> = sqlx::query_scalar(
        "SELECT string_agg(name, ' ' ORDER BY name) FROM ci_builds WHERE project_id = $1 GROUP BY pipeline_id ORDER BY pipeline_id",
    )
    .bind(project)
    .fetch_all(&srv.state.db)
    .await
    .unwrap();
    assert_eq!(jobs, ["test", "image test", "image test", "image test"]);
}

/// A job's `paths:`: planned only when the push changed a file they let
/// through; a branch's first push has no changes to compare, so all run.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn job_paths_of_a_push(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, ..) = project_runner(&owner, "forgust").await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = "on: push\ndefaults: { image: alpine }\njobs:\n  web: { paths: [\"web/**\"], steps: [{ run: x }] }\n  docs: { paths: [\"**/*.md\"], steps: [{ run: x }] }\n";
    commit_file(&work, ".forgust/workflows/ci.yml", ci, "ci").await;
    let url = srv.http_url("alice", "alice/app");
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    commit_file(&work, "web/app.ts", "x\n", "web").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    wait_jobs(&srv.state).await;
    let jobs: Vec<(i64, String)> =
        sqlx::query_as("SELECT pipeline_id, name FROM ci_builds WHERE project_id = $1 ORDER BY pipeline_id, name")
            .bind(project)
            .fetch_all(&srv.state.db)
            .await
            .unwrap();
    let first = jobs[0].0;
    let of =
        |first_push: bool| -> Vec<&str> { jobs.iter().filter(|(p, _)| (*p == first) == first_push).map(|(_, n)| n.as_str()).collect() };
    assert_eq!(of(true), ["docs", "web"], "{jobs:?}");
    assert_eq!(of(false), ["web"], "{jobs:?}");
}

/// A workflow named `name`, with one job.
fn one_job(name: &str, on: &str, more: &str, job: &str) -> String {
    format!("name: {name}\non: {on}\n{more}jobs:\n  {job}: {{ image: alpine, steps: [{{ run: x }}] }}\n")
}

/// Pipelines that follow come after newer commits' ones: they neither take their place nor hide
/// what they say.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn what_follows_an_older_commit(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let on = |conclusion: &str| format!("{{ workflow: {{ workflows: [CI], conclusions: [{conclusion}] }} }}");
    let (ci, deploy, alert) = (
        one_job("CI", "push", "", "test"),
        one_job("Deploy", &on("success"), "concurrency: { group: prod, cancel-in-progress: true }\n", "deploy"),
        one_job("Alert", &on("failure"), "", "alert"),
    );
    let files = [
        (".forgust/workflows/ci.yml", ci.as_str()),
        (".forgust/workflows/deploy.yml", deploy.as_str()),
        (".forgust/workflows/alert.yml", alert.as_str()),
    ];
    // each push's test runs before the next push
    let two = async |runner: &mut ScriptedRunner, n: usize| {
        let mut jobs = Vec::new();
        for i in [n, n + 1] {
            let mut files = files.to_vec();
            let text = i.to_string();
            files.push(("n.txt", &text));
            push_files(&srv, &work, "alice", "alice/app", "main", &files, &format!("c{i}")).await;
            jobs.push(runner.next().await);
        }
        let newer = jobs.pop().unwrap();
        (jobs.pop().unwrap(), newer)
    };
    let names = || async { pipelines(&srv, project).await.into_iter().map(|p| p.1.unwrap()).collect::<Vec<_>>() };
    let badge = |file: &str| {
        let (owner, url) = (&owner, format!("/alice/app/-/badges/main/{file}.svg"));
        async move { String::from_utf8(owner.get_bytes(&url).await.1).unwrap() }
    };

    let (older, newer) = two(&mut runner, 1).await;
    sqlx::query("UPDATE ci_builds SET coverage = 92").execute(&srv.state.db).await.unwrap();
    newer.complete(&srv, &[], Outcome::Success).await;
    let deploy = runner.next().await;
    assert_eq!(deploy.job.name, "deploy");
    older.complete(&srv, &[], Outcome::Success).await;
    assert!(runner.idle().await);
    assert_eq!(names().await, ["CI", "CI", "Deploy"], "the older commit isn't deployed over the newer one");
    deploy.complete(&srv, &[], Outcome::Success).await;
    wait_jobs(&srv.state).await;
    assert!(badge("coverage").await.contains("92.00%"), "not the deploy's, which has none");

    // the newest commit fails: what follows it, or an older one, passes and changes nothing to that
    let (older, newer) = two(&mut runner, 3).await;
    let sha = newer.value("CI_COMMIT_SHA").unwrap().to_owned();
    newer.complete(&srv, &[], Outcome::Failed).await;
    let alert = runner.next().await;
    assert_eq!(alert.job.name, "alert");
    alert.complete(&srv, &[], Outcome::Success).await;
    older.complete(&srv, &[], Outcome::Success).await;
    let deploy = runner.next().await;
    assert_eq!(deploy.job.name, "deploy", "nothing newer was deployed");
    deploy.complete(&srv, &[], Outcome::Success).await;
    wait_jobs(&srv.state).await;
    assert!(badge("pipeline").await.contains("failed"));
    assert_eq!(owner.ok_get(&format!("/api/v1/projects/{project}/attention")).await["default_branch_failed"], true);
    assert_eq!(owner.ok_get(&format!("/api/v4/projects/{project}/repository/commits/{sha}")).await["status"], "failed");
    let branches = owner.ok_get(&format!("/api/v1/projects/{project}/repository/branches?details=true")).await;
    assert_eq!(branches[0]["pipeline"]["status"], "failed", "{branches}");
    let fixed: i64 = sqlx::query_scalar("SELECT count(*) FROM notifications WHERE kind::text = 'pipeline_fixed'")
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(fixed, 0, "the alert that passed fixes nothing");
}

/// What a chain of workflows ran for an older commit has newer ids than a newer commit's: it is no
/// newer for a deployment, a site, a scan or a coverage.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_chain_of_an_older_commit(pool: sqlx::PgPool) {
    let srv = TestServer::start_with(pool, |c| {
        c.pages.domain = "pages.test".into();
        c.pages.http = true;
    })
    .await;
    let db = &srv.state.db;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = one_job("CI", "push", "", "test");
    let site = one_job("Site", "{ workflow: { workflows: [CI] } }", "", "site").replace("image: alpine", "image: alpine, pages: true");
    let deploy =
        one_job("Deploy", "{ workflow: { workflows: [Site] } }", "concurrency: { group: prod, cancel-in-progress: true }\n", "deploy");
    let mut tests = Vec::new();
    for n in ["1", "2"] {
        let files = [
            (".forgust/workflows/ci.yml", ci.as_str()),
            (".forgust/workflows/site.yml", site.as_str()),
            (".forgust/workflows/deploy.yml", deploy.as_str()),
            ("n.txt", n),
        ];
        push_files(&srv, &work, "alice", "alice/app", "main", &files, n).await;
        tests.push(runner.next().await);
    }
    let zip = zip_of(&srv.work_dir("site"), &[("public/index.html", "home")]).await;
    let newer = tests.pop().unwrap();
    let older = tests.pop().unwrap();
    let newer_ci = newer.job.pipeline_id;
    newer.complete(&srv, &[], Outcome::Success).await;
    let site = runner.next().await;
    let newer_site = site.job.pipeline_id;
    site.complete(&srv, &[("archive", &zip)], Outcome::Success).await;
    let deploy = runner.next().await;
    assert_eq!(deploy.job.name, "deploy");
    let deployed = async || -> i64 {
        let of = "SELECT b.pipeline_id FROM pages_deployments d JOIN ci_builds b ON b.id = d.build_id";
        sqlx::query_scalar(of).fetch_one(db).await.unwrap()
    };
    assert_eq!(deployed().await, newer_site);

    older.complete(&srv, &[], Outcome::Success).await;
    let site = runner.next().await;
    let older_site = site.job.pipeline_id;
    assert!(older_site > deploy.job.pipeline_id);
    site.complete(&srv, &[("archive", &zip)], Outcome::Success).await;
    assert!(runner.idle().await, "the older commit isn't deployed");
    assert_eq!(deployed().await, newer_site, "nor is its site");
    deploy.complete(&srv, &[], Outcome::Success).await;
    wait_jobs(&srv.state).await;

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO security_scans (build_id, pipeline_id, report_type, scanner, findings)
           SELECT id, pipeline_id, 'sast', 'x', 0 FROM ci_builds WHERE pipeline_id IN ({newer_site}, {older_site});
         UPDATE ci_builds SET coverage = CASE pipeline_id WHEN {newer_site} THEN 92 ELSE 11 END WHERE pipeline_id IN ({newer_site}, {older_site})"
    )))
    .execute(db)
    .await
    .unwrap();
    use forgust_db::{analytics, analytics_ci, ci as cidb, security as sdb};
    assert_eq!(sdb::latest_default_scan(db, project, "main").await.unwrap(), Some(newer_site));
    assert!(sdb::newer_scan_exists(db, project, older_site, "sast", "main").await.unwrap());
    assert!(!sdb::newer_scan_exists(db, project, newer_site, "sast", "main").await.unwrap());
    assert_eq!(cidb::branch_coverage(db, project, "main").await.unwrap().map(|c| c.id), Some(newer_site));
    assert_eq!(cidb::badge_coverage(db, project, "main", None).await.unwrap(), Some(92.0));
    assert_eq!(analytics::default_branch_coverage(db, project).await.unwrap(), Some(92.0));
    let ci = cidb::pipeline(db, newer_ci).await.unwrap().unwrap();
    assert_eq!(analytics_ci::latest_default_pipeline(db, project).await.unwrap(), Some(ci.iid), "a commit's first, not what follows");
}

/// Two commits' pipelines that end together: the older one's deployment, made first and late to
/// join its group, gives way.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn an_older_deployment_late_to_its_group(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let db = &srv.state.db;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = one_job("CI", "push", "", "test");
    let deploy =
        one_job("Deploy", "{ workflow: { workflows: [CI] } }", "concurrency: { group: prod, cancel-in-progress: true }\n", "deploy");
    let mut jobs = Vec::new();
    let mut first = 0;
    for n in ["1", "2"] {
        let files = [(".forgust/workflows/ci.yml", ci.as_str()), (".forgust/workflows/deploy.yml", deploy.as_str()), ("n.txt", n)];
        push_files(&srv, &work, "alice", "alice/app", "main", &files, n).await;
        let test = runner.next().await;
        if first == 0 {
            first = test.job.pipeline_id;
        }
        test.complete(&srv, &[], Outcome::Success).await;
        // held: a job let go of ends
        jobs.push(runner.next().await);
        wait_jobs(&srv.state).await;
    }
    let deploys: Vec<i64> = jobs.iter().map(|j| j.job.pipeline_id).collect();
    // the older one as it was once made, before it joined the group
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "UPDATE ci_pipelines SET status = 'created', concurrency_group = NULL WHERE id = {0};
         UPDATE ci_builds SET status = 'created' WHERE pipeline_id = {0};
         UPDATE ci_pipelines SET follow_ups_due = 1 WHERE id = {first}",
        deploys[0]
    )))
    .execute(db)
    .await
    .unwrap();
    forgust_server::ci::workflows::follow_up(&srv.state, first, "success", false).await.unwrap();
    wait_jobs(&srv.state).await;
    let all: Vec<_> = pipelines(&srv, project).await.into_iter().filter(|p| deploys.contains(&p.0)).map(|p| p.2).collect();
    assert_eq!(all, ["canceled", "running"]);
}

/// A workflow file the storage fails to give isn't one that starts nothing.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_next_workflow_that_cant_be_read_for_now(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let (ci, next) = (one_job("CI", "push", "", "test"), one_job("Next", "{ workflow: { workflows: [CI] } }", "", "next"));
    let files = [(".forgust/workflows/ci.yml", ci.as_str()), (".forgust/workflows/next.yml", next.as_str())];
    push_files(&srv, &work, "alice", "alice/app", "main", &files, "ci").await;
    let sha = must(git(&work, &["rev-parse", "HEAD"]).await);
    let mut read = forgust_server::ci::workflows::files(&srv.state, project, &sha).await.unwrap();
    assert!(read.iter().all(|f| !f.lost));
    let test = runner.next().await;
    let pl = forgust_db::ci::pipeline(&srv.state.db, test.job.pipeline_id).await.unwrap().unwrap();
    let state = &srv.state;
    let p = forgust_db::projects::find(&state.db, project).await.unwrap().unwrap();
    let setup = forgust_server::ci::workflows::Setup {
        settings: forgust_db::ci::settings(&state.db, project).await.unwrap(),
        project: p,
        user: None,
        mr: None,
        protected: false,
        commit: None,
    };
    let trigger = forgust_server::ci::pipeline::Trigger {
        upstream: Some(forgust_server::ci::pipeline::Upstream { pipeline: &pl, conclusion: "success", depth: 1, started: &[] }),
        ..forgust_server::ci::pipeline::Trigger::new(project, "main", &sha, "workflow", pl.user_id)
    };
    read[1].lost = true;
    read[1].source = Err("can't be read: the storage is away".into());
    let Err(e) = forgust_server::ci::workflows::create(state, &trigger, read, setup).await else { panic!("tried again") };
    assert!(e.to_string().contains("next.yml: can't be read"), "{e}");
}

/// Who left the project starts nothing on their merge request either.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn who_left_a_merge_request(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let bob = srv.user("bob", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let members = format!("/api/v1/projects/{project}/members");
    owner.ok_post(&members, json!({ "username": "bob", "access_level": "developer" })).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let (ci, next) = (one_job("CI", "merge_request", "", "test"), one_job("Next", "{ workflow: { workflows: [CI] } }", "", "next"));
    let files = [(".forgust/workflows/ci.yml", ci.as_str()), (".forgust/workflows/next.yml", next.as_str())];
    push_files(&srv, &work, "alice", "alice/app", "main", &files, "ci").await;
    push_files(&srv, &work, "bob", "alice/app", "topic", &[("a.txt", "a")], "a").await;
    bob.ok_post(&format!("/api/v1/projects/{project}/merge_requests"), json!({ "source_branch": "topic", "title": "Topic" })).await;
    runner.next().await.complete(&srv, &[], Outcome::Success).await;
    let next = runner.next().await;
    assert_eq!((next.job.name.as_str(), next.value("GITLAB_USER_LOGIN")), ("next", Some("bob")));
    next.complete(&srv, &[], Outcome::Success).await;

    push_files(&srv, &work, "bob", "alice/app", "topic", &[("a.txt", "b")], "b").await;
    let test = runner.next().await;
    assert_eq!(owner.delete(&format!("{members}/{}", srv.user_id("bob").await)).await.0 / 100, 2);
    test.complete(&srv, &[], Outcome::Success).await;
    assert!(runner.idle().await, "nothing runs in the name of who left");
}

/// Who may not run pipelines there any more starts none by what follows theirs; and a file that
/// doesn't read keeps its name, for those that wait for its failure.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn who_and_what_starts_the_next_workflow(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    srv.user("bob", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let members = format!("/api/v1/projects/{project}/members");
    owner.ok_post(&members, json!({ "username": "bob", "access_level": "developer" })).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "topic"]).await);
    let ci = one_job("CI", "push", "", "test");
    let next = one_job("Next", "{ workflow: { workflows: [CI] } }", "", "next");
    let files = [(".forgust/workflows/ci.yml", ci.as_str()), (".forgust/workflows/next.yml", next.as_str())];
    push_files(&srv, &work, "bob", "alice/app", "topic", &files, "ci").await;
    let test = runner.next().await;
    assert_eq!(test.value("GITLAB_USER_LOGIN"), Some("bob"));
    let bob = srv.user_id("bob").await;
    assert_eq!(owner.delete(&format!("{members}/{bob}")).await.0 / 100, 2);
    test.complete(&srv, &[], Outcome::Success).await;
    assert!(runner.idle().await, "nothing runs in the name of who left");

    let broken = ci.replace("steps:", "stepz:");
    push_files(&srv, &work, "alice", "alice/app", "topic", &[(".forgust/workflows/ci.yml", &broken)], "typo").await;
    let next = runner.next().await;
    assert_eq!((next.job.name.as_str(), next.value("GITLAB_USER_LOGIN")), ("next", Some("alice")));
    next.complete(&srv, &[], Outcome::Success).await;
    let all = pipelines(&srv, project).await;
    let names: Vec<_> = all.iter().map(|p| p.1.as_deref().unwrap()).collect();
    assert_eq!(names, ["CI", "CI", "Next"]);
    assert!(all[1].3.as_ref().unwrap().contains("stepz"));
}

/// A server that fails between making the next pipeline and starting it takes it up again; one that
/// never can says so, rather than let the first one count as passed alone.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_next_workflow_the_server_fails_to_start(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    sqlx::raw_sql(
        "CREATE SEQUENCE tries;
         CREATE FUNCTION fail_once() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF nextval('tries') < 2 THEN RAISE 'the database is away'; END IF; RETURN NEW; END $$;
         CREATE TRIGGER fail_once BEFORE UPDATE ON ci_builds FOR EACH ROW WHEN (NEW.name = 'next' AND NEW.status = 'pending')
           EXECUTE FUNCTION fail_once()",
    )
    .execute(&srv.state.db)
    .await
    .unwrap();
    let (ci, next) = (one_job("CI", "push", "", "test"), one_job("Next", "{ workflow: { workflows: [CI] } }", "concurrency: g\n", "next"));
    let files = [(".forgust/workflows/ci.yml", ci.as_str()), (".forgust/workflows/next.yml", next.as_str())];
    push_files(&srv, &work, "alice", "alice/app", "main", &files, "ci").await;
    let test = runner.next().await;
    let id = test.job.pipeline_id;
    test.complete(&srv, &[], Outcome::Success).await;
    let next = runner.next_within(std::time::Duration::from_secs(60)).await.expect("the next workflow's job");
    assert_eq!(next.job.name, "next");
    next.complete(&srv, &[], Outcome::Success).await;
    wait_jobs(&srv.state).await;
    let all: Vec<_> = pipelines(&srv, project).await.into_iter().map(|p| (p.1.unwrap(), p.2)).collect();
    assert_eq!(all, [("CI".to_owned(), "success".to_owned()), ("Next".to_owned(), "success".to_owned())], "made once");

    // it never can: the last try says so
    sqlx::raw_sql(
        "DELETE FROM ci_pipelines WHERE source = 'workflow';
         UPDATE ci_pipelines SET follow_ups_due = 1;
         CREATE FUNCTION fail_always() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE 'the database is away'; END $$;
         CREATE TRIGGER fail_always BEFORE INSERT ON ci_pipelines FOR EACH ROW EXECUTE FUNCTION fail_always()",
    )
    .execute(&srv.state.db)
    .await
    .unwrap();
    let follow_up = |last| forgust_server::ci::workflows::follow_up(&srv.state, id, "success", last);
    assert!(follow_up(false).await.is_err(), "tried again");
    // one that failed owes nothing for ever either: it may pass later
    forgust_server::ci::workflows::follow_up(&srv.state, id, "failed", true).await.unwrap();
    let left: (i32, Option<String>) = sqlx::query_as("SELECT follow_ups_due, yaml_errors FROM ci_pipelines WHERE id = $1")
        .bind(id)
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(left, (0, None));
    sqlx::query("UPDATE ci_pipelines SET follow_ups_due = 1").execute(&srv.state.db).await.unwrap();
    follow_up(true).await.unwrap();
    let (due, status, errors): (i32, String, Option<String>) =
        sqlx::query_as("SELECT follow_ups_due, status, yaml_errors FROM ci_pipelines WHERE id = $1")
            .bind(id)
            .fetch_one(&srv.state.db)
            .await
            .unwrap();
    assert_eq!((due, status.as_str()), (0, "failed"));
    assert!(errors.unwrap().contains("could not be started"));
    wait_jobs(&srv.state).await;
    let told: i64 = sqlx::query_scalar("SELECT count(*) FROM notifications WHERE kind::text = 'pipeline_failed'")
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(told, 1, "as any failure");

    // retried, it starts them
    sqlx::query("DROP TRIGGER fail_always ON ci_pipelines").execute(&srv.state.db).await.unwrap();
    let iid = forgust_db::ci::pipeline(&srv.state.db, id).await.unwrap().unwrap().iid;
    let shown = owner.ok_post(&format!("/api/v1/projects/{project}/pipelines/{iid}/retry"), json!({})).await;
    assert_eq!((&shown["status"], &shown["yaml_errors"]), (&json!("success"), &json!(null)), "{shown}");
    let next = runner.next().await;
    assert_eq!(next.job.name, "next");
    next.complete(&srv, &[], Outcome::Success).await;
    wait_jobs(&srv.state).await;
    let due: i32 =
        sqlx::query_scalar("SELECT follow_ups_due FROM ci_pipelines WHERE id = $1").bind(id).fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(due, 0);
}

/// The lint says what a pipeline would, of a ref's files or of a text not committed, and runs nothing.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn workflows_are_checked_without_running(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, _, _) = project_runner(&owner, "forgust").await;
    let url = format!("/api/v1/projects/{project}/workflow_lint");
    let deploy = |after: &str| {
        format!("name: Deploy\non:\n  workflow: {{ workflows: [{after}] }}\njobs: {{ d: {{ image: x, steps: [{{ run: x }}] }} }}\n")
    };

    // nothing pushed yet: a text is checked all the same
    let w = owner.ok_post(&url, json!({ "content": "on: push\njobs: {}\n" })).await;
    assert_eq!((&w["sha"], &w["workflows"][0]["file"]), (&json!(null), &json!(".forgust/workflows/ci.yml")), "{w}");
    assert_eq!(w["workflows"][0]["errors"][0]["message"], "a workflow needs at least one job", "{w}");
    assert_eq!(owner.ok_post(&url, json!({})).await["workflows"], json!([]));

    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let ci = "name: CI\non: push\njobs: { t: { image: x, steps: [{ run: x }] } }\n";
    let deploy_ci = deploy("CI");
    let files = [(".forgust/workflows/ci.yml", ci), (".forgust/workflows/deploy.yml", deploy_ci.as_str())];
    push_files(&srv, &work, "alice", "alice/app", "main", &files, "ci [skip ci]").await;
    let w = owner.ok_post(&url, json!({ "ref": "main" })).await;
    let clean =
        |file: &str, name: &str| json!({ "file": format!(".forgust/workflows/{file}.yml"), "name": name, "errors": [], "warnings": [] });
    assert_eq!(w["workflows"], json!([clean("ci", "CI"), clean("deploy", "Deploy")]));

    // a text in place of its file, beside the others
    let of = |content: &str| json!({ "ref": "main", "file": ".forgust/workflows/deploy.yml", "content": content });
    assert_eq!(owner.ok_post(&url, of(&deploy("CI"))).await["workflows"], json!([clean("deploy", "Deploy")]));
    let w = owner.ok_post(&url, of(&deploy("Tests"))).await;
    let warning = json!([{ "line": 3, "column": 13, "path": "on.workflow",
        "message": "no workflow is named `Tests` here: its end never starts this one" }]);
    assert_eq!((&w["workflows"][0]["errors"], &w["workflows"][0]["warnings"]), (&json!([]), &warning), "{w}");
    let w = owner.ok_post(&url, of("on: push\njobs:\n  a: { image: x, stepz: 1, steps: [{ run: x }], needs: b }\n")).await;
    let errors = w["workflows"][0]["errors"].as_array().unwrap();
    assert_eq!(
        (w["workflows"][0]["name"].is_null(), errors.len(), &errors[0]["line"], &errors[0]["path"]),
        (true, 2, &json!(3), &json!("jobs.a.stepz")),
        "{w}"
    );
    let large = "#".repeat(512 * 1024 + 1);
    assert_eq!(owner.ok_post(&url, of(&large)).await["workflows"][0]["errors"][0]["message"], "larger than 512 KiB");

    assert_eq!(owner.post(&url, json!({ "file": "ci.yml", "content": ci })).await.0, 400, "not where workflows are");
    assert_eq!(owner.post(&url, json!({ "file": ".forgust/workflows/ci.yml" })).await.0, 400, "a file without its text");
    assert_eq!(owner.post(&url, json!({ "ref": "nope" })).await.0, 404);
    assert_eq!(srv.user("bob", false).await.post(&url, json!({})).await.0, 404, "a private project's stay its own");
    assert!(pipelines(&srv, project).await.is_empty(), "nothing runs");

    let r = reqwest::get(format!("{}/-/schemas/workflow.json", srv.base)).await.unwrap();
    assert_eq!((r.status().as_u16(), r.headers()["access-control-allow-origin"].to_str().unwrap()), (200, "*"));
    assert_eq!(r.json::<serde_json::Value>().await.unwrap()["title"], "Forgust workflow");
}

/// `on: workflow`: a pipeline starts when the one of a workflow it names has
/// ended as it asks, on its commit and ref, as its user; once for each way it
/// ended; three in a row at most.
#[sqlx::test(migrator = "forgust_db::MIGRATOR")]
async fn a_workflow_starts_after_another(pool: sqlx::PgPool) {
    let srv = TestServer::start(pool).await;
    let owner = srv.user("alice", false).await;
    let (project, runner_id, token) = project_runner(&owner, "forgust").await;
    let mut runner = ScriptedRunner::start(&srv, runner_id, &token).await;
    let work = srv.work_dir("app");
    must(git(&work, &["init", "-q", "-b", "main"]).await);
    let url = srv.http_url("alice", "alice/app");
    let wf = |name: &str, on: &str, job: &str| one_job(name, on, "", job);
    let ci = "name: CI\non: push\ndefaults: { image: alpine }\njobs:\n  test: { steps: [{ run: x }] }\n  \
              extra: { when: manual, allow-failure: true, steps: [{ run: x }] }\n";
    for (file, source) in [
        ("ci", ci.to_owned()),
        ("deploy", wf("Deploy", "{ workflow: { workflows: [CI], conclusions: [success] } }", "deploy")),
        ("alert", wf("Alert", "{ workflow: { workflows: [CI], conclusions: [failure] } }", "alert")),
        ("elsewhere", format!("if: github.ref_name == 'other'\n{}", wf("Elsewhere", "{ workflow: { workflows: [CI] } }", "no"))),
        ("broken", BROKEN.replace("on: push", "on: { workflow: { workflows: [CI] } }")),
        // these two would go on for ever
        ("ping", wf("Ping", "{ workflow: { workflows: [Alert, Pong] } }", "ping")),
        ("pong", wf("Pong", "{ workflow: { workflows: [Ping] } }", "pong")),
    ] {
        commit_file(&work, &format!(".forgust/workflows/{file}.yml"), &source, file).await;
    }
    must(git(&work, &["push", "-q", &url, "main"]).await);
    let sha = must(git(&work, &["rev-parse", "HEAD"]).await);
    let names = || async { pipelines(&srv, project).await.into_iter().map(|p| p.1.unwrap()).collect::<Vec<_>>() };

    let test = runner.next().await;
    assert_eq!(names().await, ["broken", "CI"], "nothing else runs on a push");
    let ci_id = test.job.pipeline_id;
    test.complete(&srv, &[], Outcome::Success).await;
    let deploy = runner.next().await;
    assert_eq!(names().await, ["broken", "CI", "Deploy"], "a broken file is said once, an `if:` holds");
    assert_eq!(deploy.job.name, "deploy");
    assert_eq!(deploy.value("CI_PIPELINE_SOURCE"), Some("workflow"));
    assert_eq!(deploy.value("GITHUB_EVENT_NAME"), Some("workflow"));
    assert_eq!((deploy.value("CI_COMMIT_SHA"), deploy.value("CI_COMMIT_BRANCH")), (Some(sha.as_str()), Some("main")));
    assert_eq!(deploy.value("GITLAB_USER_LOGIN"), Some("alice"));
    let ci_iid = forgust_db::ci::pipeline(&srv.state.db, ci_id).await.unwrap().unwrap().iid;
    let shown = owner.ok_get(&format!("/api/v1/projects/{project}/pipelines/{}", ci_iid + 1)).await;
    assert_eq!(shown["upstream"], json!({ "iid": ci_iid, "workflow": "CI", "status": "success" }));
    deploy.complete(&srv, &[], Outcome::Success).await;

    // its manual job played later ends it the same way again: no second deploy
    let builds = forgust_db::ci::builds_of_pipeline(&srv.state.db, ci_id).await.unwrap();
    let extra = builds.iter().find(|b| b.name == "extra").unwrap().id;
    owner.ok_post(&format!("/api/v1/projects/{project}/jobs/{extra}/play"), json!({})).await;
    runner.next().await.complete(&srv, &[], Outcome::Success).await;
    assert!(runner.idle().await);
    assert_eq!(names().await, ["broken", "CI", "Deploy"]);

    // a failure starts the other one, and what follows it, three in a row
    commit_file(&work, "a.txt", "a", "more").await;
    must(git(&work, &["push", "-q", &url, "main"]).await);
    runner.next().await.complete(&srv, &[], Outcome::Failed).await;
    for expected in ["alert", "ping", "pong"] {
        let next = runner.next().await;
        assert_eq!(next.job.name, expected);
        next.complete(&srv, &[], Outcome::Success).await;
    }
    assert!(runner.idle().await, "Ping doesn't start again after Pong");
    assert_eq!(names().await[3..], ["broken", "CI", "Alert", "Ping", "Pong"]);
    let due: i64 = sqlx::query_scalar("SELECT count(*) FROM ci_pipelines WHERE follow_ups_due > 0").fetch_one(&srv.state.db).await.unwrap();
    assert_eq!(due, 0);
}
