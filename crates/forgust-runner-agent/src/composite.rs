//! Composite GitHub actions (`action.yml` with `runs.using: composite`): their
//! steps run here, one after another, in the job's environment, with
//! GitHub's contexts: `inputs` (text, also as `INPUT_<NAME>`), `steps` (the
//! action's own), `env`, `github` (from the job's `GITHUB_*` variables, with
//! `github.action_path`), `runner` and `job`. `secrets` isn't there, as on
//! GitHub: a secret an action needs is one of its inputs. So is the job's
//! token, unlike GitHub, but for an action of the checkout: one written for
//! github.com would send it there (ADR-0029, amendment 11).
//!
//! A step's `uses:` names another action: `./path` in the workspace,
//! `owner/repo@ref` or a URL (pinned by the server through the runner), an
//! OCI function, or a Docker image (`docker://`, run beside the job). What steps write to `$GITHUB_ENV` and `$GITHUB_PATH`
//! counts for the next steps, the action's and the job's.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;

use forgust_expr::{EvalError, Scope, Val};
use forgust_func::action::{Action, Step, StepCall};
use forgust_func::refs::ActionRef;
use forgust_runner_protocol::agent::ContainerImage;
use forgust_runner_protocol::job::Shell;
use forgust_runner_protocol::message::Outcome;
use serde_json::Value;

use crate::action::{Called, Deadline, Found, Origin, Prefer, at, text_of, val_of};
use crate::step::{Gate, StepState};
use crate::{Agent, Ran, RunScope, files, path_of, step};

/// What a step of an action names: an action or a function, found and
/// read, or a Docker image (`docker://`).
enum Used {
    Action(Box<Found>),
    Image(String),
}

/// What `actions/github-script` gets for a token it isn't given. It refuses
/// an empty one before it runs its script, and many never use it (codecov's
/// action runs one). No secret, and no token anywhere.
pub(crate) const NO_TOKEN: &str = "not-given";

/// What one run of an action has while its steps run.
struct Frame<'a> {
    found: &'a Found,
    /// `github.action`: the step that runs it.
    id: &'a str,
    inputs: Vec<(String, String)>,
    /// Its steps, by id.
    steps: HashMap<String, StepState>,
    /// A step of the action failed (and didn't continue on error).
    failed: bool,
    /// It read `github.token` and got nothing: to say so.
    withheld: Cell<bool>,
}

impl<'a> Frame<'a> {
    fn new(found: &'a Found, id: &'a str, inputs: Vec<(String, String)>) -> Self {
        Frame { found, id, inputs, steps: HashMap::new(), failed: false, withheld: Cell::new(false) }
    }
}

impl Agent {
    /// Run a composite action with the inputs its caller gave: its outputs,
    /// and the variables its steps set for the next ones.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn composite(
        &mut self,
        n: usize,
        section: &str,
        id: &str,
        found: &Found,
        a: &Action,
        (steps, outputs): (&[Step], &[(String, String)]),
        given: Vec<(String, String)>,
        mut env: Vec<(String, String)>,
        deadline: Deadline,
        depth: usize,
    ) -> Result<Called, Ran> {
        let inputs = self.action_inputs(found, id, a, given, &mut env)?;
        let mut fr = Frame::new(found, id, inputs);

        let ws = PathBuf::from(&self.job.workspace);
        let mut failure: Option<Ran> = None;
        let mut exported = vec![];
        for (i, s) in steps.iter().enumerate() {
            if self.canceled {
                return Err(Ran::Canceled);
            }
            let key = s.id.clone().unwrap_or_else(|| format!("__{i}"));
            let title = s.name.clone().unwrap_or_else(|| match &s.call {
                StepCall::Run { script, .. } => format!("Run {}", script.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim()),
                StepCall::Uses { reference, .. } => format!("Run {reference}"),
            });
            let invalid = |e: String| Ran::Invalid(format!("`{title}`: {e}"));
            fr.failed = failure.is_some();
            let gate = Gate::of(s.condition.as_deref(), failure.is_none()).map_err(invalid)?;
            if !gate.runs(&self.scope(&fr, &env)).map_err(invalid)? {
                fr.steps.insert(key, StepState::skipped());
                continue;
            }
            self.line(&format!("\x1b[36m▸ {title}\x1b[0m"));
            let continue_on_error = step::continue_on_error(s.continue_on_error.as_deref(), &self.scope(&fr, &env)).map_err(invalid)?;
            let mut step_env = env.clone();
            for (k, v) in &s.env {
                let v = self.action_text(v, &fr, &step_env).map_err(|e| invalid(format!("`env.{k}`: {e}")))?;
                step_env.push((k.clone(), v));
            }
            let result: Result<Vec<(String, String)>, Ran> = match &s.call {
                StepCall::Run { script, shell } => {
                    let script = self.action_text(script, &fr, &step_env).map_err(invalid)?;
                    let shell = Shell::from_name(shell).map_err(invalid)?;
                    let dir = match &s.working_directory {
                        Some(w) => ws.join(self.action_text(w, &fr, &step_env).map_err(invalid)?),
                        None => ws.clone(),
                    };
                    let files = self.next_files(n);
                    let (ran, written) = self.run_script(n, files, section, &script, &shell, &dir, &step_env, deadline.left());
                    let outputs = self.absorb(written, &mut env, &mut exported);
                    match ran {
                        Ran::Exit(0) => Ok(outputs),
                        other => Err(other),
                    }
                }
                StepCall::Uses { reference, with } => {
                    let given = with
                        .iter()
                        .map(|(k, v)| self.action_text(v, &fr, &step_env).map(|v| (k.clone(), v)))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| invalid(format!("`with`: {e}")))?;
                    let called = self.uses(reference, deadline).and_then(|used| match used {
                        Used::Image(image) => {
                            let image = ContainerImage::Pull { image, digest: None };
                            let (ran, written) = self.docker_uses(n, section, image, given, step_env.clone(), deadline);
                            self.called(ran, written, step_env)
                        }
                        Used::Action(found) => {
                            let given = given.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
                            self.invoke(n, section, &key, &found, given, step_env, deadline, depth + 1)
                        }
                    });
                    called.map_err(|ran| if let Ran::Invalid(e) = ran { invalid(e) } else { ran }).map(|(outs, inner_exported)| {
                        env.extend(inner_exported.iter().cloned());
                        exported.extend(inner_exported);
                        outs.into_iter().map(|(k, v)| (k, text_of(&v))).collect()
                    })
                }
            };
            let state = match result {
                Ok(outputs) => StepState::ran(Outcome::Success, continue_on_error, outputs),
                Err(Ran::Canceled) => return Err(Ran::Canceled),
                Err(ran) => {
                    if continue_on_error {
                        if let Ran::Invalid(e) = &ran {
                            self.line(&format!("\x1b[33;1m{e} (continuing)\x1b[0m"));
                        }
                    } else if failure.is_none() {
                        failure = Some(ran);
                    }
                    StepState::ran(Outcome::Failed, continue_on_error, vec![])
                }
            };
            fr.steps.insert(key, state);
        }
        self.say_withheld(&fr);
        if let Some(ran) = failure {
            return Err(ran);
        }
        fr.failed = false;
        let outputs = outputs
            .iter()
            .map(|(k, v)| self.action_text(v, &fr, &env).map(|v| (k.clone(), Value::String(v))))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| Ran::Invalid(format!("the action's `outputs`: {e}")))?;
        Ok((outputs, exported))
    }

    /// An action's inputs: those given (a warning for one it doesn't take),
    /// or their defaults, which may read `github`. `env` gets them as
    /// `INPUT_<NAME>`, with `GITHUB_ACTION_PATH` and `GITHUB_ACTION`.
    pub(crate) fn action_inputs(
        &mut self,
        found: &Found,
        id: &str,
        a: &Action,
        given: Vec<(String, String)>,
        env: &mut Vec<(String, String)>,
    ) -> Result<Vec<(String, String)>, Ran> {
        let mut fr = Frame::new(found, id, Vec::with_capacity(a.inputs.len()));
        for (k, _) in &given {
            if !a.inputs.iter().any(|i| i.name.eq_ignore_ascii_case(k)) {
                let takes = a.inputs.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(", ");
                self.line(&format!("\x1b[33;1mUnexpected input `{k}`: the action takes {takes}\x1b[0m"));
            }
        }
        for i in &a.inputs {
            let mut value = match (given.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(&i.name)), &i.default) {
                (Some((_, v)), _) => v.clone(),
                (None, Some(d)) => {
                    self.action_text(d, &fr, env).map_err(|e| Ran::Invalid(format!("the default of input `{}`: {e}", i.name)))?
                }
                (None, None) if i.required => return Err(Ran::Invalid(format!("input `{}` is required", i.name))),
                (None, None) => String::new(),
            };
            let withheld = fr.withheld.take();
            // withheld here, or from the action around it, which then gave it empty
            if found.github_script && i.name == "github-token" && value.is_empty() {
                value = NO_TOKEN.to_owned();
                self.line("\x1b[33mThe script runs without this job's token: one that needs it is given it by `with: { github-token: \"${{ github.token }}\" }`\x1b[0m");
            } else if withheld {
                self.line(&format!(
                    "\x1b[33mInput `{0}` is left empty: its default is this job's token, given only by `with: {{ {0}: \"${{{{ github.token }}}}\" }}`\x1b[0m",
                    i.name
                ));
            }
            fr.inputs.push((i.name.clone(), value));
        }
        for (k, v) in &fr.inputs {
            env.push((input_var(k), v.clone()));
        }
        env.push(("GITHUB_ACTION_PATH".into(), found.dir.display().to_string()));
        env.push(("GITHUB_ACTION".into(), id.to_owned()));
        Ok(fr.inputs)
    }

    /// `texts` of action `found` (run by step `id`) with its `inputs`, their
    /// expressions evaluated: a Docker action's `args` and `env`.
    pub(crate) fn action_texts<'t>(
        &mut self,
        found: &Found,
        id: &str,
        inputs: Vec<(String, String)>,
        env: &[(String, String)],
        texts: impl IntoIterator<Item = &'t str>,
    ) -> Result<Vec<String>, String> {
        let fr = Frame::new(found, id, inputs);
        let texts = texts.into_iter().map(|t| self.action_text(t, &fr, env)).collect();
        self.say_withheld(&fr);
        texts
    }

    /// Say that an action's own text read the job's token and got nothing.
    fn say_withheld(&mut self, fr: &Frame<'_>) {
        if fr.withheld.get() {
            self.line("\x1b[33mThis action reads `github.token`: one that isn't from the checkout gets it only as an input\x1b[0m");
        }
    }

    /// [`Agent::action_inputs`] of an action that runs a program (a
    /// JavaScript or Docker action): the inputs it doesn't declare reach it
    /// too, as `INPUT_<NAME>`, as on GitHub (after a warning).
    pub(crate) fn leaf_inputs(
        &mut self,
        found: &Found,
        id: &str,
        a: &Action,
        given: Vec<(String, String)>,
        env: &mut Vec<(String, String)>,
    ) -> Result<Vec<(String, String)>, Ran> {
        let undeclared: Vec<(String, String)> = given
            .iter()
            .filter(|(k, _)| !a.inputs.iter().any(|i| i.name.eq_ignore_ascii_case(k)))
            .map(|(k, v)| (input_var(k), v.clone()))
            .collect();
        let inputs = self.action_inputs(found, id, a, given, env)?;
        env.extend(undeclared);
        Ok(inputs)
    }

    /// How a program an action runs ended (`ran`), and what it wrote: its
    /// outputs and the variables it set for the next steps (`env`, the
    /// action's, gets them too), or how it failed.
    pub(crate) fn called(&mut self, ran: Ran, written: files::Written, mut env: Vec<(String, String)>) -> Result<Called, Ran> {
        let mut exported = vec![];
        let outputs = self.absorb(written, &mut env, &mut exported);
        match ran {
            Ran::Exit(0) => Ok((outputs.into_iter().map(|(k, v)| (k, Value::String(v))).collect(), exported)),
            other => Err(other),
        }
    }

    /// What a step's files said, applied for the job's next steps and
    /// mirrored into `env`, the action's, and `exported`, for its callers:
    /// its outputs.
    pub(crate) fn absorb(
        &mut self,
        written: files::Written,
        env: &mut Vec<(String, String)>,
        exported: &mut Vec<(String, String)>,
    ) -> Vec<(String, String)> {
        let applied = self.apply(written);
        let mut set = applied.env;
        env.extend(set.iter().cloned());
        for d in applied.path {
            // what the step exported (`PATH` too) counts before the directories it adds
            let path = ("PATH".to_owned(), format!("{d}:{}", path_of(env)));
            env.push(path.clone());
            set.push(path);
        }
        exported.extend(set);
        applied.outputs
    }

    /// The action, function or image a step of an action names.
    fn uses(&mut self, reference: &str, deadline: Deadline) -> Result<Used, Ran> {
        let parsed = ActionRef::parse(reference).map_err(Ran::Invalid)?;
        if parsed.shim().is_some() {
            return Err(Ran::Invalid(format!(
                "`{reference}` isn't supported inside an action yet: Forgust runs it as its own step, from a workflow"
            )));
        }
        let found = match parsed {
            ActionRef::Docker { image } => return Ok(Used::Image(image)),
            ActionRef::Local { path } => {
                // the workspace's, as on GitHub
                let ws = PathBuf::from(&self.job.workspace);
                self.local(&ws, &ws, &path, Prefer::Action, Origin::Workspace)
            }
            ActionRef::GitHub { path, .. } | ActionRef::Git { path, .. } => self.git(reference, None, path.as_deref(), deadline),
            ActionRef::Oci { reference, file } => self.oci_ref(&reference, file.as_deref(), deadline),
        };
        found.map(|f| Used::Action(Box::new(f)))
    }

    fn scope<'a>(&'a self, fr: &'a Frame<'a>, env: &'a [(String, String)]) -> ActionScope<'a> {
        ActionScope { run: RunScope { agent: self, env }, fr }
    }

    /// A string of an action with its expressions evaluated, as text.
    fn action_text(&self, s: &str, fr: &Frame<'_>, env: &[(String, String)]) -> Result<String, String> {
        step::render(forgust_expr::template(s), &self.scope(fr, env))
    }
}

/// The variable an action's input is given in: `INPUT_<NAME>`, as GitHub names it.
pub(crate) fn input_var(name: &str) -> String {
    format!("INPUT_{}", name.to_uppercase().replace(' ', "_"))
}

/// What an action's expressions read: its own context, `github` from the
/// job's variables, then what a workflow step reads.
struct ActionScope<'a> {
    run: RunScope<'a>,
    fr: &'a Frame<'a>,
}

impl ActionScope<'_> {
    /// `github.NAME`: the job's `GITHUB_NAME` variable, and what the agent knows.
    fn github(&self, rest: &[&str]) -> Val {
        let agent = self.run.agent;
        let text = |s: &str| Val::Str(s.to_owned());
        match rest {
            // a mirror on this forge calls github.com as the original does: only the checkout's are the author's
            ["token"] if self.fr.found.origin != Origin::Workspace => {
                self.fr.withheld.set(true);
                Val::Null
            }
            ["token"] => text(&agent.job.token),
            ["action_path"] => text(&self.fr.found.dir.display().to_string()),
            ["action"] => text(self.fr.id),
            ["workspace"] => text(&agent.job.workspace),
            ["event", more @ ..] => {
                // the event's JSON, the file variable's content
                let event = agent.event.get_or_init(|| {
                    agent
                        .job
                        .env
                        .iter()
                        .rev()
                        .find(|e| e.name == "GITHUB_EVENT_PATH")
                        .and_then(|e| serde_json::from_str::<Value>(&e.value).ok())
                        .unwrap_or(Value::Null)
                });
                val_of(at(Some(event), more))
            }
            [name] => {
                let var = format!("GITHUB_{}", name.to_ascii_uppercase());
                self.run.env.iter().rev().find(|(k, _)| *k == var).map_or(Val::Null, |(_, v)| text(v))
            }
            _ => Val::Null,
        }
    }
}

impl Scope for ActionScope<'_> {
    fn get(&self, path: &[String]) -> Result<Val, EvalError> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let fr = self.fr;
        let text = |s: &str| Val::Str(s.to_owned());
        Ok(match p.as_slice() {
            ["inputs", name] => fr.inputs.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or(Val::Null, |(_, v)| text(v)),
            ["inputs", ..] => return Err(EvalError::Invalid("write `inputs.NAME`".into())),
            ["steps", step, "outputs", name] => {
                fr.steps.get(*step).and_then(|d| d.outputs.iter().rev().find(|(k, _)| k == name)).map_or(Val::Null, |(_, v)| text(v))
            }
            ["steps", step, "outcome"] => fr.steps.get(*step).map_or(Val::Null, |d| text(d.outcome)),
            ["steps", step, "conclusion"] => fr.steps.get(*step).map_or(Val::Null, |d| text(d.conclusion)),
            ["github", rest @ ..] => self.github(rest),
            ["secrets", ..] => {
                return Err(EvalError::Invalid(
                    "`secrets` isn't available in an action, as on GitHub: pass what it needs as an input".into(),
                ));
            }
            ["vars", name] => self.run.agent.job_var(name).map_or(Val::Null, Val::Str),
            ["matrix" | "strategy", ..] => Val::Null,
            _ => return self.run.get(path),
        })
    }

    fn status(&self, f: &str) -> Result<Val, EvalError> {
        let canceled = self.run.agent.canceled;
        Ok(Val::Bool(match f {
            "success" => !self.fr.failed && !canceled,
            "failure" => self.fr.failed && !canceled,
            "cancelled" => canceled,
            _ => true,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shells_are_read_as_workflows_read_them() {
        assert_eq!(Shell::from_name("bash"), Ok(Shell::Bash));
        assert_eq!(Shell::from_name("bash -e {0}"), Ok(Shell::Custom("bash -e {0}".into())));
        assert!(Shell::from_name("node").unwrap_err().contains("`{0}`"));
    }
}
