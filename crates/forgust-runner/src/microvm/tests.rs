//! The VMs' own tests need KVM, the guest's parts and a static agent, so they
//! run only when asked for (`FORGUST_TEST_MICROVM`, see guest/README.md):
//! `cargo test -p forgust-runner --lib microvm -- --ignored`

use std::time::Instant;

use forgust_runner_protocol::JobId;
use forgust_runner_protocol::job::{Image, ProjectRef};
use forgust_runner_protocol::message::Outcome;
use tokio::sync::watch;

use super::*;
use crate::executor::JobEvent;

#[test]
fn the_initramfs_is_a_cpio_archive_of_the_agent() {
    let c = initramfs(b"agent");
    assert_eq!(c.len() % 4, 0);
    assert!(c.starts_with(b"070701"));
    let init = c.windows(5).position(|w| w == b"init\0").unwrap();
    // the header (110) and the name (5) end at a multiple of 4
    let data = (init + 5).next_multiple_of(4);
    assert_eq!(&c[data..data + 5], b"agent");
    assert!(c.windows(11).any(|w| w == b"TRAILER!!!\0"));
}

#[test]
fn a_dynamic_binary_is_told_from_a_static_one() {
    let mut elf = vec![0u8; 64 + 56];
    elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
    elf[32] = 64;
    elf[54] = 56;
    elf[56] = 1;
    elf[64] = 1;
    assert!(is_static(&elf));
    elf[64] = 3;
    assert!(!is_static(&elf));
    assert!(!is_static(&elf[..60]) && !is_static(b"#!/bin/sh"));
}

struct Bench {
    dir: tempfile::TempDir,
    executor: MicrovmExecutor,
}

/// `FORGUST_TEST_MICROVM`: the folder of the guest's parts and a static
/// `forgust-runner-agent`. Images are kept in it between runs.
fn bench() -> Bench {
    let parts = PathBuf::from(std::env::var_os("FORGUST_TEST_MICROVM").expect("FORGUST_TEST_MICROVM"));
    let dir = tempfile::tempdir_in(&parts).unwrap();
    // stands for the runner's Node
    let node = dir.path().join("node");
    std::fs::create_dir_all(node.join("glibc/bin")).unwrap();
    std::fs::write(node.join("VERSION"), "24.0.0\n").unwrap();
    std::fs::write(node.join("glibc/bin/node"), "the node").unwrap();
    let cfg = config::Config {
        url: "https://forgust.invalid".into(),
        ca_file: None,
        runner_id: 1,
        key_file: "runner.key".into(),
        name: "test".into(),
        docker: Default::default(),
        shell: Default::default(),
        microvm: config::Microvm {
            slots: 2,
            bin_dir: Some(parts.clone()),
            dir: Some(dir.path().join("vm")),
            agent: Some(parts.join("forgust-runner-agent")),
            memory_mb: 1024,
            disk_gb: 2,
            ..Default::default()
        },
        cache: config::Cache { dir: Some(dir.path().join("cache")), shared: false, ..Default::default() },
        git: Default::default(),
        node_dir: Some(node),
    };
    let executor = MicrovmExecutor::new(&cfg, Shared::new(&cfg).unwrap()).unwrap();
    Bench { dir, executor }
}

fn job(id: i64, image: &str, script: &str) -> Job {
    let steps = serde_json::json!([{ "id": "s", "name": "s", "kind": "run", "script": script, "shell": "sh" }]);
    Job {
        id: JobId(id),
        name: "test".into(),
        pipeline_id: 1,
        project: ProjectRef { id: 1, path: "g/p".into() },
        token: "job-token".into(),
        timeout_secs: 120,
        image: Some(Image::new(image)),
        services: vec![],
        env: vec![],
        runtime_env: vec![],
        steps: serde_json::from_value(steps).unwrap(),
        registry_credentials: vec![],
        own_registry: None,
        action_sources: vec![],
        outputs: vec![],
        needs: Default::default(),
    }
}

impl Bench {
    /// `job`'s result and log; canceled once the log holds `cancel_at`.
    async fn run(&self, job: Job, cancel_at: Option<&str>) -> (JobResult, String) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let started = Instant::now();
        let running = self.executor.run(job.clone(), Log::new(job.id, tx), Cancel(stopped));
        let logging = async {
            let mut text = String::new();
            while let Some(ev) = rx.recv().await {
                match ev {
                    JobEvent::Log(_, b) => text.push_str(&String::from_utf8_lossy(&b)),
                    JobEvent::Phase(_, p, _) => eprintln!("{:>6} ms  {p:?}", started.elapsed().as_millis()),
                    JobEvent::Done(..) => eprintln!("{:>6} ms  done", started.elapsed().as_millis()),
                    _ => {}
                }
                if cancel_at.is_some_and(|c| text.contains(c)) {
                    let _ = stop.send(true);
                }
            }
            text
        };
        let (result, text) = futures::join!(running, logging);
        eprintln!("{text}");
        (result, text)
    }

    fn nothing_left(&self) {
        let jobs: Vec<_> = std::fs::read_dir(self.dir.path().join("vm/jobs")).unwrap().collect();
        assert!(jobs.is_empty(), "{jobs:?}");
        let dir = self.dir.path().to_str().unwrap();
        for p in std::fs::read_dir("/proc").unwrap().flatten() {
            let cmdline = std::fs::read(p.path().join("cmdline")).unwrap_or_default();
            assert!(!String::from_utf8_lossy(&cmdline).contains(dir), "{:?} still runs", p.file_name());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KVM and FORGUST_TEST_MICROVM"]
async fn a_job_runs_in_a_vm_of_its_own() {
    let b = bench();
    // what this host serves on its loopback only
    let secret = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = secret.local_addr().unwrap().port();
    let script = format!(
        "echo kernel=$(uname -r) pid1=$(cat /proc/1/comm) id=$(id -u) pwd=$(pwd)\n\
         . /etc/os-release; echo os=$ID\n\
         test -d /run/lock && echo run=ok; stat -c 'su=%a %u' /bin/su; stat -c 'shadow=%G' /etc/shadow\n\
         echo written > file && cat file; df -h /workspace | tail -1\n\
         getent hosts deb.debian.org >/dev/null && echo dns=ok\n\
         bash -c 'exec 3<>/dev/tcp/deb.debian.org/80' && echo out=ok\n\
         for ip in 10.200.0.1 10.200.0.2 10.200.0.53 172.30.0.1; do\n\
           timeout 2 bash -c \"exec 3<>/dev/tcp/$ip/{port}\" 2>/dev/null && echo LOOPBACK-REACHED-$ip\n\
         done\n\
         (sleep 300 &) ; echo end=ok"
    );
    let (r, log) = b.run(job(1, "debian:trixie-slim", &script), None).await;
    assert_eq!(r, JobResult::success(), "{log}");
    for want in ["pid1=init id=0 pwd=/workspace", "os=debian", "run=ok", "su=4755 0", "shadow=shadow", "dns=ok", "out=ok", "end=ok"] {
        assert!(log.contains(want), "no `{want}` in {log}");
    }
    assert!(!log.contains("LOOPBACK-REACHED"), "{log}");
    b.nothing_left();

    // the image is there now; nothing of the first job is
    let (r, log) = b.run(job(2, "debian:trixie-slim", "test ! -e file && exit 7"), None).await;
    assert_eq!((r.outcome, r.exit_code), (Outcome::Failed, Some(7)), "{log}");
    assert!(log.contains("Using image"), "{log}");
    b.nothing_left();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KVM and FORGUST_TEST_MICROVM"]
async fn jobs_run_as_their_images_user_and_stop_when_canceled() {
    let b = bench();
    let (r, log) = b.run(job(3, "curlimages/curl:latest", "id -un; touch mine; echo ready; sleep 60"), Some("ready")).await;
    assert_eq!(r.outcome, Outcome::Canceled, "{log}");
    assert!(log.contains("curl_user"), "{log}");
    b.nothing_left();
    let (r, log) = b.run(job(4, "forgust.invalid/none:1", "true"), None).await;
    assert_eq!(r.failure_reason, Some(FailureReason::ImagePullFailure), "{log}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KVM and FORGUST_TEST_MICROVM"]
async fn a_vm_that_dies_fails_its_job() {
    let b = bench();
    let (r, log) = b
        .run(
            job(5, "debian:trixie-slim", "head -c 300000 /dev/zero | tr '\\0' x > /dev/ttyS0; echo c > /proc/sysrq-trigger; sleep 60"),
            None,
        )
        .await;
    assert_eq!(r.failure_reason, Some(FailureReason::RunnerSystemFailure), "{log}");
    b.nothing_left();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KVM and FORGUST_TEST_MICROVM"]
async fn caches_go_in_and_out_of_vms_running_at_once() {
    let b = bench();
    let steps = |script: &str| {
        let cache = |id: &str, kind: &str| serde_json::json!({ "id": id, "name": id, "kind": kind, "key": "k-non_protected", "files": { "paths": ["kept/"] } });
        let run = serde_json::json!({ "id": "s", "name": "s", "kind": "run", "script": script, "shell": "sh" });
        serde_json::from_value::<Vec<_>>(serde_json::json!([cache("in", "restore_cache"), run, cache("out", "save_cache")])).unwrap()
    };
    let fill = "mkdir -p kept; head -c 200M /dev/urandom > kept/big; cd kept; sha256sum big > sum; cat /forgust/node/glibc/bin/node";
    let first = Job { steps: steps(fill), ..job(6, "debian:trixie-slim", "") };
    let (r, log) = b.run(first, None).await;
    assert_eq!(r, JobResult::success(), "{log}");
    assert!(log.contains("the node"), "{log}");
    b.nothing_left();
    let check = |id| Job { steps: steps("cd kept && sha256sum -c sum"), ..job(id, "debian:trixie-slim", "") };
    let (one, two) = futures::join!(b.run(check(7), None), b.run(check(8), None));
    for (r, log) in [one, two] {
        assert_eq!(r, JobResult::success(), "{log}");
        assert!(log.contains("big: OK"), "{log}");
    }
    b.nothing_left();
}

/// More images than one PCI segment has slots for: the last one runs too.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KVM and FORGUST_TEST_MICROVM"]
async fn a_vm_takes_the_images_of_many_actions() {
    let b = bench();
    let (r, log) = b.run(job(40, "debian:trixie-slim", "true"), None).await;
    assert_eq!(r, JobResult::success(), "{log}");
    let vm = b.dir.path().join("vm");
    let images = std::fs::read_dir(vm.join("images")).unwrap().flatten().map(|e| e.path().join("disk.ext4"));
    let image = images.into_iter().find(|d| d.to_str().unwrap().contains("sha256-")).unwrap();
    let dir = vm.join("jobs/41");
    std::fs::create_dir(&dir).unwrap();
    let own = dir.join("disk.ext4");
    empty_disk(&own, 1 << 30).await.unwrap();
    let disks = vec![Disk { path: image.clone(), read_only: true }, Disk { path: own, read_only: false }];
    let spec = Spec { mode: vm::MODE_JOB, cpus: 1, memory_mb: 512, disks, node: None };
    let started = Instant::now();
    let running = Vm::start(&b.executor.inner.parts, &dir, &spec).unwrap();
    let mut root = None;
    for n in 0..35 {
        let path = dir.join(format!("added{n}"));
        std::fs::hard_link(&image, &path).unwrap();
        if n == 0 {
            // its API answers once it runs
            drop(running.send(&ToGuest::Check { id: "none".into(), command: vec![], timeout_ms: 1 }).await.unwrap());
            eprintln!("answers after {} ms", started.elapsed().as_millis());
        }
        root = Some(running.add_disk(&path).await.unwrap());
    }
    let program = forgust_runner_protocol::vm::Program {
        id: "last".into(),
        host: "last".into(),
        network: None,
        root: root.unwrap(),
        argv: vec!["/bin/sh".into(), "-c".into(), "exit 7".into()],
        env: vec![],
        user: None,
        directory: "/".into(),
        volumes: vec![],
        binds: vec![],
        names: Names { dns: vmm::DNS.into(), hosts: vec![] },
    };
    let (to_agent, _said) = mpsc::channel(64);
    let (_stop, mut stopped) = watch::channel(false);
    let say = crate::actions::Say { to_agent, id: 1, checkout: false };
    assert_eq!(running.container(program, &say, &mut stopped).await.unwrap(), Some(7));
}

fn services(services: serde_json::Value) -> Vec<forgust_runner_protocol::job::Service> {
    serde_json::from_value(services).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KVM and FORGUST_TEST_MICROVM"]
async fn services_answer_to_their_names_in_the_jobs_vm() {
    let b = bench();
    let valkey = "valkey/valkey:9.2.0-alpine";
    let health = |c: &[&str]| serde_json::json!({ "command": c, "interval_ms": 1000, "timeout_ms": 5000, "retries": 30 });
    // two on one port, one by its alias; a database that switches user itself
    let with = services(serde_json::json!([
        { "name": "one", "image": { "name": valkey }, "health": health(&["valkey-cli", "ping"]) },
        { "name": "two", "image": { "name": valkey }, "aliases": ["cache"], "command": ["valkey-server", "--requirepass", "pw"],
          "health": health(&["sh", "-c", "valkey-cli -a pw ping | grep PONG"]) },
        { "name": "db", "image": { "name": "postgres:17-alpine" }, "env": [{ "name": "POSTGRES_PASSWORD", "value": "x" }],
          "health": health(&["pg_isready", "-h", "db", "-U", "postgres"]) },
    ]));
    let script = "set -e\n\
        valkey-cli -h one set k v; valkey-cli -h one get k\n\
        echo two=$(valkey-cli -h cache get k)\n\
        echo db=$(nc -z db 5432 && echo open)\n\
        echo own=$(valkey-cli -h 127.0.0.1 ping 2>&1)\n\
        ls / | grep -c docker-entrypoint || echo mine";
    let (r, log) = b.run(Job { services: with, ..job(9, valkey, script) }, None).await;
    assert_eq!(r, JobResult::success(), "{log}");
    for want in ["Service one is healthy", "Service db is healthy", "two=NOAUTH", "db=open", "own=Could not connect"] {
        assert!(log.contains(want), "no `{want}` in {log}");
    }
    b.nothing_left();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KVM and FORGUST_TEST_MICROVM"]
async fn a_service_that_isnt_healthy_fails_its_job_with_its_output() {
    let b = bench();
    let image = "curlimages/curl:latest";
    let one = |script: &str, check: &[&str]| {
        services(serde_json::json!([{
            "name": "s", "command": ["-c", script], "image": { "name": image, "entrypoint": ["sh"] },
            "health": { "command": check, "interval_ms": 200, "timeout_ms": 300, "retries": 25 },
        }]))
    };
    let cases = [
        // the way out, its own name and its image's user, on the way
        (
            one("id -un; curl -sSo /dev/null http://deb.debian.org && echo out=ok; ping -c1 $(hostname) | head -1; sleep 60", &["false"]),
            "never became healthy",
        ),
        (one("echo bye; exit 3", &["sleep", "9"]), "stopped before it was healthy"),
    ];
    let mut logs = vec![];
    for (i, (services, want)) in cases.into_iter().enumerate() {
        let (r, log) = b.run(Job { services, ..job(10 + i as i64, image, "echo NOT-REACHED") }, None).await;
        assert_eq!(r.failure_reason, Some(FailureReason::ServiceUnhealthy), "{log}");
        assert!(log.contains(want) && !log.contains("NOT-REACHED"), "{log}");
        logs.push(log);
        b.nothing_left();
    }
    assert!(logs[0].contains("curl_user") && logs[0].contains("out=ok") && logs[0].contains("PING s"), "{}", logs[0]);
    assert!(logs[1].contains("bye"), "{}", logs[1]);
    // one that can't start says why
    let none = services(serde_json::json!([{ "name": "s", "image": { "name": image, "entrypoint": ["/no-such"] } }]));
    let (r, log) = b.run(Job { services: none, ..job(12, image, "true") }, None).await;
    assert_eq!(r.failure_reason, Some(FailureReason::RunnerSystemFailure), "{log}");
    assert!(log.contains("starting service s: `/no-such`"), "{log}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KVM and FORGUST_TEST_MICROVM"]
async fn docker_runs_as_a_service() {
    let b = bench();
    let health = serde_json::json!({ "command": ["docker", "info"], "interval_ms": 1000, "timeout_ms": 5000, "retries": 30 });
    let engine = services(serde_json::json!([{
        "name": "docker", "image": { "name": "docker:29-dind" }, "env": [{ "name": "DOCKER_TLS_CERTDIR", "value": "" }], "health": health,
    }]));
    let script = "set -e; export DOCKER_HOST=tcp://docker:2375\n\
        echo driver=$(docker info -f '{{.Driver}}') cgroups=$(docker info -f '{{.CgroupVersion}}')\n\
        printf 'FROM alpine:3.22\\nRUN apk add --no-cache -q file && echo built > /b\\n' | docker build -q -t t -\n\
        docker run --rm --memory 64m t sh -c 'cat /b; cat /sys/fs/cgroup/memory.max'\n\
        docker run -d -p 8000:80 t nc -lk -p 80 -e echo published\n\
        sleep 1; nc docker 8000 </dev/null";
    let (r, log) = b.run(Job { services: engine, ..job(20, "docker:29-cli", script) }, None).await;
    assert_eq!(r, JobResult::success(), "{log}");
    for want in ["driver=overlay", "cgroups=2", "built", "67108864", "published"] {
        assert!(log.contains(want), "no `{want}` in {log}");
    }
    b.nothing_left();
}

/// In a cgroup this user may share out:
/// `systemd-run --user --pipe --wait -p Delegate=yes`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KVM and FORGUST_TEST_MICROVM"]
async fn a_vm_has_a_cgroup_of_its_own() {
    let b = bench();
    let Some(groups) = &b.executor.inner.parts.groups else {
        assert!(std::env::var_os("FORGUST_TEST_CGROUP").is_none(), "this cgroup isn't delegated");
        eprintln!("skipped: this cgroup isn't delegated");
        return;
    };
    // another executor of this process leaves a VM's alone, though nothing is in it yet
    let new = groups.vm(1, 256).unwrap();
    assert!(cgroup::Groups::own().is_some());
    new.procs().unwrap();
    drop(new);
    // of this test: others may run beside it
    let ours = format!("{}/", b.dir.path().display());
    let running = |pid: &str| std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| String::from_utf8_lossy(&c).contains(&ours));
    let vms = || {
        let all = groups.all().into_iter().map(|d| (std::fs::read_to_string(d.join("cgroup.procs")).unwrap_or_default(), d));
        all.filter(|(pids, _)| pids.lines().any(running)).map(|(pids, d)| (pids.lines().count(), d)).collect::<Vec<_>>()
    };
    let mut seen = std::collections::BTreeSet::new();
    let job = b.run(job(30, "debian:trixie-slim", "echo up; sleep 4"), None);
    tokio::pin!(job);
    let mut most = 0;
    let (r, log) = loop {
        tokio::select! {
            done = &mut job => break done,
            () = tokio::time::sleep(std::time::Duration::from_millis(50)) => {
                for (n, dir) in vms() {
                    seen.insert(dir.clone());
                    // its VM may have ended since
                    if n > most && let Ok(max) = std::fs::read_to_string(dir.join("pids.max")) {
                        most = n;
                        assert_eq!(max.trim(), "256");
                    }
                }
            }
        }
    };
    assert_eq!(r, JobResult::success(), "{log}");
    // pasta and the VMM
    assert!(most >= 2, "{most} processes in a VM's cgroup");
    assert!(seen.iter().all(|d| !d.exists()), "{seen:?}");
    b.nothing_left();
}
