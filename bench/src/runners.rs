//! `forgust-bench runners`: pipelines of a few typical shapes on the Forgust runner
//! (`.forgust/workflows`), cold and warm.
//!
//! - **cold**: a new project (no caches, no artifacts, no clone kept by a runner)
//!   and the job images removed from the engine, so the first pipeline pulls them;
//! - **warm**: one project primed by a first pipeline (not counted), then pushes
//!   of a new commit, with the images and caches in place.
//!
//! One pipeline runs at a time on the instance. Times come from the server
//! (`created_at`, `queued_at`, `started_at`, `finished_at`), and each job's phases
//! from the runner's report of them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::Serialize;
use serde_json::Value;

use crate::{git, output, pct, sorted};

#[derive(clap::Parser)]
pub struct RunnersArgs {
    /// Base URL, e.g. http://127.0.0.1:18999
    #[arg(long)]
    url: String,
    /// Personal access token with `api` and `write_repository`.
    #[arg(long, env = "FORGUST_BENCH_TOKEN")]
    token: String,
    /// The user the token belongs to (the namespace of the projects).
    #[arg(long, default_value = "bench")]
    user: String,
    /// The image with git the jobs run in, e.g. 127.0.0.1:5001/bench/git:1
    #[arg(long)]
    git_image: String,
    /// The Rust image of the build scenario, e.g. 127.0.0.1:5001/bench/rust:1
    #[arg(long)]
    rust_image: String,
    /// Cold runs per scenario.
    #[arg(long, default_value_t = 3)]
    cold: usize,
    /// Warm runs per scenario (the `echo` scenario runs twice as many).
    #[arg(long, default_value_t = 10)]
    warm: usize,
    /// Only these scenarios (comma-separated): echo, fanout, chain, cache, build, checkout.
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    /// Where the projects' working copies go.
    #[arg(long)]
    work: PathBuf,
    /// Results file to write.
    #[arg(long, default_value = "bench/results/runners-latest.json")]
    out: PathBuf,
    /// Free text describing the machine.
    #[arg(long, default_value = "unspecified (informative only)")]
    host: String,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Cold,
    Warm,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Cold => "cold",
            Mode::Warm => "warm",
        }
    }
}

/// One pipeline, in milliseconds.
#[derive(Serialize, Debug, Clone)]
struct Sample {
    /// Push started (the client's clock) → pipeline finished (the server's), both on
    /// this host.
    e2e: f64,
    /// Pipeline created → finished, by the server.
    pipeline: f64,
    /// Job queued → claimed by the runner: the first job's, then the mean.
    pickup_first: f64,
    pickup_mean: f64,
    /// Job claimed → finished, summed over the jobs.
    jobs_total: f64,
    /// Time per phase, summed over the jobs: `prepare`, `image_pull`, `cache_restore`, `step:<id>`…
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    phases: BTreeMap<String, f64>,
}

#[derive(Serialize)]
struct Stat {
    p50: f64,
    p95: f64,
    min: f64,
    max: f64,
}

fn stat(v: Vec<f64>) -> Stat {
    let v = sorted(v);
    Stat { p50: pct(&v, 0.5), p95: pct(&v, 0.95), min: v.first().copied().unwrap_or(0.0), max: v.last().copied().unwrap_or(0.0) }
}

#[derive(Serialize)]
struct Row {
    scenario: &'static str,
    mode: Mode,
    n: usize,
    e2e_ms: Stat,
    pipeline_ms: Stat,
    pickup_first_ms: Stat,
    pickup_mean_ms: Stat,
    jobs_total_ms: Stat,
    /// p50 of each phase.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    phases_p50_ms: BTreeMap<String, f64>,
    samples: Vec<Sample>,
}

#[derive(Serialize)]
struct Report<'a> {
    host: String,
    created_at: String,
    git_image: String,
    rust_image: String,
    rows: &'a [Row],
}

// ------------------------------------------------------------------ scenarios

/// One job: checked out at depth 1, in the scenario's image.
struct JobSpec {
    name: String,
    needs: Option<String>,
    script: Vec<String>,
    /// Key and paths.
    cache: Option<(&'static str, &'static [&'static str])>,
    /// Artifact paths, as written.
    artifacts: Option<&'static str>,
    /// A variable pointing into the checkout, set on each step.
    dir_var: Option<(&'static str, &'static str)>,
}

fn job(name: impl Into<String>, script: &[&str]) -> JobSpec {
    JobSpec {
        name: name.into(),
        needs: None,
        script: script.iter().map(|s| s.to_string()).collect(),
        cache: None,
        artifacts: None,
        dir_var: None,
    }
}

#[derive(Clone, Copy)]
enum Image {
    Git,
    Rust,
}

struct Scenario {
    name: &'static str,
    image: Image,
    jobs: Vec<JobSpec>,
    /// Files of the repository, the CI file aside.
    files: fn(&Path) -> Result<()>,
    /// Change made before each warm push (else an empty commit).
    touch: Option<fn(&Path, usize) -> Result<()>>,
    warm_factor: usize,
}

impl Scenario {
    fn new(name: &'static str, image: Image, jobs: Vec<JobSpec>) -> Self {
        Scenario { name, image, jobs, files: |_| Ok(()), touch: None, warm_factor: 1 }
    }
}

/// 200 MiB of incompressible data, made only when the cache didn't bring it.
const CACHE_SCRIPT: &str = "test -f data/blob || { mkdir -p data && head -c 209715200 /dev/urandom > data/blob; }; ls -l data";

fn scenarios() -> Vec<Scenario> {
    let chain = (1..=4)
        .map(|n| JobSpec {
            needs: (n > 1).then(|| format!("l{}", n - 1)),
            artifacts: Some("out/"),
            ..job(format!("l{n}"), &["ls -l out || true", &format!("mkdir -p out && head -c 10485760 /dev/urandom > out/l{n}.bin")])
        })
        .collect();
    vec![
        Scenario { warm_factor: 2, ..Scenario::new("echo", Image::Git, vec![job("job", &["echo hello"])]) },
        Scenario::new("fanout", Image::Git, (1..=20).map(|n| job(format!("j{n:02}"), &["sleep 2"])).collect()),
        Scenario::new("chain", Image::Git, chain),
        Scenario::new("cache", Image::Git, vec![JobSpec { cache: Some(("data", &["data"])), ..job("job", &[CACHE_SCRIPT]) }]),
        Scenario {
            files: build_files,
            touch: Some(build_touch),
            ..Scenario::new(
                "build",
                Image::Rust,
                vec![JobSpec {
                    cache: Some(("build", &["target", ".cargo-home"])),
                    dir_var: Some(("CARGO_HOME", ".cargo-home")),
                    ..job("job", &["cargo build --locked"])
                }],
            )
        },
        Scenario {
            files: |dir| crate::fixture(dir, 2000, 200, 200),
            ..Scenario::new("checkout", Image::Git, vec![job("job", &["ls | wc -l"])])
        },
    ]
}

/// `.forgust/workflows/bench.yml`: a single job carries its image; several get it
/// from `defaults:`.
fn forgust_yaml(image: &str, jobs: &[JobSpec]) -> String {
    let mut s = "name: bench\non:\n  push:\n    branches: [main]\n".to_string();
    let single = jobs.len() == 1;
    if !single {
        s += &format!("defaults:\n  image: {image}\n");
    }
    s += "jobs:\n";
    for j in jobs {
        s += &format!("  {}:\n", j.name);
        if single {
            s += &format!("    image: {image}\n");
        }
        if let Some(n) = &j.needs {
            s += &format!("    needs: [{n}]\n");
        }
        s += "    checkout: { depth: 1 }\n";
        if let Some((key, paths)) = j.cache {
            s += &format!("    cache:\n      key: {key}\n      paths: [{}]\n", paths.join(", "));
        }
        s += "    steps:\n";
        let prefix = j.dir_var.map(|(var, dir)| format!("{var}=$PWD/{dir} ")).unwrap_or_default();
        for line in &j.script {
            s += &format!("      - run: {prefix}{line}\n");
        }
        if let Some(a) = j.artifacts {
            s += &format!("    artifacts:\n      paths: [{a}]\n");
        }
    }
    s
}

/// A small web service on common crates (top-level versions pinned, the lock made
/// here), fetched from crates.io by the job: cold runs download and build them,
/// warm runs restore `target/` and Cargo's downloads from the cache.
fn build_files(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir.join("src"))?;
    std::fs::write(dir.join("Cargo.toml"), BUILD_MANIFEST)?;
    build_touch(dir, 0)?;
    std::fs::write(dir.join(".gitignore"), "target/\n.cargo-home/\n")?;
    output(Command::new("cargo").arg("generate-lockfile").current_dir(dir))?;
    Ok(())
}

const BUILD_MANIFEST: &str = r#"[workspace]

[package]
name = "app"
version = "0.1.0"
edition = "2021"

[dependencies]
serde = { version = "=1.0.219", features = ["derive"] }
serde_json = "=1.0.140"
regex = "=1.11.1"
clap = { version = "=4.5.40", features = ["derive"] }
tokio = { version = "=1.45.1", features = ["full"] }
axum = "=0.8.4"
tracing-subscriber = { version = "=0.3.19", features = ["env-filter", "json"] }
toml = "=0.8.23"
chrono = { version = "=0.4.41", features = ["serde"] }
"#;

/// The app changes on every warm run; its dependencies don't.
fn build_touch(dir: &Path, n: usize) -> Result<()> {
    std::fs::write(
        dir.join("src/main.rs"),
        format!(
            r#"// run {n}
use axum::Router;
use clap::Parser;
use serde::{{Deserialize, Serialize}};

#[derive(Parser)]
struct Args {{
    #[arg(long, default_value = "a+b")]
    pattern: String,
}}

#[derive(Serialize, Deserialize, Debug)]
struct Hit {{
    line: usize,
    text: String,
    at: chrono::DateTime<chrono::Utc>,
}}

#[tokio::main]
async fn main() {{
    tracing_subscriber::fmt().json().init();
    let args = Args::parse();
    let re = regex::Regex::new(&args.pattern).unwrap();
    let cfg: toml::Value = toml::from_str("run = {n}").unwrap();
    let hits: Vec<Hit> = ["aab", "b", "ab"]
        .iter()
        .enumerate()
        .filter(|(_, t)| re.is_match(t))
        .map(|(line, t)| Hit {{ line, text: t.to_string(), at: chrono::Utc::now() }})
        .collect();
    println!("{{}} {{cfg}}", serde_json::to_string(&hits).unwrap());
    let app: Router = Router::new().route("/", axum::routing::get(|| async {{ "hi" }}));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    drop((app, l));
}}
"#
        ),
    )?;
    Ok(())
}

// ------------------------------------------------------------------ running

struct Api {
    client: reqwest::Client,
    url: String,
    token: String,
}

impl Api {
    async fn get(&self, path: &str) -> Result<Value> {
        self.send(self.client.get(format!("{}/api/v1{path}", self.url)), "GET", path).await
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value> {
        self.send(self.client.post(format!("{}/api/v1{path}", self.url)).json(&body), "POST", path).await
    }

    async fn send(&self, req: reqwest::RequestBuilder, method: &str, path: &str) -> Result<Value> {
        let r = req.header("private-token", &self.token).send().await?;
        let status = r.status();
        let body = r.text().await?;
        if !status.is_success() {
            bail!("{method} {path} -> {status}: {body}");
        }
        Ok(serde_json::from_str(&body)?)
    }
}

/// An RFC 3339 time of the server's.
fn time(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|t| t.with_timezone(&Utc))
}

fn ms(v: &Value, from: &str, to: &str) -> Option<f64> {
    Some((time(&v[to])? - time(&v[from])?).num_milliseconds() as f64)
}

/// What every scenario's projects are made with.
struct Setup<'a> {
    a: &'a RunnersArgs,
    api: &'a Api,
    images: [&'a str; 2],
}

impl Setup<'_> {
    fn image(&self, i: Image) -> &str {
        match i {
            Image::Git => self.images[0],
            Image::Rust => self.images[1],
        }
    }

    /// A project with the scenario's files and workflow, committed, not pushed: its
    /// id and working copy.
    async fn new_project(&self, sc: &Scenario, mode: Mode, seq: usize) -> Result<(i64, PathBuf)> {
        let name = format!("{}-{}-{seq}", sc.name, mode.name());
        let p = self.api.post("/projects", serde_json::json!({ "name": name })).await.context("creating a project")?;
        let id = p["id"].as_i64().context("project id")?;
        let dir = self.a.work.join(&name);
        std::fs::create_dir_all(&dir)?;
        git(&dir, &["init", "-q", "-b", "main"])?;
        (sc.files)(&dir)?;
        std::fs::create_dir_all(dir.join(".forgust/workflows"))?;
        std::fs::write(dir.join(".forgust/workflows/bench.yml"), forgust_yaml(self.image(sc.image), &sc.jobs))?;
        git(&dir, &["add", "-A"])?;
        git(&dir, &["commit", "-q", "-m", "bench"])?;
        let host = self.a.url.trim_start_matches("http://").trim_end_matches('/');
        let (user, token) = (&self.a.user, &self.a.token);
        git(&dir, &["remote", "add", "origin", &format!("http://{user}:{token}@{host}/{user}/{name}.git")])?;
        Ok((id, dir))
    }
}

pub async fn run(a: RunnersArgs) -> Result<()> {
    let api = Api { client: reqwest::Client::new(), url: a.url.trim_end_matches('/').to_string(), token: a.token.clone() };
    let setup = Setup { a: &a, api: &api, images: [&a.git_image, &a.rust_image] };
    std::fs::create_dir_all(&a.work)?;
    let mut rows = Vec::new();
    let mut seq = 0usize;

    for sc in scenarios().iter().filter(|s| a.only.is_empty() || a.only.iter().any(|o| o == s.name)) {
        for mode in [Mode::Cold, Mode::Warm] {
            let reps = match mode {
                Mode::Cold => a.cold,
                Mode::Warm => a.warm * sc.warm_factor,
            };
            if reps == 0 {
                continue;
            }
            let label = |rep: &str, ms: f64| eprintln!("{:>8} {:<6} {rep:>5}  {ms:>8.0} ms", sc.name, mode.name());
            // warm: one project, primed by a pipeline that isn't counted
            let warm = match mode {
                Mode::Cold => None,
                Mode::Warm => {
                    seq += 1;
                    let (project, dir) = setup.new_project(sc, mode, seq).await?;
                    label("prime", push_and_wait(&api, project, &dir).await?.e2e);
                    Some((project, dir))
                }
            };
            let mut samples = Vec::new();
            for rep in 0..reps {
                let (project, dir) = match &warm {
                    Some((project, dir)) => {
                        // the first commit was the priming run's
                        next_commit(dir, sc.touch, rep + 1)?;
                        (*project, dir.clone())
                    }
                    None => {
                        seq += 1;
                        let new = setup.new_project(sc, mode, seq).await?;
                        for img in setup.images {
                            let _ = output(Command::new("docker").args(["image", "rm", "-f", img]));
                        }
                        new
                    }
                };
                let sample = push_and_wait(&api, project, &dir).await.with_context(|| format!("{} {} run {rep}", sc.name, mode.name()))?;
                label(&rep.to_string(), sample.e2e);
                samples.push(sample);
            }
            let spread = |f: fn(&Sample) -> f64| stat(samples.iter().map(f).collect());
            rows.push(Row {
                scenario: sc.name,
                mode,
                n: samples.len(),
                e2e_ms: spread(|s| s.e2e),
                pipeline_ms: spread(|s| s.pipeline),
                pickup_first_ms: spread(|s| s.pickup_first),
                pickup_mean_ms: spread(|s| s.pickup_mean),
                jobs_total_ms: spread(|s| s.jobs_total),
                phases_p50_ms: phases_p50(&samples),
                samples,
            });
            // a failure later keeps what was measured
            write_report(&a, &rows)?;
        }
    }

    print_table(&rows);
    eprintln!("wrote {}", a.out.display());
    Ok(())
}

fn write_report(a: &RunnersArgs, rows: &[Row]) -> Result<()> {
    let report = Report {
        host: a.host.clone(),
        created_at: Utc::now().to_rfc3339(),
        git_image: a.git_image.clone(),
        rust_image: a.rust_image.clone(),
        rows,
    };
    if let Some(dir) = a.out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&a.out, serde_json::to_string_pretty(&report)?)?;
    Ok(())
}

/// A new commit for the next run: the scenario's change, else an empty one.
fn next_commit(dir: &Path, touch: Option<fn(&Path, usize) -> Result<()>>, n: usize) -> Result<()> {
    if let Some(t) = touch {
        t(dir, n)?;
        git(dir, &["commit", "-q", "-am", &format!("run {n}")])?;
    } else {
        git(dir, &["commit", "-q", "--allow-empty", "-m", &format!("run {n}")])?;
    }
    Ok(())
}

/// How often the client asks how the pipeline is doing: the end time is the
/// server's, so this only bounds how soon the next run starts, and keeps the
/// server being measured from serving the client.
const POLL: Duration = Duration::from_millis(100);

/// Push HEAD, wait for its pipeline to end (10 minutes at most), and read its times.
async fn push_and_wait(api: &Api, project: i64, dir: &Path) -> Result<Sample> {
    let sha = git(dir, &["rev-parse", "HEAD"])?;
    let (start, pushed_at) = (Instant::now(), Utc::now());
    git(dir, &["push", "-q", "origin", "HEAD:main"])?;
    let deadline = start + Duration::from_secs(600);
    let iid = loop {
        let list = api.get(&format!("/projects/{project}/pipelines?sha={sha}")).await?;
        let items = list.as_array().or_else(|| list["items"].as_array()).cloned().unwrap_or_default();
        if let Some(p) = items.iter().find(|p| p["sha"].as_str() == Some(&sha)) {
            break p["iid"].as_i64().context("pipeline iid")?;
        }
        if Instant::now() > deadline {
            bail!("no pipeline for {sha}");
        }
        tokio::time::sleep(POLL).await;
    };
    let detail = loop {
        let d = api.get(&format!("/projects/{project}/pipelines/{iid}")).await?;
        let status = d["status"].as_str().unwrap_or("").to_string();
        if matches!(status.as_str(), "success" | "failed" | "canceled" | "skipped") {
            if status != "success" {
                bail!("pipeline {iid} of project {project} ended {status}: {}", d["jobs"]);
            }
            break d;
        }
        if Instant::now() > deadline {
            bail!("pipeline {iid} of project {project} still {status} after 10 minutes");
        }
        tokio::time::sleep(POLL).await;
    };
    let finished = time(&detail["finished_at"]).context("pipeline finished_at")?;
    let e2e = (finished - pushed_at).num_milliseconds() as f64;
    let pipeline = ms(&detail, "created_at", "finished_at").context("pipeline times")?;
    let jobs = detail["jobs"].as_array().cloned().unwrap_or_default();
    let mut pickups: Vec<(DateTime<Utc>, f64)> =
        jobs.iter().filter_map(|j| Some((time(&j["queued_at"])?, ms(j, "queued_at", "started_at")?))).collect();
    pickups.sort_by_key(|(at, _)| *at);
    let pickup_first = pickups.first().map(|(_, d)| *d).unwrap_or(0.0);
    let pickup_mean = if pickups.is_empty() { 0.0 } else { pickups.iter().map(|(_, d)| d).sum::<f64>() / pickups.len() as f64 };
    let jobs_total = jobs.iter().filter_map(|j| ms(j, "started_at", "finished_at")).sum();
    let phases = job_phases(api, project, &jobs).await?;
    Ok(Sample { e2e, pipeline, pickup_first, pickup_mean, jobs_total, phases })
}

/// Each phase's time over the pipeline's jobs (their details, 8 at a time), and
/// their logs into `BENCH_TRACES` when set.
async fn job_phases(api: &Api, project: i64, jobs: &[Value]) -> Result<BTreeMap<String, f64>> {
    let traces = std::env::var_os("BENCH_TRACES").map(PathBuf::from);
    let details: Vec<Result<Value>> = futures::stream::iter(jobs.iter().filter_map(|j| j["id"].as_i64()))
        .map(|id| {
            let traces = traces.clone();
            async move {
                // the jobs' logs, to see what a phase spent its time on
                if let Some(dir) = traces {
                    let t = api.get(&format!("/projects/{project}/jobs/{id}/trace")).await?;
                    std::fs::create_dir_all(&dir)?;
                    std::fs::write(dir.join(format!("{project}-{id}.log")), t["content"].as_str().unwrap_or(""))?;
                }
                api.get(&format!("/projects/{project}/jobs/{id}")).await
            }
        })
        .buffer_unordered(8)
        .collect()
        .await;
    let mut phases = BTreeMap::new();
    for job in details {
        for ph in job?["phases"].as_array().into_iter().flatten() {
            let kind = ph["kind"].as_str().unwrap_or("?");
            let key = match (kind, ph["step"].as_str()) {
                ("step", Some(step)) => format!("step:{step}"),
                _ => kind.to_string(),
            };
            *phases.entry(key).or_insert(0.0) += ph["duration"].as_f64().unwrap_or(0.0) * 1000.0;
        }
    }
    Ok(phases)
}

fn phases_p50(samples: &[Sample]) -> BTreeMap<String, f64> {
    let mut by: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for s in samples {
        for (k, v) in &s.phases {
            by.entry(k.clone()).or_default().push(*v);
        }
    }
    by.into_iter().map(|(k, v)| (k, pct(&sorted(v), 0.5))).collect()
}

fn print_table(rows: &[Row]) {
    println!("| scenario | mode | n | push → done p50 | p95 | pipeline p50 | pickup (first) p50 | jobs total p50 |");
    println!("|---|---|---:|---:|---:|---:|---:|---:|");
    for r in rows {
        println!(
            "| {} | {} | {} | {:.0} ms | {:.0} ms | {:.0} ms | {:.0} ms | {:.0} ms |",
            r.scenario,
            r.mode.name(),
            r.n,
            r.e2e_ms.p50,
            r.e2e_ms.p95,
            r.pipeline_ms.p50,
            r.pickup_first_ms.p50,
            r.jobs_total_ms.p50
        );
    }
    println!("\np50 per phase (summed over a pipeline's jobs):\n");
    for r in rows.iter().filter(|r| !r.phases_p50_ms.is_empty()) {
        let phases: Vec<String> = r.phases_p50_ms.iter().map(|(k, v)| format!("{k} {v:.0}")).collect();
        println!("- {} {}: {} ms", r.scenario, r.mode.name(), phases.join(", "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_scenario_is_a_valid_workflow() {
        for sc in scenarios() {
            let yaml = forgust_yaml("registry.example/git:1", &sc.jobs);
            if let Err(e) = forgust_workflows::parse(&yaml, ".forgust/workflows/bench.yml") {
                panic!("{}: {e:?}\n{yaml}", sc.name);
            }
        }
    }

    #[test]
    fn a_directory_variable_is_set_on_each_step() {
        let build = scenarios().into_iter().find(|s| s.name == "build").unwrap();
        assert!(forgust_yaml("img", &build.jobs).contains("- run: CARGO_HOME=$PWD/.cargo-home cargo build --locked"));
    }
}
