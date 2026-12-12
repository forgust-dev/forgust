//! The agent running action steps (`func.yml` functions), as a process fed
//! by a stand-in runner: no container, the workspace and the functions in a
//! temporary folder.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use forgust_runner_protocol::agent::{AgentFrame, AgentJob, Decoder, FromAgent, ToAgent};
use forgust_runner_protocol::job::{Action, ActionSource, Shell, Step, StepKind, StepVar, Text, When};
use forgust_runner_protocol::message::Outcome;

/// What the agent said: its log, its events, and the fetches it asked for.
struct Ran {
    log: String,
    events: Vec<FromAgent>,
}

impl Ran {
    fn done(&self) -> &FromAgent {
        self.events.last().expect("a last event")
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

/// Run `steps` in `dir/ws`; `fetch` answers each `Fetch` with a tar and a
/// digest (or None: it can't).
fn run(dir: &Path, steps: Vec<Step>, mut fetch: impl FnMut(&str, Option<&str>) -> Option<(Vec<u8>, String)>) -> Ran {
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let tmp = dir.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_forgust-runner-agent"))
        .env("TMPDIR", &tmp)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let job = AgentJob {
        workspace: ws.display().to_string(),
        env: vec![forgust_runner_protocol::job::EnvVar {
            name: "PATH".into(),
            value: std::env::var("PATH").unwrap(),
            masked: false,
            file: false,
        }],
        runtime_env: vec![],
        token: "fgjt-test-token".into(),
        user: None,
        steps,
    };
    let line = |stdin: &mut std::process::ChildStdin, m: &ToAgent| {
        let mut s = serde_json::to_string(m).unwrap();
        s.push('\n');
        stdin.write_all(s.as_bytes()).unwrap();
    };
    line(&mut stdin, &ToAgent::Start(job));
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
                    if let FromAgent::Fetch { reference, digest } = &e {
                        match fetch(reference, digest.as_deref()) {
                            Some((tar, d)) => {
                                line(&mut stdin, &ToAgent::Data { len: tar.len() });
                                stdin.write_all(&tar).unwrap();
                                line(&mut stdin, &ToAgent::DataEnd);
                                line(&mut stdin, &ToAgent::Fetched { digest: Some(d) });
                            }
                            None => line(&mut stdin, &ToAgent::Fetched { digest: None }),
                        }
                    }
                    let last = matches!(e, FromAgent::Done { .. });
                    ran.events.push(e);
                    if last {
                        break 'read;
                    }
                }
            }
        }
    }
    drop(stdin);
    child.wait().unwrap();
    ran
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
    write(&dir.path().join("ws/gh/action.yml"), "runs: {using: composite, steps: []}\n");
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
    assert!(ran.log.contains("is a GitHub action"), "{}", ran.log);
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
