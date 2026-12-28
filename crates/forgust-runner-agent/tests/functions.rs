//! The agent running action steps (`func.yml` functions, composite,
//! JavaScript and Docker GitHub actions), as a process fed
//! by a stand-in runner: no container, the workspace and the functions in a
//! temporary folder.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use forgust_runner_protocol::agent::{
    AgentFrame, AgentJob, AgentNode, ContainerImage, ContainerRun, Decoder, FetchKind, FromAgent, ToAgent,
};
use forgust_runner_protocol::job::{Action, ActionSource, Checkout, EnvVar, Shell, Step, StepKind, StepVar, Submodules, Text, When};
use forgust_runner_protocol::message::Outcome;

/// What the agent said: its log, its events, and the fetches it asked for.
struct Ran {
    log: String,
    events: Vec<FromAgent>,
}

impl Ran {
    fn done(&self) -> &FromAgent {
        self.events.iter().rev().find(|e| matches!(e, FromAgent::Done { .. })).expect("the job's end")
    }

    fn ended(&self, id: &str) -> Outcome {
        self.events
            .iter()
            .find_map(|e| match e {
                FromAgent::StepEnded { id: i, outcome, .. } if i == id => Some(*outcome),
                _ => None,
            })
            .unwrap_or_else(|| panic!("step {id} didn't end:\n{}", self.log))
    }
}

fn step(id: &str, kind: StepKind) -> Step {
    Step {
        id: id.into(),
        name: id.into(),
        kind,
        env: vec![],
        working_directory: None,
        timeout_secs: Some(30),
        when: When::Success,
        condition: None,
        continue_on_error: false,
    }
}

fn run_step(id: &str, script: &str) -> Step {
    step(id, StepKind::Run { script: template(script), shell: Shell::Sh })
}

/// `${{ x }}` as the server sends it: an expression piece.
fn template(s: &str) -> Text {
    use forgust_runner_protocol::job::Piece;
    let mut pieces = Vec::new();
    for p in forgust_expr::template(s).unwrap() {
        pieces.push(match p {
            forgust_expr::Part::Text(t) => Piece::Text(t),
            forgust_expr::Part::Expr { src, .. } => Piece::Expr(src),
        });
    }
    Text::from_pieces(pieces)
}

fn action(id: &str, source: ActionSource, with: &[(&str, &str)]) -> Step {
    let with = with.iter().map(|(k, v)| StepVar { name: (*k).into(), value: template(v) }).collect();
    step(id, StepKind::Action(Action { source, with }))
}

/// The stand-in runner's answer to a `Fetch`.
enum Reply {
    /// The files and the digest (or commit), at once.
    Now(Vec<u8>, String),
    /// It can't.
    Nothing,
    /// The files and the digest, this long after.
    Late(Duration, Vec<u8>, String),
    /// A cancel at once, then the files and the digest this long after.
    CancelThenLate(Duration, Vec<u8>, String),
}

/// How the stand-in runner answers a `Fetch`: reference, digest, kind.
type Fetcher<'a> = dyn FnMut(&str, Option<&str>, FetchKind) -> Reply + 'a;

/// What a Docker action's stand-in container does.
enum Container {
    /// Prints this, and ends with that exit code (None: it couldn't run).
    Ends(Vec<u8>, Option<i32>),
    /// Prints this, then runs until it's stopped (it then exits with 143).
    Hangs(Vec<u8>),
    /// The job is canceled while it runs; it ends all the same.
    Canceled(Vec<u8>, Option<i32>),
    /// Ends, after what came late of another container (its output, its end).
    AfterAnother(Vec<u8>, Option<i32>),
}

/// The stand-in container for a run, given the job's `/github` folder.
type Containers<'a> = dyn FnMut(&ContainerRun, &Path) -> Container + 'a;

/// What the stand-in runner does: answers fetches, and sends a restore
/// step's cache (None: a miss) when the step starts.
struct Setup<'a> {
    steps: Vec<Step>,
    env: Vec<EnvVar>,
    fetch: Box<Fetcher<'a>>,
    caches: HashMap<String, Option<Vec<u8>>>,
    /// The key the runner names for a restore step's cache (a fallback's).
    cache_keys: HashMap<String, String>,
    /// The runner's Node, where the agent finds it ([`node_dir`]).
    node: Option<std::path::PathBuf>,
    /// Docker actions' containers, when the runner runs them.
    containers: Option<Box<Containers<'a>>>,
    /// The runner goes away once the job is given.
    gone: bool,
}

impl<'a> Setup<'a> {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps,
            env: vec![],
            fetch: Box::new(|_, _, _| Reply::Nothing),
            caches: HashMap::new(),
            cache_keys: HashMap::new(),
            node: None,
            containers: None,
            gone: false,
        }
    }
}

/// Run `steps` in `dir/ws`; `fetch` answers each `Fetch` with a tar and a
/// digest (or None: it can't).
fn run(dir: &Path, steps: Vec<Step>, mut fetch: impl FnMut(&str, Option<&str>) -> Option<(Vec<u8>, String)>) -> Ran {
    let mut setup = Setup::new(steps);
    setup.fetch = Box::new(move |r, d, _| match fetch(r, d) {
        Some((tar, digest)) => Reply::Now(tar, digest),
        None => Reply::Nothing,
    });
    run_with(dir, setup)
}

/// What the writer thread sends the agent, in order: a message, raw bytes,
/// or a pause.
enum Out {
    Line(ToAgent),
    Bytes(Vec<u8>),
    Wait(Duration),
    /// Nothing more, ever.
    Close,
}

fn run_with(dir: &Path, mut setup: Setup<'_>) -> Ran {
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let tmp = dir.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    // the volume the runner mounts, for Docker actions
    let github = dir.join("github");
    std::fs::create_dir_all(&github).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_forgust-runner-agent"))
        .env("TMPDIR", &tmp)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut env = vec![EnvVar { name: "PATH".into(), value: std::env::var("PATH").unwrap(), masked: false, file: false }];
    env.append(&mut setup.env);
    let restores: HashMap<String, bool> = setup.steps.iter().map(|s| (s.id.clone(), matches!(s.kind, StepKind::RestoreCache(_)))).collect();
    let job = AgentJob {
        workspace: ws.display().to_string(),
        env,
        runtime_env: vec![],
        token: "fgjt-test-token".into(),
        user: None,
        steps: setup.steps,
        outputs: vec![],
        needs: Default::default(),
        // no Node unless the test gives one
        node: setup.node.take().map(|d| AgentNode { dir: d.display().to_string(), version: "24.0.0".into() }),
        github_dir: setup.containers.is_some().then(|| github.display().to_string()),
        seeded: false,
        checkout_helper: setup.containers.is_some(),
        out_dir: None,
    };
    // one writer, in order: a late answer holds back what comes after it, as one runner's pipe does
    let (tx, rx) = std::sync::mpsc::channel::<Out>();
    let writer = std::thread::spawn(move || {
        for o in rx {
            let ok = match o {
                Out::Line(m) => {
                    let mut s = serde_json::to_string(&m).unwrap();
                    s.push('\n');
                    stdin.write_all(s.as_bytes())
                }
                Out::Bytes(b) => stdin.write_all(&b),
                Out::Wait(d) => {
                    std::thread::sleep(d);
                    Ok(())
                }
                Out::Close => break,
            };
            if ok.is_err() {
                break;
            }
        }
    });
    let send_tar = |tx: &std::sync::mpsc::Sender<Out>, tar: Vec<u8>| {
        tx.send(Out::Line(ToAgent::Data { len: tar.len() })).unwrap();
        tx.send(Out::Bytes(tar)).unwrap();
        tx.send(Out::Line(ToAgent::DataEnd)).unwrap();
    };
    tx.send(Out::Line(ToAgent::Start(Box::new(job)))).unwrap();
    if setup.gone {
        tx.send(Out::Close).unwrap();
    }
    let output = |tx: &std::sync::mpsc::Sender<Out>, id: u32, printed: Vec<u8>| {
        if !printed.is_empty() {
            tx.send(Out::Line(ToAgent::Output { id, len: printed.len() })).unwrap();
            tx.send(Out::Bytes(printed)).unwrap();
        }
    };
    let ended = |tx: &std::sync::mpsc::Sender<Out>, id: u32, exit_code: Option<i32>| {
        tx.send(Out::Line(ToAgent::ContainerEnded { id, exit_code })).unwrap();
    };
    // the hanging container's id
    let mut hanging = None;
    let mut decoder = Decoder::default();
    let mut ran = Ran { log: String::new(), events: vec![] };
    let mut buf = vec![0; 64 * 1024];
    'read: loop {
        let n = stdout.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        decoder.push(&buf[..n]);
        while let Some(f) = decoder.next_frame().unwrap() {
            match f {
                AgentFrame::Log(b) => ran.log.push_str(&String::from_utf8_lossy(&b)),
                AgentFrame::Data(_) => {}
                AgentFrame::Event(e) => {
                    match &e {
                        FromAgent::Fetch { reference, digest, kind } => match (setup.fetch)(reference, digest.as_deref(), *kind) {
                            Reply::Now(tar, d) => {
                                send_tar(&tx, tar);
                                tx.send(Out::Line(ToAgent::Fetched { digest: Some(d) })).unwrap();
                            }
                            Reply::Nothing => tx.send(Out::Line(ToAgent::Fetched { digest: None })).unwrap(),
                            Reply::Late(after, tar, d) => {
                                tx.send(Out::Wait(after)).unwrap();
                                send_tar(&tx, tar);
                                tx.send(Out::Line(ToAgent::Fetched { digest: Some(d) })).unwrap();
                            }
                            Reply::CancelThenLate(after, tar, d) => {
                                tx.send(Out::Line(ToAgent::Cancel)).unwrap();
                                tx.send(Out::Wait(after)).unwrap();
                                send_tar(&tx, tar);
                                tx.send(Out::Line(ToAgent::Fetched { digest: Some(d) })).unwrap();
                            }
                        },
                        FromAgent::StepStarted { id } if restores.get(id).copied().unwrap_or(false) => {
                            match setup.caches.get(id).cloned().flatten() {
                                Some(tar) => send_tar(&tx, tar),
                                None => tx.send(Out::Line(ToAgent::DataEnd)).unwrap(),
                            }
                            let matched_key = setup.cache_keys.get(id).cloned();
                            tx.send(Out::Line(ToAgent::TransferDone { ok: true, matched_key })).unwrap();
                        }
                        // an outgoing tar: kept
                        FromAgent::Packed { .. } | FromAgent::Unchanged { .. } => {
                            // a runner that is gone doesn't answer
                            let _ = tx.send(Out::Line(ToAgent::TransferDone { ok: true, matched_key: None }));
                        }
                        FromAgent::Container(run) => {
                            let containers = setup.containers.as_mut().expect("a runner that runs containers");
                            let id = run.id;
                            match containers(run, &github) {
                                Container::Ends(printed, exit_code) => {
                                    output(&tx, id, printed);
                                    ended(&tx, id, exit_code);
                                }
                                Container::Hangs(printed) => {
                                    output(&tx, id, printed);
                                    hanging = Some(id);
                                }
                                Container::Canceled(printed, exit_code) => {
                                    output(&tx, id, printed);
                                    tx.send(Out::Line(ToAgent::Cancel)).unwrap();
                                    ended(&tx, id, exit_code);
                                }
                                Container::AfterAnother(printed, exit_code) => {
                                    output(&tx, id + 100, b"stale output\n".to_vec());
                                    ended(&tx, id + 100, Some(7));
                                    output(&tx, id, printed);
                                    ended(&tx, id, exit_code);
                                }
                            }
                        }
                        FromAgent::StopContainer { id } if hanging == Some(*id) => {
                            hanging = None;
                            ended(&tx, *id, Some(143));
                        }
                        _ => {}
                    }
                    let last = e == FromAgent::Saved;
                    ran.events.push(e);
                    if last {
                        break 'read;
                    }
                }
            }
        }
    }
    drop(tx);
    let _ = writer.join();
    child.wait().unwrap();
    ran
}

/// A job is as long as its steps' processes, whatever their number.
#[test]
fn a_step_ends_as_soon_as_its_process_does() {
    let dir = tempfile::tempdir().unwrap();
    let steps = (0..60).map(|n| run_step(&format!("s{n}"), "true")).collect();
    let started = std::time::Instant::now();
    let ran = run(dir.path(), steps, |_, _| None);
    assert!(matches!(ran.done(), FromAgent::Done { outcome: Outcome::Success, .. }), "{}", ran.log);
    // 50 ms each would be 3 s
    assert!(started.elapsed() < Duration::from_secs(2), "60 empty steps took {:?}", started.elapsed());
}

/// The runner gone (its messages end) cancels the job; the steps that run
/// whatever happens still do, and the agent ends.
#[test]
fn the_last_steps_run_once_the_runner_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let always = |id: &str| Step { when: When::Always, ..run_step(id, &format!("echo {id} ran")) };
    let mut setup = Setup::new(vec![run_step("long", "sleep 30"), always("one"), always("two")]);
    setup.gone = true;
    let started = std::time::Instant::now();
    let ran = run_with(dir.path(), setup);
    assert!(ran.log.contains("one ran") && ran.log.contains("two ran"), "{}", ran.log);
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A tar of `files` (path, content, executable).
fn tar(files: &[(&str, &str, bool)]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    for (path, content, exec) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(content.len() as u64);
        h.set_mode(if *exec { 0o755 } else { 0o644 });
        h.set_cksum();
        b.append_data(&mut h, path, content.as_bytes()).unwrap();
    }
    b.into_inner().unwrap()
}

const GREET: &str = r#"
spec:
  inputs:
    who:
      type: string
    times:
      type: number
      default: 2
  outputs:
    greeting:
      type: string
    count:
      type: number
---
exec:
  command:
    - sh
    - -c
    - |
      echo "hi $0 x$1 from $PWD"
      printf '{"name":"greeting","value":"hello %s"}\n' "$0" >> "$2"
      echo '{"name":"count","value":2}' >> "$2"
      echo '{"name":"FROM_FN","value":"exported"}' >> "$3"
    - ${{ inputs.who }}
    - ${{ inputs.times }}
    - ${{ output_file }}
    - ${{ export_file }}
  work_dir: ${{ func_dir }}
"#;

#[test]
fn a_local_function_runs_and_its_outputs_and_exports_go_on() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("ws/.forgust/greet/func.yml"), GREET);
    let ran = run(
        dir.path(),
        vec![
            action("greet", ActionSource::Local { path: ".forgust/greet".into() }, &[("who", "${{ env.WHO_FROM_JOB || 'world' }}")]),
            run_step("after", "echo \"got ${{ steps.greet.outputs.greeting }} ${{ steps.greet.outputs.count }} $FROM_FN\""),
        ],
        |_, _| None,
    );
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    assert!(ran.log.contains("hi world x2 from"), "{}", ran.log);
    assert!(ran.log.contains(".forgust/greet"), "work_dir is func_dir: {}", ran.log);
    assert!(ran.log.contains("got hello world 2 exported"), "{}", ran.log);
}

#[test]
fn an_oci_function_is_fetched_once_and_calls_its_own_steps() {
    let dir = tempfile::tempdir().unwrap();
    let image = tar(&[
        (
            "func.yml",
            "spec:\n  inputs:\n    x:\n      type: struct\n  outputs: delegate\n---\nrun:\n  - name: say\n    script: echo nested-${{ inputs.x.word }}\n  - name: inner\n    func: ./inner\n    inputs:\n      n: ${{ inputs.x.n }}\ndelegate: inner\n",
            false,
        ),
        (
            "inner/func.yml",
            "spec:\n  inputs:\n    n:\n      type: number\n  outputs:\n    twice:\n      type: number\n---\nexec:\n  command: [\"${{ func_dir }}/twice.sh\", \"${{ inputs.n }}\", \"${{ output_file }}\"]\n",
            false,
        ),
        ("inner/twice.sh", "#!/bin/sh\necho \"{\\\"name\\\":\\\"twice\\\",\\\"value\\\":$(($1 * 2))}\" >> \"$2\"\n", true),
    ]);
    let mut fetches = Vec::new();
    let source = ActionSource::Oci { reference: "registry.example/f/demo:1".into(), digest: "sha256:abc".into(), file: None };
    let ran = run(
        dir.path(),
        vec![
            action("one", source.clone(), &[("x", r#"{"word":"hi","n":"21"}"#)]),
            action("two", source, &[("x", r#"{"word":"again","n":1}"#)]),
            run_step("after", "echo \"twice ${{ steps.one.outputs.twice }} ${{ steps.two.outputs.twice }}\""),
        ],
        |r, d| {
            fetches.push((r.to_owned(), d.map(str::to_owned)));
            Some((image.clone(), "sha256:abc".into()))
        },
    );
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    assert_eq!(fetches, [("registry.example/f/demo:1".to_owned(), Some("sha256:abc".to_owned()))]);
    assert!(ran.log.contains("nested-hi") && ran.log.contains("nested-again"), "{}", ran.log);
    assert!(ran.log.contains("twice 42 2"), "{}", ran.log);
}

#[test]
fn a_tag_is_fetched_once_per_job() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("ws/twice/func.yml"),
        "spec: {}\n---\nrun:\n  - name: a\n    func: registry.example/f/tagged:1\n  - name: b\n    func: registry.example/f/tagged:1\n",
    );
    let image = tar(&[("func.yml", "spec: {}\n---\nrun:\n  - name: hi\n    script: echo tagged-ran\n", false)]);
    let mut fetches = Vec::new();
    let ran = run(dir.path(), vec![action("t", ActionSource::Local { path: "twice".into() }, &[])], |r, d| {
        fetches.push((r.to_owned(), d.map(str::to_owned)));
        Some((image.clone(), "sha256:tagged".into()))
    });
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    // the runner pins it once; the second call reuses that digest
    assert_eq!(fetches, [("registry.example/f/tagged:1".to_owned(), None)]);
    assert_eq!(ran.log.matches("tagged-ran").count(), 2, "{}", ran.log);
    assert_eq!(ran.log.matches("registry.example/f/tagged:1 → sha256:tagged").count(), 1, "{}", ran.log);
}

#[test]
fn what_goes_wrong_is_said() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("ws/greet/func.yml"), GREET);
    write(&dir.path().join("ws/gh/action.yml"), "runs: {using: node24, main: index.js}\n");
    let ran = run(
        dir.path(),
        vec![
            action("missing", ActionSource::Local { path: "greet".into() }, &[]),
            action("unknown", ActionSource::Local { path: "greet".into() }, &[("who", "a"), ("nope", "b")]),
            action("github", ActionSource::Local { path: "gh".into() }, &[]),
            action("nowhere", ActionSource::Oci { reference: "r.example/f/x:1".into(), digest: "sha256:00".into(), file: None }, &[]),
        ]
        .into_iter()
        .map(|mut s| {
            s.continue_on_error = true;
            s
        })
        .collect(),
        |_, _| None,
    );
    for id in ["missing", "unknown", "github", "nowhere"] {
        assert_eq!(ran.ended(id), Outcome::Failed, "{id}");
    }
    assert!(ran.log.contains("input `who` is required"), "{}", ran.log);
    assert!(ran.log.contains("input `nope`: this function takes times, who"), "{}", ran.log);
    assert!(ran.log.contains("this runner has no Node for JavaScript actions"), "{}", ran.log);
    assert!(ran.log.contains("`r.example/f/x:1` couldn't be fetched"), "{}", ran.log);
}

#[test]
fn a_function_s_files_lose_setuid_and_write_for_others() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut b = tar::Builder::new(Vec::new());
    for (path, content, mode) in
        [("func.yml", "spec: {}\n---\nrun:\n  - name: hi\n    script: echo ran\n", 0o666), ("bin/x", "#!/bin/sh\n", 0o4777)]
    {
        let mut h = tar::Header::new_gnu();
        h.set_size(content.len() as u64);
        h.set_mode(mode);
        h.set_cksum();
        b.append_data(&mut h, path, content.as_bytes()).unwrap();
    }
    let image = b.into_inner().unwrap();
    let source = ActionSource::Oci { reference: "registry.example/f/suid:1".into(), digest: "sha256:5e".into(), file: None };
    let ran = run(dir.path(), vec![action("s", source, &[])], |_, _| Some((image.clone(), "sha256:5e".into())));
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    let kept = dir.path().join("tmp/forgust-functions/sha256-5e");
    let mode = |p: &str| std::fs::metadata(kept.join(p)).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode("bin/x"), 0o755);
    assert_eq!(mode("func.yml"), 0o644);
}

#[test]
fn a_functions_folder_someone_else_made_is_refused() {
    let image = tar(&[("func.yml", "spec: {}\n---\nrun:\n  - name: hi\n    script: echo ran\n", false)]);
    let source = ActionSource::Oci { reference: "registry.example/f/x:1".into(), digest: "sha256:aa".into(), file: None };
    // a link to a folder of the steps' user, or a folder anyone can write to
    for hostile in ["link", "open"] {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("tmp/forgust-functions");
        std::fs::create_dir_all(dir.path().join("tmp")).unwrap();
        if hostile == "link" {
            std::fs::create_dir(dir.path().join("planted")).unwrap();
            std::os::unix::fs::symlink(dir.path().join("planted"), &base).unwrap();
        } else {
            use std::os::unix::fs::PermissionsExt;
            std::fs::create_dir(&base).unwrap();
            std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o777)).unwrap();
        }
        let ran = run(dir.path(), vec![action("x", source.clone(), &[])], |_, _| Some((image.clone(), "sha256:aa".into())));
        assert_eq!(ran.ended("x"), Outcome::Failed, "{hostile}");
        assert!(ran.log.contains("isn't the agent's own folder"), "{hostile}: {}", ran.log);
    }
}

#[test]
fn what_a_called_function_exports_its_caller_sees() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("ws/outer/func.yml"),
        "spec: {}\n---\nrun:\n  - name: setup\n    func: ./setup\n  - name: use\n    script: echo \"tool at $TOOL_HOME\"\n",
    );
    write(
        &dir.path().join("ws/outer/setup/func.yml"),
        "spec: {}\n---\nexec:\n  command: [sh, -c, 'echo {\\\"name\\\":\\\"TOOL_HOME\\\",\\\"value\\\":\\\"/opt/t\\\"} >> \"$0\"', \"${{ export_file }}\"]\n",
    );
    let ran = run(
        dir.path(),
        vec![action("o", ActionSource::Local { path: "outer".into() }, &[]), run_step("after", "echo \"later $TOOL_HOME\"")],
        |_, _| None,
    );
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    assert!(ran.log.contains("tool at /opt/t"), "{}", ran.log);
    assert!(ran.log.contains("later /opt/t"), "{}", ran.log);
}

#[test]
fn a_function_the_job_pins_is_called_as_pinned() {
    let dir = tempfile::tempdir().unwrap();
    // called by tag before the step that names it runs
    write(&dir.path().join("ws/calls/func.yml"), "spec: {}\n---\nrun:\n  - name: c\n    func: registry.example/f/pinned:1\n");
    let image = tar(&[("func.yml", "spec: {}\n---\nrun:\n  - name: hi\n    script: echo pinned-ran\n", false)]);
    let mut fetches = Vec::new();
    let ran = run(
        dir.path(),
        vec![
            action("calls", ActionSource::Local { path: "calls".into() }, &[]),
            action(
                "named",
                ActionSource::Oci { reference: "registry.example/f/pinned:1".into(), digest: "sha256:p1".into(), file: None },
                &[],
            ),
        ],
        |r, d| {
            fetches.push((r.to_owned(), d.map(str::to_owned)));
            Some((image.clone(), "sha256:p1".into()))
        },
    );
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    assert_eq!(fetches, [("registry.example/f/pinned:1".to_owned(), Some("sha256:p1".to_owned()))]);
    assert_eq!(ran.log.matches("pinned-ran").count(), 2, "{}", ran.log);
}

#[test]
fn a_definition_outside_or_behind_a_link_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("secret.yml"), "spec: {}\n---\nrun:\n  - name: s\n    script: echo secret-ran\n");
    write(&dir.path().join("outside/func.yml"), "spec: {}\n---\nrun:\n  - name: s\n    script: echo outside-ran\n");
    std::fs::create_dir_all(dir.path().join("ws/linked")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("secret.yml"), dir.path().join("ws/linked/func.yml")).unwrap();
    let ran = run(
        dir.path(),
        vec![
            action("linked", ActionSource::Local { path: "linked".into() }, &[]),
            action("outside", ActionSource::Local { path: "../outside".into() }, &[]),
        ]
        .into_iter()
        .map(|mut s| {
            s.continue_on_error = true;
            s
        })
        .collect(),
        |_, _| None,
    );
    assert_eq!(ran.ended("linked"), Outcome::Failed);
    assert_eq!(ran.ended("outside"), Outcome::Failed);
    assert!(ran.log.contains("it is a link"), "{}", ran.log);
    assert!(ran.log.contains("`./../outside` is outside"), "{}", ran.log);
    assert!(!ran.log.contains("-ran"), "{}", ran.log);
}

// ---------------------------------------------------------------- GitHub actions

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn git(reference: &str, path: Option<&str>) -> ActionSource {
    ActionSource::Git { reference: reference.into(), sha: SHA.into(), path: path.map(Into::into) }
}

fn var(name: &str, value: &str) -> EnvVar {
    EnvVar { name: name.into(), value: value.into(), masked: false, file: false }
}

#[test]
fn a_composite_action_from_git_runs_its_steps_and_the_actions_they_use() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tar(&[(
        "greet/action.yml",
        r#"
name: Greet
inputs:
  who: { required: true }
  greeting: { default: "hello from ${{ github.actor }}" }
outputs:
  said: { value: "${{ steps.say.outputs.text }}" }
  inner: { value: "${{ steps.inner.outputs.twice }}" }
runs:
  using: composite
  steps:
    - id: say
      shell: sh
      run: |
        echo "${{ inputs.greeting }}, ${{ inputs.who }} ($INPUT_WHO) in $(basename "$GITHUB_ACTION_PATH") as $GITHUB_ACTION"
        echo "text=${{ inputs.greeting }} ${{ inputs.who }}" >> "$GITHUB_OUTPUT"
        echo "SET_BY_ACTION=yes" >> "$GITHUB_ENV"
    - id: inner
      uses: acme/inner@v2
      with: { n: 21 }
    - name: after inner
      shell: sh
      run: echo "inner said ${{ steps.inner.outputs.twice }} and env $SET_BY_ACTION"
"#,
        false,
    )]);
    let inner = tar(&[(
        "action.yml",
        "inputs: {n: {}}\noutputs:\n  twice: {value: '${{ steps.t.outputs.v }}'}\nruns:\n  using: composite\n  steps:\n    - id: t\n      shell: sh\n      run: echo \"v=$((${{ inputs.n }} * 2))\" >> \"$GITHUB_OUTPUT\"\n",
        false,
    )]);
    let mut fetches = Vec::new();
    let mut setup = Setup::new(vec![
        action("g", git("acme/tools/greet@v1", Some("greet")), &[("who", "world")]),
        run_step("after", "echo \"said ${{ steps.g.outputs.said }} / ${{ steps.g.outputs.inner }} / $SET_BY_ACTION\""),
    ]);
    setup.env = vec![var("GITHUB_ACTOR", "alice")];
    setup.fetch = Box::new(|r, d, k| {
        fetches.push((r.to_owned(), d.map(str::to_owned), k));
        match r {
            "acme/tools/greet@v1" => Reply::Now(repo.clone(), SHA.into()),
            "acme/inner@v2" => Reply::Now(inner.clone(), "b".repeat(40)),
            _ => Reply::Nothing,
        }
    });
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    assert_eq!(
        fetches,
        [("acme/tools/greet@v1".to_owned(), Some(SHA.to_owned()), FetchKind::Git), ("acme/inner@v2".to_owned(), None, FetchKind::Git),]
    );
    assert!(ran.log.contains("hello from alice, world (world) in greet as g"), "{}", ran.log);
    assert!(ran.log.contains(&format!("acme/inner@v2 → {}", "b".repeat(40))), "{}", ran.log);
    assert!(ran.log.contains("inner said 42 and env yes"), "{}", ran.log);
    assert!(ran.log.contains("said hello from alice world / 42 / yes"), "{}", ran.log);
}

#[test]
fn only_an_action_of_the_checkout_reads_the_token_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    // the token is masked in the log: its length tells
    let source = r#"
inputs:
  token: { default: "${{ github.token }}" }
  elsewhere: { default: "${{ github.server_url == 'https://github.com' && github.token || 'none' }}" }
runs:
  using: composite
  steps:
    - shell: sh
      env: { READ: "${{ github.token }}" }
      run: echo "$GITHUB_ACTION token=${#INPUT_TOKEN} elsewhere=$INPUT_ELSEWHERE read=${#READ}"
"#;
    write(&dir.path().join("ws/own/action.yml"), source);
    let repo = tar(&[("action.yml", source, false)]);
    let mut setup = Setup::new(vec![
        action("own", ActionSource::Local { path: "own".into() }, &[]),
        action("fetched", git("acme/a@v1", None), &[]),
        action("given", git("acme/a@v1", None), &[("token", "${{ github.token }}")]),
    ]);
    setup.env = vec![var("GITHUB_SERVER_URL", "https://forge.example")];
    setup.fetch = Box::new(|_, _, _| Reply::Now(repo.clone(), SHA.into()));
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    let len = "fgjt-test-token".len();
    for line in [
        format!("own token={len} elsewhere=none read={len}"),
        "fetched token=0 elsewhere=none read=0".into(),
        format!("given token={len} elsewhere=none read=0"),
    ] {
        assert!(ran.log.contains(&line), "{line}: {}", ran.log);
    }
    // said for the input left empty, not for the one that didn't come to it
    assert_eq!(ran.log.matches("Input `token` is left empty").count(), 1, "{}", ran.log);
    assert!(!ran.log.contains("Input `elsewhere`"), "{}", ran.log);
}

/// `github-script` refuses an empty token: it gets one that opens nothing,
/// from the workflow and inside another action, never the job's.
#[test]
fn github_script_runs_without_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"
inputs:
  github-token: { default: "${{ github.token }}" }
runs:
  using: composite
  steps: [{ shell: sh, run: 'echo "$GITHUB_ACTION got=${{ inputs.github-token }} length=${#INPUT_WHO}"', env: { INPUT_WHO: "${{ inputs.github-token }}" } }]
"#;
    let outer = tar(&[(
        "action.yml",
        "runs:\n  using: composite\n  steps:\n    - { id: nested, uses: actions/github-script@v9 }\n    - { id: passed, uses: actions/github-script@v9, with: { github-token: \"${{ github.token }}\" } }\n",
        false,
    )]);
    let script = tar(&[("action.yml", script, false)]);
    // a commit each: the files of one are unpacked once
    let at = |reference: &str, c: &str| ActionSource::Git { reference: reference.into(), sha: c.repeat(40), path: None };
    let mut setup = Setup::new(vec![
        action("alone", at("actions/github-script@v9", "a"), &[]),
        action("outer", at("acme/outer@v1", "b"), &[]),
        action("given", at("actions/github-script@v9", "a"), &[("github-token", "${{ github.token }}")]),
        action("another", at("acme/script@v1", "c"), &[]),
    ]);
    setup.fetch = Box::new(move |r, _, _| match r {
        "acme/outer@v1" => Reply::Now(outer.clone(), "b".repeat(40)),
        "acme/script@v1" => Reply::Now(script.clone(), "c".repeat(40)),
        _ => Reply::Now(script.clone(), "a".repeat(40)),
    });
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    let len = "fgjt-test-token".len();
    for line in [
        "alone got=not-given".to_owned(),
        "nested got=not-given".into(),
        "passed got=not-given".into(),
        format!("length={len}"),
        "another got= length=0".into(),
    ] {
        assert!(ran.log.contains(&line), "{line}: {}", ran.log);
    }
    assert_eq!(ran.log.matches("The script runs without this job's token").count(), 3, "{}", ran.log);
}

#[test]
fn an_action_names_a_folder_of_a_repository_by_its_url() {
    let dir = tempfile::tempdir().unwrap();
    let outer =
        tar(&[("action.yml", "runs:\n  using: composite\n  steps:\n    - uses: https://code.example.com/g/sub/r//lint/rust@v1\n", false)]);
    let inner = tar(&[
        ("action.yml", "runs:\n  using: composite\n  steps:\n    - {shell: sh, run: echo at the root}\n", false),
        ("lint/rust/action.yml", "runs:\n  using: composite\n  steps:\n    - {shell: sh, run: echo in the folder}\n", false),
    ]);
    let mut setup = Setup::new(vec![action("o", git("acme/outer@v1", None), &[])]);
    setup.fetch = Box::new(|r, _, _| match r {
        "acme/outer@v1" => Reply::Now(outer.clone(), SHA.into()),
        "https://code.example.com/g/sub/r//lint/rust@v1" => Reply::Now(inner.clone(), "c".repeat(40)),
        _ => Reply::Nothing,
    });
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    assert!(ran.log.contains("in the folder"), "{}", ran.log);
    assert!(!ran.log.contains("at the root"), "{}", ran.log);
}

#[test]
fn a_local_action_reads_the_github_context_and_writes_a_summary() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("ws/.github/actions/info/action.yml"),
        "runs:\n  using: composite\n  steps:\n    - shell: sh\n      run: |\n        echo \"repo=${{ github.repository }} pr=${{ github.event.pull_request.number }} ws=${{ github.workspace == env.GITHUB_WORKSPACE }} os=${{ runner.os }}\"\n        echo '## From the action' >> \"$GITHUB_STEP_SUMMARY\"\n",
    );
    let mut setup = Setup::new(vec![
        action("info", ActionSource::Local { path: ".github/actions/info".into() }, &[]),
        run_step("sum", "echo '| a | b |' >> \"$GITHUB_STEP_SUMMARY\"; echo \"tools in $RUNNER_TOOL_CACHE\""),
    ]);
    setup.env = vec![
        var("GITHUB_REPOSITORY", "acme/app"),
        EnvVar { name: "GITHUB_EVENT_PATH".into(), value: r#"{"pull_request": {"number": 7}}"#.into(), masked: false, file: true },
    ];
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    assert!(ran.log.contains("repo=acme/app pr=7 ws=true os=Linux"), "{}", ran.log);
    assert_eq!(ran.log.matches("Summary").count(), 2, "{}", ran.log);
    assert!(ran.log.contains("_summary[collapsed=true]"), "{}", ran.log);
    assert!(ran.log.contains("## From the action") && ran.log.contains("| a | b |"), "{}", ran.log);
    assert!(ran.log.contains("tools in ") && ran.log.contains("forgust-tool-cache"), "{}", ran.log);
}

/// As `dtolnay/rust-toolchain` does: the image's `PATH` stays behind the
/// directory added, for the action's own steps too.
#[test]
fn a_directory_an_action_adds_to_path_leaves_the_image_s() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("ws/a/action.yml"),
        r#"inputs:
  debug: { default: "${{ runner.debug == '1' }}" }
env: { TOKEN: a hint for its readers }
runs:
  using: composite
  steps:
    - { shell: sh, run: 'mkdir -p "$RUNNER_TEMP/mine"; echo "$RUNNER_TEMP/mine" >> "$GITHUB_PATH"' }
    - shell: sh
      run: |
        case "$PATH" in "$RUNNER_TEMP/mine:"?*) echo "added in front, debug=${{ inputs.debug }}";; esac
        test "${{ runner.tool_cache }}" = "$RUNNER_TOOL_CACHE" && ls / > /dev/null && echo tools found
"#,
    );
    let steps = vec![action("a", ActionSource::Local { path: "a".into() }, &[]), run_step("after", "ls / > /dev/null && echo and after")];
    let ran = run(dir.path(), steps, |_, _| None);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    for has in ["added in front, debug=false", "tools found", "and after"] {
        assert!(ran.log.contains(has), "{has}: {}", ran.log);
    }
}

#[test]
fn a_failed_step_of_an_action_skips_the_next_unless_they_ask() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("ws/a/action.yml"),
        r#"runs:
  using: composite
  steps:
    - id: soft
      shell: sh
      run: exit 2
      continue-on-error: true
    - shell: sh
      run: echo "soft was ${{ steps.soft.outcome }}/${{ steps.soft.conclusion }}"
    - id: hard
      shell: sh
      run: exit 3
    - shell: sh
      run: echo never-printed
    - if: failure()
      shell: sh
      run: echo cleanup-ran
"#,
    );
    let ran = run_with(dir.path(), Setup::new(vec![action("a", ActionSource::Local { path: "a".into() }, &[])]));
    assert_eq!(ran.ended("a"), Outcome::Failed);
    assert!(ran.log.contains("soft was failure/success"), "{}", ran.log);
    assert!(!ran.log.contains("never-printed"), "{}", ran.log);
    assert!(ran.log.contains("cleanup-ran"), "{}", ran.log);
    assert!(ran.log.contains("exited with code 3"), "{}", ran.log);
}

#[test]
fn what_an_action_cant_do_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let composite = |step: &str| format!("runs:\n  using: composite\n  steps:\n    - {step}\n");
    write(&dir.path().join("ws/docker/action.yml"), "runs: {using: docker, image: Dockerfile}\n");
    write(&dir.path().join("ws/needs/action.yml"), "inputs: {token: {required: true}}\nruns: {using: composite, steps: []}\n");
    write(&dir.path().join("ws/secret/action.yml"), &composite("{shell: sh, run: 'echo ${{ secrets.X }}'}"));
    write(&dir.path().join("ws/container/action.yml"), &composite("{uses: 'docker://alpine'}"));
    write(&dir.path().join("ws/shim/action.yml"), &composite("{uses: actions/checkout@v4}"));
    let ids = ["docker", "needs", "secret", "container", "shim"];
    let steps = ids
        .iter()
        .map(|id| {
            let mut s = action(id, ActionSource::Local { path: (*id).into() }, &[]);
            s.continue_on_error = true;
            s
        })
        .collect();
    let ran = run_with(dir.path(), Setup::new(steps));
    for id in ids {
        assert_eq!(ran.ended(id), Outcome::Failed, "{id}: {}", ran.log);
    }
    for said in [
        "Step `docker`: this runner can't run Docker actions",
        "input `token` is required",
        "`secrets` isn't available in an action",
        "Step `container`: `Run docker://alpine`: this runner can't run Docker actions",
        "`actions/checkout@v4` isn't supported inside an action yet",
    ] {
        assert!(ran.log.contains(said), "{said}: {}", ran.log);
    }
}

fn restore(id: &str) -> Step {
    use forgust_runner_protocol::job::{Cache, Paths};
    step(
        id,
        StepKind::RestoreCache(Cache {
            key: "deps-non_protected".into(),
            files: Paths { paths: vec!["deps".into()], exclude: vec![] },
            fallback_keys: vec!["de".into()],
        }),
    )
}

#[test]
fn a_restored_cache_says_whether_it_was_there() {
    let dir = tempfile::tempdir().unwrap();
    let mut setup = Setup::new(vec![
        restore("hit"),
        restore("miss"),
        run_step("after", "echo \"hit=${{ steps.hit.outputs.cache-hit }} miss=${{ steps.miss.outputs.cache-hit }}\"; cat deps/x"),
    ]);
    setup.caches.insert("hit".into(), Some(tar(&[("deps/x", "cached\n", false)])));
    // the runner names what it restored, without its scope
    setup.cache_keys.insert("hit".into(), "deps".into());
    setup.caches.insert("miss".into(), None);
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    assert!(ran.log.contains("hit=true miss=false"), "{}", ran.log);
    assert!(ran.log.contains("cached"), "{}", ran.log);
}

/// `actions/cache`'s save of what [`restore`] restores, under the condition
/// its planner gives it: not after a hit on the step `deps`'s own key.
fn save_after_hit(id: &str) -> Step {
    use forgust_runner_protocol::job::{Cache, Paths};
    Step {
        condition: Some("steps.deps.outputs.cache-hit != 'true'".into()),
        ..step(
            id,
            StepKind::SaveCache(Cache {
                key: "deps-non_protected".into(),
                files: Paths { paths: vec!["deps".into()], exclude: vec![] },
                fallback_keys: vec![],
            }),
        )
    }
}

/// `s`, whatever happened before it.
fn always(s: Step) -> Step {
    Step { condition: None, when: When::Always, ..s }
}

#[test]
fn a_cache_found_under_its_own_key_is_not_saved_again() {
    // (what the runner restored, None: a miss; whether the save packs)
    for (came, packs) in [(Some("deps"), false), (Some("deps-older"), true), (None, true)] {
        let dir = tempfile::tempdir().unwrap();
        let mut setup =
            Setup::new(vec![restore("deps"), run_step("build", "mkdir -p deps && echo new > deps/y"), save_after_hit("deps-save")]);
        match came {
            Some(key) => {
                setup.caches.insert("deps".into(), Some(tar(&[("deps/x", "old\n", false)])));
                setup.cache_keys.insert("deps".into(), key.into());
            }
            None => {
                setup.caches.insert("deps".into(), None);
            }
        }
        let ran = run_with(dir.path(), setup);
        assert!(matches!(ran.done(), FromAgent::Done { outcome: Outcome::Success, .. }), "{came:?}: {}", ran.log);
        let packed = ran.events.iter().any(|e| matches!(e, FromAgent::Packed { id, .. } if id == "deps-save"));
        assert_eq!(packed, packs, "{came:?}: {}", ran.log);
    }
}

/// A `cache:` is saved after the job unless it came under its own key and
/// the job left its files as they were.
#[test]
fn a_cache_left_as_it_came_is_not_packed_again() {
    // (the key that came, what the job does, whether the save packs)
    for (key, script, packs) in [
        ("deps", "cat deps/x", false),
        ("deps", "echo new > deps/x", true),
        ("deps", "echo more > deps/y", true),
        ("deps", "rm deps/x", true),
        // a fallback's: its own key has none yet
        ("deps-older", "cat deps/x", true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut setup = Setup::new(vec![restore("deps"), run_step("build", script), always(save_after_hit("deps-save"))]);
        // as a save packs it: the folder, then what's in it
        let mut cache = tar::Builder::new(Vec::new());
        let mut folder = tar::Header::new_gnu();
        folder.set_entry_type(tar::EntryType::Directory);
        folder.set_size(0);
        folder.set_mode(0o755);
        cache.append_data(&mut folder, "deps", std::io::empty()).unwrap();
        let mut file = tar::Header::new_gnu();
        file.set_size(4);
        file.set_mode(0o644);
        cache.append_data(&mut file, "deps/x", &b"old\n"[..]).unwrap();
        setup.caches.insert("deps".into(), Some(cache.into_inner().unwrap()));
        setup.cache_keys.insert("deps".into(), key.into());
        let ran = run_with(dir.path(), setup);
        assert!(matches!(ran.done(), FromAgent::Done { outcome: Outcome::Success, .. }), "{}", ran.log);
        assert_eq!(ran.ended("deps-save"), Outcome::Success);
        let packed = ran.events.iter().any(|e| matches!(e, FromAgent::Packed { id, .. } if id == "deps-save"));
        assert_eq!(packed, packs, "{key}, `{script}`: {}", ran.log);
        // the runner hears of it: its copy may still have to reach the server
        let told = ran.events.iter().any(|e| matches!(e, FromAgent::Unchanged { id } if id == "deps-save"));
        assert_eq!(told, !packs, "{key}, `{script}`: {}", ran.log);
        assert_eq!(ran.log.contains("nothing to save"), !packs, "{}", ran.log);
    }
}

/// A changed cache is packed once the job's result is out, artifacts
/// uploaded: neither waits for it. One saved in the middle of the job is
/// packed there.
#[test]
fn a_cache_is_saved_after_the_jobs_result() {
    use forgust_runner_protocol::job::{Artifacts, Paths};
    let upload = StepKind::UploadArtifacts(Artifacts {
        archive: Some(Paths { paths: vec!["deps".into()], exclude: vec![] }),
        reports: vec![],
        expire_in: None,
    });
    for (script, ended) in [("mkdir deps && echo new > deps/x", Outcome::Success), ("mkdir deps; exit 3", Outcome::Failed)] {
        let dir = tempfile::tempdir().unwrap();
        let steps = vec![
            always(save_after_hit("early")),
            run_step("build", script),
            always(save_after_hit("late")),
            always(step("upload", upload.clone())),
        ];
        let ran = run_with(dir.path(), Setup::new(steps));
        assert_eq!(ran.ended("late"), Outcome::Success, "{}", ran.log);
        assert!(ran.log.contains("Saving cache deps-non_protected after the job's result"), "{}", ran.log);
        let at = |what: &str, found: &dyn Fn(&FromAgent) -> bool| {
            ran.events.iter().position(found).unwrap_or_else(|| panic!("{what}: {:?}", ran.events))
        };
        let packed = |step: &'static str| at(step, &move |e| matches!(e, FromAgent::Packed { id, .. } if id == step));
        let done = at("done", &|e| matches!(e, FromAgent::Done { outcome, saves, .. } if *outcome == ended && *saves == ["late"]));
        assert!(packed("early") < done && packed("upload") < done && done < packed("late"), "{:?}", ran.events);
        assert_eq!(ran.events.last(), Some(&FromAgent::Saved));
    }
}

/// A canceled job saves its `when: always` caches all the same.
#[test]
fn a_canceled_job_still_saves_its_caches() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("ws/deps/x"), "new\n");
    // ended by the cancel alone
    let steps = vec![run_step("build", "sleep 60"), always(save_after_hit("late"))];
    let ran = run_with(dir.path(), Setup { gone: true, ..Setup::new(steps) });
    assert!(matches!(ran.done(), FromAgent::Done { outcome: Outcome::Canceled, saves, .. } if *saves == ["late"]), "{:?}", ran.events);
    assert!(ran.events.iter().any(|e| matches!(e, FromAgent::Packed { id, files: 1, .. } if id == "late")), "{:?}", ran.events);
}

#[test]
fn a_cache_restored_from_a_fallback_is_no_hit() {
    let dir = tempfile::tempdir().unwrap();
    let mut setup = Setup::new(vec![
        restore("exact"),
        restore("fallback"),
        restore("miss"),
        run_step(
            "after",
            "echo \"exact=${{ steps.exact.outputs.cache-hit }}/${{ steps.exact.outputs.cache-matched-key }} \
             fallback=${{ steps.fallback.outputs.cache-hit }}/${{ steps.fallback.outputs.cache-matched-key }} \
             miss=${{ steps.miss.outputs.cache-hit }}/${{ steps.miss.outputs.cache-matched-key }}\"",
        ),
    ]);
    setup.caches.insert("exact".into(), Some(tar(&[("deps/x", "1\n", false)])));
    setup.cache_keys.insert("exact".into(), "deps".into());
    setup.caches.insert("fallback".into(), Some(tar(&[("deps/y", "2\n", false)])));
    setup.cache_keys.insert("fallback".into(), "deps-older".into());
    setup.caches.insert("miss".into(), None);
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    assert!(ran.log.contains("exact=true/deps fallback=false/deps-older miss=false/"), "{}", ran.log);
}

#[test]
fn a_fetch_takes_no_longer_than_its_step_and_what_comes_late_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let slow = tar(&[("func.yml", "spec: {}\n---\nrun:\n  - name: s\n    script: echo slow-ran\n", false), ("stray", "x", false)]);
    let mut fetching =
        action("slow", ActionSource::Oci { reference: "r.example/f/slow:1".into(), digest: "sha256:51".into(), file: None }, &[]);
    fetching.timeout_secs = Some(1);
    fetching.continue_on_error = true;
    let mut setup = Setup::new(vec![fetching, restore("cache"), run_step("after", "cat deps/x; ls")]);
    setup.fetch = Box::new(move |_, _, _| Reply::Late(Duration::from_secs(3), slow.clone(), "sha256:51".into()));
    setup.caches.insert("cache".into(), Some(tar(&[("deps/x", "from-the-cache\n", false)])));
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.ended("slow"), Outcome::Failed, "{}", ran.log);
    assert!(ran.log.contains("Step `slow` timed out"), "{}", ran.log);
    assert!(!ran.log.contains("slow-ran"), "{}", ran.log);
    // the late function's files went nowhere; the cache came whole
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    assert!(ran.log.contains("from-the-cache"), "{}", ran.log);
    assert!(!dir.path().join("ws/stray").exists() && !dir.path().join("ws/func.yml").exists());
}

#[test]
fn a_cancel_during_a_fetch_leaves_nothing_for_a_later_transfer() {
    let dir = tempfile::tempdir().unwrap();
    let late = tar(&[("func.yml", "spec: {}\n---\nrun:\n  - name: s\n    script: echo late-ran\n", false), ("stray", "x", false)]);
    let mut always = restore("cache");
    always.when = When::Always;
    let mut setup = Setup::new(vec![
        action("f", ActionSource::Oci { reference: "r.example/f/late:1".into(), digest: "sha256:1a".into(), file: None }, &[]),
        always,
    ]);
    setup.fetch = Box::new(move |_, _, _| Reply::CancelThenLate(Duration::from_secs(1), late.clone(), "sha256:1a".into()));
    setup.caches.insert("cache".into(), Some(tar(&[("deps/x", "from-the-cache\n", false)])));
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.done(), &FromAgent::canceled(), "{}", ran.log);
    assert_eq!(ran.ended("f"), Outcome::Canceled);
    assert_eq!(ran.ended("cache"), Outcome::Success, "{}", ran.log);
    assert_eq!(std::fs::read_to_string(dir.path().join("ws/deps/x")).unwrap(), "from-the-cache\n");
    assert!(!dir.path().join("ws/stray").exists() && !ran.log.contains("late-ran"), "{}", ran.log);
}

/// A Node folder as the runner's (`<build>/bin/node`) around
/// this machine's `node`, or `FORGUST_TEST_NODE`: None without one.
fn node_dir(dir: &Path) -> Option<std::path::PathBuf> {
    let node = std::env::var_os("FORGUST_TEST_NODE")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("node")).find(|p| p.is_file()))?;
    let d = dir.join("node");
    // whichever C library this machine has: the agent picks by its loader
    for build in ["glibc", "musl"] {
        std::fs::create_dir_all(d.join(build).join("bin")).unwrap();
        std::os::unix::fs::symlink(&node, d.join(build).join("bin/node")).unwrap();
    }
    Some(d)
}

const GREET_JS: &str = r#"
inputs:
  who: { required: true }
  greeting: { default: "hello from ${{ github.action }}" }
runs: { using: node20, main: dist/index.js }
"#;

const GREET_JS_MAIN: &str = r#"
const fs = require('fs');
console.log(`${process.env.INPUT_GREETING} to ${process.env.INPUT_WHO} in ${process.cwd()}`);
fs.appendFileSync(process.env.GITHUB_OUTPUT, `said=hi ${process.env.INPUT_WHO}\n`);
fs.appendFileSync(process.env.GITHUB_ENV, 'FROM_JS=set by js\n');
console.log('::add-mask::s3cr3t-value');
console.log('the secret is s3cr3t-value');
if (process.env.INPUT_EXTRA) console.log(`extra ${process.env.INPUT_EXTRA}`);
if (process.env.INPUT_WHO === 'nobody') process.exit(3);
"#;

#[test]
fn a_javascript_action_runs_on_the_runner_s_node() {
    let dir = tempfile::tempdir().unwrap();
    let Some(node) = node_dir(dir.path()) else {
        eprintln!("skipped: no `node` here (or FORGUST_TEST_NODE)");
        return;
    };
    write(&dir.path().join("ws/js/action.yml"), GREET_JS);
    write(&dir.path().join("ws/js/dist/index.js"), GREET_JS_MAIN);
    write(&dir.path().join("ws/new/action.yml"), "runs: {using: node99, main: i.js}");
    let mut fails = action("fails", ActionSource::Local { path: "js".into() }, &[("who", "nobody")]);
    fails.continue_on_error = true;
    let mut too_new = action("too_new", ActionSource::Local { path: "new".into() }, &[]);
    too_new.continue_on_error = true;
    let mut setup = Setup::new(vec![
        action("greet", ActionSource::Local { path: "js".into() }, &[("who", "${{ env.WHO || 'world' }}"), ("extra", "given")]),
        run_step("after", "echo \"got ${{ steps.greet.outputs.said }} and $FROM_JS\""),
        fails,
        too_new,
    ]);
    setup.node = Some(node);
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.ended("greet"), Outcome::Success, "{}", ran.log);
    let ws = dir.path().join("ws").canonicalize().unwrap();
    assert!(ran.log.contains(&format!("hello from greet to world in {}", ws.display())), "{}", ran.log);
    assert!(ran.log.contains("got hi world and set by js"), "{}", ran.log);
    // an input it doesn't declare: a warning, and it gets it, as on GitHub
    assert!(ran.log.contains("Unexpected input `extra`") && ran.log.contains("extra given"), "{}", ran.log);
    assert!(!ran.log.contains("s3cr3t-value"), "masked: {}", ran.log);
    assert_eq!(ran.ended("fails"), Outcome::Failed, "{}", ran.log);
    assert_eq!(ran.ended("too_new"), Outcome::Failed, "{}", ran.log);
    assert!(ran.log.contains("written for Node 99: this runner runs JavaScript actions on Node 24"), "{}", ran.log);
}

#[test]
fn a_runner_without_node_says_so() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("ws/js/action.yml"), GREET_JS);
    let mut a = action("greet", ActionSource::Local { path: "js".into() }, &[("who", "x")]);
    a.continue_on_error = true;
    let ran = run_with(dir.path(), Setup::new(vec![a]));
    assert_eq!(ran.ended("greet"), Outcome::Failed, "{}", ran.log);
    assert!(ran.log.contains("this runner has no Node for JavaScript actions"), "{}", ran.log);
}

const SETUP_JS: &str = r#"
inputs: { tool: { required: true }, fail-post: { default: "no" } }
runs: { using: node24, main: main.js, pre: pre.js, post: post.js }
"#;

const SETUP_PRE: &str = r#"
const fs = require('fs');
console.log(`pre of ${process.env.INPUT_TOOL}`);
fs.appendFileSync(process.env.GITHUB_STATE, `from_pre=p-${process.env.INPUT_TOOL}\n`);
"#;

const SETUP_MAIN: &str = r#"
const fs = require('fs');
console.log(`main of ${process.env.INPUT_TOOL} sees ${process.env.STATE_from_pre}`);
fs.appendFileSync(process.env.GITHUB_STATE, `from_main=m-${process.env.INPUT_TOOL}\n`);
fs.appendFileSync(process.env.GITHUB_ENV, `EXPORTED_${process.env.INPUT_TOOL}=e-${process.env.INPUT_TOOL}\n`);
"#;

const SETUP_POST: &str = r#"
const tool = process.env.INPUT_TOOL;
console.log(`post of ${tool} sees ${process.env.STATE_from_pre} and ${process.env.STATE_from_main} and ${process.env['EXPORTED_' + tool]}`);
if (process.env['INPUT_FAIL-POST'] === 'yes') process.exit(4);
"#;

/// A Node-ready setup of a JavaScript action from git, `acme/setup@v1`, whose
/// phases print what they see.
fn setup_js(dir: &Path, steps: Vec<Step>) -> Option<Setup<'static>> {
    let node = node_dir(dir)?;
    let repo = tar(&[
        ("action.yml", SETUP_JS, false),
        ("pre.js", SETUP_PRE, false),
        ("main.js", SETUP_MAIN, false),
        ("post.js", SETUP_POST, false),
    ]);
    let mut setup = Setup::new(steps);
    setup.node = Some(node);
    setup.fetch = Box::new(move |r, _, _| if r == "acme/setup@v1" { Reply::Now(repo.clone(), SHA.into()) } else { Reply::Nothing });
    Some(setup)
}

#[test]
fn a_javascript_action_s_pre_and_post_run_around_the_job_s_steps() {
    let dir = tempfile::tempdir().unwrap();
    let named = |id: &str, name: &str| {
        let mut s = action(id, git("acme/setup@v1", None), &[("tool", id)]);
        s.name = name.into();
        s
    };
    let steps =
        vec![run_step("first", "echo first step"), named("x", "Set up x"), named("y", "Set up y"), run_step("last", "echo last step")];
    let Some(setup) = setup_js(dir.path(), steps) else {
        eprintln!("skipped: no `node` here (or FORGUST_TEST_NODE)");
        return;
    };
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    let at = |s: &str| ran.log.find(s).unwrap_or_else(|| panic!("`{s}` isn't in:\n{}", ran.log));
    // the pres before the first step, in step order; the posts after the last, the last first
    let order = [
        at("pre of x"),
        at("pre of y"),
        at("first step"),
        at("main of x sees p-x"),
        at("main of y sees p-y"),
        at("last step"),
        // what `main` exported: posts run with the job's environment as it is then
        at("post of y sees p-y and m-y and e-y"),
        at("post of x sees p-x and m-x and e-x"),
    ];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}\n{}", ran.log);
    // their log sections are named after their steps
    assert!(ran.log.contains("Pre Set up x") && ran.log.contains("Post Set up y"), "{}", ran.log);
}

#[test]
fn a_failing_post_fails_the_job_and_pre_if_can_skip_a_pre() {
    let dir = tempfile::tempdir().unwrap();
    let steps = vec![action("x", git("acme/setup@v1", None), &[("tool", "x"), ("fail-post", "yes")])];
    let Some(mut setup) = setup_js(dir.path(), steps) else {
        eprintln!("skipped: no `node` here (or FORGUST_TEST_NODE)");
        return;
    };
    let repo = tar(&[
        (
            "action.yml",
            "inputs: { tool: {}, fail-post: {} }\nruns: { using: node24, main: main.js, pre: pre.js, pre-if: \"runner.os == 'Windows'\", post: post.js }\n",
            false,
        ),
        ("pre.js", SETUP_PRE, false),
        ("main.js", SETUP_MAIN, false),
        ("post.js", SETUP_POST, false),
    ]);
    setup.fetch = Box::new(move |r, _, _| if r == "acme/setup@v1" { Reply::Now(repo.clone(), SHA.into()) } else { Reply::Nothing });
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.ended("x"), Outcome::Success, "{}", ran.log);
    assert!(!ran.log.contains("pre of x"), "pre-if was false:\n{}", ran.log);
    assert!(ran.log.contains("main of x sees undefined"), "{}", ran.log);
    assert!(ran.log.contains("`Post x` exited with code 4"), "{}", ran.log);
    assert!(matches!(ran.done(), FromAgent::Done { outcome: Outcome::Failed, .. }), "{}", ran.log);
}

#[test]
fn a_failing_post_of_a_step_that_continues_on_error_doesnt_fail_the_job() {
    let dir = tempfile::tempdir().unwrap();
    let mut step = action("x", git("acme/setup@v1", None), &[("tool", "x"), ("fail-post", "yes")]);
    step.continue_on_error = true;
    let Some(setup) = setup_js(dir.path(), vec![step]) else {
        eprintln!("skipped: no `node` here (or FORGUST_TEST_NODE)");
        return;
    };
    let ran = run_with(dir.path(), setup);
    assert!(ran.log.contains("`Post x` exited with code 4"), "{}", ran.log);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
}

/// An action from git whose `main` and `post` sleep (`with: main-ms`), then say so.
fn sleepy_action() -> Vec<u8> {
    let sleep = |what: &str, ms: &str| {
        format!("Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, {ms});\nconsole.log('{what} done');\n")
    };
    tar(&[
        ("action.yml", "inputs: { main-ms: {} }\nruns: { using: node24, main: main.js, post: post.js }\n", false),
        ("main.js", &sleep("main", "Number(process.env['INPUT_MAIN-MS'])"), false),
        ("post.js", &sleep("post", "1000"), false),
    ])
}

#[test]
fn a_post_gets_its_step_s_whole_timeout_again() {
    let dir = tempfile::tempdir().unwrap();
    // `main` takes most of the step's 3 s: `post` gets 3 s of its own
    let mut s = action("x", git("acme/setup@v1", None), &[("main-ms", "2500")]);
    s.timeout_secs = Some(3);
    let Some(mut setup) = setup_js(dir.path(), vec![s]) else {
        eprintln!("skipped: no `node` here (or FORGUST_TEST_NODE)");
        return;
    };
    let repo = sleepy_action();
    setup.fetch = Box::new(move |r, _, _| if r == "acme/setup@v1" { Reply::Now(repo.clone(), SHA.into()) } else { Reply::Nothing });
    let ran = run_with(dir.path(), setup);
    assert!(ran.log.contains("main done") && ran.log.contains("post done"), "{}", ran.log);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
}

#[test]
fn a_failing_post_doesnt_keep_the_artifacts_from_being_uploaded() {
    use forgust_runner_protocol::job::{Artifacts, Paths};
    let dir = tempfile::tempdir().unwrap();
    let upload = step(
        "artifacts-upload",
        StepKind::UploadArtifacts(Artifacts {
            archive: Some(Paths { paths: vec!["out".into()], exclude: vec![] }),
            reports: vec![],
            expire_in: None,
        }),
    );
    let steps = vec![
        action("x", git("acme/setup@v1", None), &[("tool", "x"), ("fail-post", "yes")]),
        run_step("report", "mkdir -p out && echo passed > out/report"),
        upload,
    ];
    let Some(setup) = setup_js(dir.path(), steps) else {
        eprintln!("skipped: no `node` here (or FORGUST_TEST_NODE)");
        return;
    };
    let ran = run_with(dir.path(), setup);
    // as on GitHub, where the upload is a step done before any post
    let uploaded = ran.events.iter().any(|e| matches!(e, FromAgent::Packed { id, .. } if id == "artifacts-upload"));
    assert!(uploaded, "{}", ran.log);
    assert!(ran.log.contains("`Post x` exited with code 4"), "{}", ran.log);
    assert!(matches!(ran.done(), FromAgent::Done { outcome: Outcome::Failed, .. }), "the job still fails: {}", ran.log);
}

/// A Docker action's environment, as its container got it.
fn container_var<'r>(run: &'r ContainerRun, name: &str) -> Option<&'r str> {
    run.env.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// What the agent asked the runner to run.
fn container_runs(ran: &Ran) -> Vec<&ContainerRun> {
    ran.events
        .iter()
        .filter_map(|e| match e {
            FromAgent::Container(run) => Some(&**run),
            _ => None,
        })
        .collect()
}

/// `path` as the container names it, in the job's `/github` folder `github`.
fn in_github(github: &Path, path: &str) -> std::path::PathBuf {
    github.join(path.strip_prefix("/github/").unwrap_or_else(|| panic!("{path} isn't in /github")))
}

#[test]
fn a_docker_step_runs_beside_the_job_with_githubs_paths() {
    let dir = tempfile::tempdir().unwrap();
    let docker = |id: &str, with: &[(&str, &str)]| {
        action(id, ActionSource::Docker { reference: "docker://alpine:3".into(), digest: "sha256:ab".into() }, with)
    };
    let mut setup = Setup::new(vec![
        docker("greet", &[("args", r#"-c "echo hi" ${{ env.GITHUB_SHA }}"#), ("entrypoint", "sh"), ("who", "world")]),
        run_step("after", r#"echo "got ${{ steps.greet.outputs.said }} $FROM_ACTION""#),
        {
            let mut s = docker("fails", &[]);
            s.continue_on_error = true;
            s
        },
    ]);
    setup.env = vec![
        var("GITHUB_SHA", "abc123"),
        EnvVar { name: "GITHUB_EVENT_PATH".into(), value: r#"{"ref":"refs/heads/main"}"#.into(), masked: false, file: true },
        EnvVar { name: "KUBECONFIG".into(), value: "hush-hush".into(), masked: true, file: true },
    ];
    let mut n = 0;
    setup.containers = Some(Box::new(move |run, github| {
        n += 1;
        if n == 2 {
            return Container::Ends(b"it broke\n".to_vec(), Some(3));
        }
        // the container writes its step files where it sees them
        let output = in_github(github, container_var(run, "GITHUB_OUTPUT").unwrap());
        let env = in_github(github, container_var(run, "GITHUB_ENV").unwrap());
        std::fs::write(output, "said=hello\n").unwrap();
        std::fs::write(env, "FROM_ACTION=set\n").unwrap();
        let event = in_github(github, container_var(run, "GITHUB_EVENT_PATH").unwrap());
        let kube = in_github(github, container_var(run, "KUBECONFIG").unwrap());
        let printed = format!(
            "event {}\nkube {}\n::add-mask::pssst\nsaying pssst\n",
            std::fs::read_to_string(event).unwrap(),
            std::fs::read_to_string(kube).unwrap()
        );
        Container::Ends(printed.into_bytes(), Some(0))
    }));
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.ended("greet"), Outcome::Success, "{}", ran.log);
    assert_eq!(ran.ended("fails"), Outcome::Failed, "{}", ran.log);
    let runs = container_runs(&ran);
    let run = runs[0];
    assert_eq!(run.image, ContainerImage::Pull { image: "alpine:3".into(), digest: Some("sha256:ab".into()) });
    assert_eq!((run.entrypoint.as_deref(), run.args.as_slice()), (Some("sh"), ["-c", "echo hi", "abc123"].map(String::from).as_slice()));
    // GitHub's layout, and nothing of the job's image
    assert_eq!(container_var(run, "INPUT_WHO"), Some("world"));
    assert_eq!(container_var(run, "INPUT_ARGS"), None);
    assert_eq!(container_var(run, "GITHUB_WORKSPACE"), Some("/github/workspace"));
    assert_eq!(container_var(run, "FORGUST_WORKSPACE"), Some("/github/workspace"));
    assert_eq!(container_var(run, "HOME"), Some("/github/home"));
    assert_eq!(container_var(run, "RUNNER_TEMP"), Some("/github/runner_temp"));
    assert_eq!(container_var(run, "GITHUB_EVENT_PATH"), Some("/github/workflow/event.json"));
    assert_eq!(container_var(run, "KUBECONFIG"), Some("/github/variables/KUBECONFIG"));
    assert!(container_var(run, "GITHUB_OUTPUT").unwrap().starts_with("/github/file_commands/"), "{:?}", run.env);
    assert_eq!(container_var(run, "PATH"), None);
    assert_eq!(run.env.iter().filter(|(k, _)| k == "HOME").count(), 1);
    // its output is the step's: masked, commands read
    assert!(ran.log.contains(r#"event {"ref":"refs/heads/main"}"#), "{}", ran.log);
    assert!(ran.log.contains("kube [MASKED]") && ran.log.contains("saying [MASKED]"), "{}", ran.log);
    assert!(!ran.log.contains("hush-hush") && !ran.log.contains("pssst"), "{}", ran.log);
    // and what it wrote goes on
    assert!(ran.log.contains("got hello set"), "{}", ran.log);
    assert!(ran.log.contains("it broke") && ran.log.contains("Step `fails` exited with code 3"), "{}", ran.log);
    let home = std::fs::metadata(dir.path().join("github/home")).unwrap();
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&home.permissions()) & 0o777, 0o777);
}

#[test]
fn a_docker_step_is_stopped_at_its_timeout_and_needs_a_runner_that_runs_it() {
    let dir = tempfile::tempdir().unwrap();
    let docker = |id: &str| {
        let mut s = action(id, ActionSource::Docker { reference: "docker://alpine:3".into(), digest: "sha256:ab".into() }, &[]);
        s.timeout_secs = Some(1);
        s.continue_on_error = true;
        s
    };
    let mut setup = Setup::new(vec![docker("slow"), docker("broken")]);
    let mut first = true;
    setup.containers =
        Some(Box::new(
            move |_, _| {
                if std::mem::take(&mut first) { Container::Hangs(b"working\n".to_vec()) } else { Container::Ends(vec![], None) }
            },
        ));
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.ended("slow"), Outcome::Failed, "{}", ran.log);
    assert!(ran.events.iter().any(|e| matches!(e, FromAgent::StopContainer { .. })), "{:?}", ran.events);
    assert!(ran.log.contains("working") && ran.log.contains("Step `slow` timed out"), "{}", ran.log);
    assert_eq!(ran.ended("broken"), Outcome::Failed, "{}", ran.log);
    assert!(ran.log.contains("Step `broken`: its container couldn't run"), "{}", ran.log);

    // a runner whose executor can't
    let dir = tempfile::tempdir().unwrap();
    let ran = run_with(dir.path(), Setup::new(vec![docker("none")]));
    assert_eq!(ran.ended("none"), Outcome::Failed, "{}", ran.log);
    assert!(ran.log.contains("this runner can't run Docker actions"), "{}", ran.log);
    assert!(container_runs(&ran).is_empty());
}

#[test]
fn a_docker_steps_end_is_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let docker = |id: &str| action(id, ActionSource::Docker { reference: "docker://alpine:3".into(), digest: "sha256:ab".into() }, &[]);
    let mut always = docker("cleanup");
    always.when = When::Always;
    let mut setup = Setup::new(vec![docker("canceled"), always]);
    let mut n = 0;
    setup.containers = Some(Box::new(move |_, _| {
        n += 1;
        if n == 1 { Container::Canceled(b"working\n".to_vec(), Some(143)) } else { Container::AfterAnother(b"cleaned\n".to_vec(), Some(0)) }
    }));
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.ended("canceled"), Outcome::Canceled, "{}", ran.log);
    // run after the cancel: its own exit code counts, not the job's state or another container's end
    assert_eq!(ran.ended("cleanup"), Outcome::Success, "{}", ran.log);
    assert!(ran.log.contains("cleaned") && !ran.log.contains("stale output"), "{}", ran.log);
}

#[test]
fn docker_actions_run_their_image_or_have_it_built() {
    let dir = tempfile::tempdir().unwrap();
    // a local action: built from the checkout
    let docker = r#"
inputs:
  who: { default: nobody }
runs:
  using: docker
  image: build/Dockerfile
  entrypoint: /greet
  args: ["${{ inputs.who }}", "--loud"]
  env: { MODE: "${{ inputs.who }}-x" }
"#;
    write(&dir.path().join("ws/.github/greet/action.yml"), docker);
    // a repository's: built from the runner's copy, at its commit; and one pulled
    let repo = tar(&[
        ("tools/lint/action.yml", "runs: {using: docker, image: ./Dockerfile}\n", false),
        ("pulled/action.yml", "runs: {using: docker, image: 'docker://alpine:3'}\n", false),
    ]);
    // a composite action's `uses: docker://`
    let composite = r#"
outputs:
  said: { value: "${{ steps.d.outputs.said }}" }
runs:
  using: composite
  steps:
    - id: d
      uses: docker://busybox:1
      with: { args: "echo hi", who: inner }
    - { shell: sh, run: echo "composite sees $FROM_INNER" }
"#;
    write(&dir.path().join("ws/wrap/action.yml"), composite);
    let mut setup = Setup::new(vec![
        action("local", ActionSource::Local { path: ".github/greet".into() }, &[("who", "world"), ("extra", "1")]),
        action("lint", git("acme/tools/tools/lint@v1", Some("tools/lint")), &[]),
        action("pulled", git("acme/tools/pulled@v1", Some("pulled")), &[]),
        action("wrap", ActionSource::Local { path: "wrap".into() }, &[]),
        run_step("after", r#"echo "after ${{ steps.local.outputs.greeting }} ${{ steps.wrap.outputs.said }} $FROM_INNER""#),
    ]);
    setup.fetch = Box::new(|_, _, _| Reply::Now(repo.clone(), SHA.into()));
    setup.containers = Some(Box::new(|run, github| {
        let output = in_github(github, container_var(run, "GITHUB_OUTPUT").unwrap());
        match &run.image {
            ContainerImage::BuildLocal { .. } => std::fs::write(output, "greeting=hello\n").unwrap(),
            ContainerImage::Pull { .. } => {
                std::fs::write(output, "said=from-inner\n").unwrap();
                std::fs::write(in_github(github, container_var(run, "GITHUB_ENV").unwrap()), "FROM_INNER=yes\n").unwrap();
            }
            _ => {}
        }
        Container::Ends(vec![], Some(0))
    }));
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.done(), &FromAgent::success(), "{}", ran.log);
    let runs = container_runs(&ran);
    assert_eq!(runs[0].image, ContainerImage::BuildLocal { dockerfile: ".github/greet/build/Dockerfile".into() });
    assert_eq!(
        (runs[0].entrypoint.as_deref(), runs[0].args.as_slice()),
        (Some("/greet"), ["world", "--loud"].map(String::from).as_slice())
    );
    assert_eq!(container_var(runs[0], "MODE"), Some("world-x"));
    assert_eq!(container_var(runs[0], "INPUT_WHO"), Some("world"));
    // undeclared, as on GitHub
    assert_eq!(container_var(runs[0], "INPUT_EXTRA"), Some("1"));
    assert_eq!(container_var(runs[0], "GITHUB_ACTION_PATH"), None);
    assert_eq!(runs[1].image, ContainerImage::Build { commit: SHA.into(), dockerfile: "tools/lint/Dockerfile".into() });
    assert_eq!(runs[2].image, ContainerImage::Image { image: "alpine:3".into() });
    assert_eq!(runs[3].image, ContainerImage::Pull { image: "busybox:1".into(), digest: None });
    assert_eq!(
        (runs[3].args.as_slice(), container_var(runs[3], "INPUT_WHO")),
        (["echo", "hi"].map(String::from).as_slice(), Some("inner"))
    );
    assert!(ran.log.contains("composite sees yes"), "{}", ran.log);
    assert!(ran.log.contains("after hello from-inner yes"), "{}", ran.log);
}

#[test]
fn a_docker_action_in_an_image_cant_be_built() {
    let dir = tempfile::tempdir().unwrap();
    let image = tar(&[("action.yml", "runs: {using: docker, image: Dockerfile}\n", false)]);
    let mut setup = Setup::new(vec![action(
        "img",
        ActionSource::Oci { reference: "registry.example.com/a:1".into(), digest: format!("sha256:{}", "a".repeat(64)), file: None },
        &[],
    )]);
    setup.fetch = Box::new(|_, _, _| Reply::Now(image.clone(), format!("sha256:{}", "a".repeat(64))));
    setup.containers = Some(Box::new(|_, _| Container::Ends(vec![], Some(0))));
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.ended("img"), Outcome::Failed, "{}", ran.log);
    assert!(ran.log.contains("a Docker action from an OCI image can't build its Dockerfile"), "{}", ran.log);
    assert!(container_runs(&ran).is_empty());
}

#[test]
fn a_docker_actions_pre_and_post_run_around_the_jobs_steps() {
    let dir = tempfile::tempdir().unwrap();
    let phased = r#"
inputs: { who: { default: x } }
runs:
  using: docker
  image: 'docker://alpine:3'
  pre-entrypoint: /pre
  entrypoint: /main
  post-entrypoint: /post
  args: ["${{ inputs.who }}"]
"#;
    let skipped = "runs: {using: docker, image: 'docker://alpine:3', pre-entrypoint: /pre, pre-if: 'false', post-entrypoint: /fails}\n";
    let repo = tar(&[("g/action.yml", phased, false), ("s/action.yml", skipped, false)]);
    let mut setup = Setup::new(vec![
        run_step("first", "echo first step"),
        action("g", git("acme/g@v1", Some("g")), &[("who", "world")]),
        action("s", git("acme/s@v1", Some("s")), &[]),
        run_step("last", "echo last step"),
    ]);
    setup.fetch = Box::new(|_, _, _| Reply::Now(repo.clone(), SHA.into()));
    setup.containers = Some(Box::new(|run, github| {
        let state = in_github(github, container_var(run, "GITHUB_STATE").unwrap());
        let seen = format!("{:?}: {:?} {:?}\n", run.entrypoint, run.args, container_var(run, "STATE_PHASE"));
        let code = match run.entrypoint.as_deref() {
            Some("/pre") => {
                std::fs::write(state, "PHASE=pre\n").unwrap();
                0
            }
            Some("/main") => {
                std::fs::write(state, "PHASE=main\n").unwrap();
                0
            }
            Some("/fails") => 5,
            _ => 0,
        };
        Container::Ends(seen.into_bytes(), Some(code))
    }));
    let ran = run_with(dir.path(), setup);
    // the skipped action's `post` failed the job, once its steps all ran
    assert!(matches!(ran.done(), FromAgent::Done { outcome: Outcome::Failed, exit_code: Some(5), .. }), "{}", ran.log);
    assert_eq!(ran.ended("last"), Outcome::Success, "{}", ran.log);
    let order: Vec<Option<&str>> = container_runs(&ran).iter().map(|r| r.entrypoint.as_deref()).collect();
    assert_eq!(order, [Some("/pre"), Some("/main"), None, Some("/fails"), Some("/post")], "{}", ran.log);
    let at = |s: &str| ran.log.find(s).unwrap_or_else(|| panic!("{s}: {}", ran.log));
    assert!(at("Pre g") < at("first step") && at("last step") < at("Post g"), "{}", ran.log);
    // the phases pass on their state, with the same args
    assert!(ran.log.contains(r#"Some("/pre"): ["world"] None"#), "{}", ran.log);
    assert!(ran.log.contains(r#"Some("/main"): ["world"] Some("pre")"#), "{}", ran.log);
    assert!(ran.log.contains(r#"Some("/post"): ["world"] Some("main")"#), "{}", ran.log);
    assert!(ran.log.contains("Step `Post s` exited with code 5") || ran.log.contains("`Post s` exited with code 5"), "{}", ran.log);
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A repository with `README` and a submodule `sub`; its URL and commit.
fn origin_with_submodule(dir: &Path) -> (String, String) {
    let (inner, origin) = (dir.join("inner"), dir.join("origin"));
    for (repo, file) in [(&inner, "inner-file"), (&origin, "README")] {
        std::fs::create_dir_all(repo).unwrap();
        run_git(repo, &["init", "-q", "-b", "main"]);
        write(&repo.join(file), "x\n");
        run_git(repo, &["add", "."]);
        run_git(repo, &["commit", "-q", "-m", "first"]);
    }
    run_git(&origin, &["submodule", "add", "-q", &format!("file://{}", inner.display()), "sub"]);
    run_git(&origin, &["commit", "-q", "-m", "sub"]);
    (format!("file://{}", origin.display()), run_git(&origin, &["rev-parse", "HEAD"]))
}

fn checkout_step(url: String, sha: String) -> Step {
    let c =
        Checkout { url, sha, git_ref: "refs/heads/main".into(), depth: None, lfs: false, base: None, submodules: Some(Submodules::Normal) };
    step("co", StepKind::Checkout(c))
}

/// An image without git: the runner's git image does the checkout, with the
/// same commands, in the workspace.
#[test]
fn a_checkout_without_git_runs_in_the_runners_git_image() {
    let dir = tempfile::tempdir().unwrap();
    let (url, sha) = origin_with_submodule(dir.path());
    let no_git = dir.path().join("empty-path");
    std::fs::create_dir_all(&no_git).unwrap();
    let mut setup = Setup::new(vec![checkout_step(url, sha.clone())]);
    setup.env.push(EnvVar { name: "PATH".into(), value: no_git.display().to_string(), masked: false, file: false });
    let ws = dir.path().join("ws");
    setup.containers = Some(Box::new(move |run, _| {
        assert_eq!(run.image, ContainerImage::Git);
        let out = Command::new("sh")
            .args(["-c", &run.args[1]])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .envs(run.env.iter().cloned())
            .env("GIT_CONFIG_COUNT", "3")
            .env("GIT_CONFIG_KEY_2", "protocol.file.allow")
            .env("GIT_CONFIG_VALUE_2", "always")
            .current_dir(&ws)
            .output()
            .unwrap();
        let mut printed = out.stdout;
        printed.extend(out.stderr);
        Container::Ends(printed, out.status.code())
    }));
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.ended("co"), Outcome::Success, "{}", ran.log);
    assert!(ran.log.contains("checking out in the runner's git image"), "{}", ran.log);
    let ws = dir.path().join("ws");
    assert!(ws.join("README").exists() && ws.join("sub/inner-file").exists(), "{}", ran.log);
    assert_eq!(run_git(&ws, &["rev-parse", "HEAD"]), sha);
}

/// Without a runner that runs containers (a host's shell), the old error stays.
#[test]
fn a_checkout_without_git_fails_without_a_helper() {
    let dir = tempfile::tempdir().unwrap();
    let (url, sha) = origin_with_submodule(dir.path());
    let no_git = dir.path().join("empty-path");
    std::fs::create_dir_all(&no_git).unwrap();
    let mut setup = Setup::new(vec![checkout_step(url, sha)]);
    setup.env.push(EnvVar { name: "PATH".into(), value: no_git.display().to_string(), masked: false, file: false });
    let ran = run_with(dir.path(), setup);
    assert_eq!(ran.ended("co"), Outcome::Failed, "{}", ran.log);
    assert!(ran.log.contains("`git` isn't in this image"), "{}", ran.log);
    assert!(container_runs(&ran).is_empty());
}
