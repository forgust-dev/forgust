//! What every step does, whoever runs it (the job, a composite action, a
//! function): whether it runs, a `run:` script with its step files, a
//! `uses:` resolved and called, and what it comes to for `steps.<id>`.

use std::path::Path;
use std::time::Duration;

use forgust_expr::{Expr, Part, Scope};
use forgust_runner_protocol::job::Shell;
use forgust_runner_protocol::message::Outcome;
use serde_json::Value;

use crate::action::{Called, Deadline, Found};
use crate::{Agent, Ran, files, section_end, section_start};

/// What later steps can read of an earlier one (`steps.<id>`).
pub(crate) struct StepState {
    pub(crate) outcome: &'static str,
    /// The outcome, except that a failure allowed by `continue-on-error` is a success.
    pub(crate) conclusion: &'static str,
    pub(crate) outputs: Vec<(String, String)>,
}

impl StepState {
    pub(crate) fn skipped() -> Self {
        Self { outcome: "skipped", conclusion: "skipped", outputs: vec![] }
    }

    /// A step that ran and came to `outcome`.
    pub(crate) fn ran(outcome: Outcome, continue_on_error: bool, outputs: Vec<(String, String)>) -> Self {
        let named = match outcome {
            Outcome::Success => "success",
            Outcome::Failed => "failure",
            Outcome::Canceled => "cancelled",
        };
        let conclusion = if outcome == Outcome::Failed && continue_on_error { "success" } else { named };
        Self { outcome: named, conclusion, outputs }
    }
}

/// Whether a step runs, before what its `if:` reads is known.
pub(crate) enum Gate {
    Skip,
    Run,
    /// As its `if:` says.
    Check(Expr),
}

impl Gate {
    /// A step's `if:` (`condition`), and whether the earlier steps let it
    /// run (`allowed`): without a status function in its `if:`, both must.
    pub(crate) fn of(condition: Option<&str>, allowed: bool) -> Result<Self, String> {
        let expr = match condition {
            Some(src) => Some(forgust_expr::condition(src).map_err(|e| format!("its `if:`: {e}"))?),
            None => None,
        };
        Ok(match expr {
            Some(e) if allowed || e.has_status() => Gate::Check(e),
            None if allowed => Gate::Run,
            _ => Gate::Skip,
        })
    }

    /// Whether it runs, its `if:` read in `scope`.
    pub(crate) fn runs(&self, scope: &dyn Scope) -> Result<bool, String> {
        match self {
            Gate::Skip => Ok(false),
            Gate::Run => Ok(true),
            Gate::Check(e) => forgust_expr::eval(e, scope).map(|v| v.truthy()).map_err(|e| format!("its `if:` can't be evaluated: {e}")),
        }
    }
}

/// `continue-on-error:` as written (`true`, `false` or an expression):
/// one that can't be evaluated doesn't let the step fail.
pub(crate) fn continue_on_error(written: Option<&str>, scope: &dyn Scope) -> Result<bool, String> {
    Ok(match written {
        None | Some("false") => false,
        Some("true") => true,
        Some(c) => {
            let expr = forgust_expr::condition(c).map_err(|e| format!("its `continue-on-error`: {e}"))?;
            forgust_expr::eval(&expr, scope).is_ok_and(|v| v.truthy())
        }
    })
}

/// A template's parts with their expressions evaluated in `scope`, as text.
pub(crate) fn render(parts: Result<Vec<Part>, String>, scope: &dyn Scope) -> Result<String, String> {
    let mut out = String::new();
    for p in parts? {
        match p {
            Part::Text(t) => out.push_str(&t),
            Part::Expr { src, expr } => match forgust_expr::eval(&expr, scope) {
                Ok(v) => out.push_str(&v.to_string()),
                Err(e) => return Err(format!("in `${{{{ {src} }}}}`: {e}")),
            },
        }
    }
    Ok(out)
}

/// What a step wrote that the next ones see: the variables it set and the
/// directories it put in front of `PATH`.
pub(crate) struct Applied {
    pub(crate) outputs: Vec<(String, String)>,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) path: Vec<String>,
}

impl Agent {
    /// A `run:` script with its step files (`files`: their number), in
    /// `shell`: how it ended, and what it wrote, to apply (its summary is
    /// shown already).
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn run_script(
        &mut self,
        n: usize,
        files: usize,
        section: &str,
        script: &str,
        shell: &Shell,
        dir: &Path,
        env: &[(String, String)],
        timeout: Option<Duration>,
    ) -> (Ran, files::Written) {
        self.with_step_files(files, section, env, |agent, env| agent.script(n, section, script, shell, dir, env, timeout))
    }

    /// Run something with step files of its own (`files`: their number),
    /// their variables added to `env`: how it ended, and what it wrote, to
    /// apply (its summary is shown already).
    pub(crate) fn with_step_files(
        &mut self,
        files: usize,
        section: &str,
        env: &[(String, String)],
        run: impl FnOnce(&mut Self, &[(String, String)]) -> Ran,
    ) -> (Ran, files::Written) {
        let made = files::StepFiles::create(&files::base_dir(), files, self.owner());
        self.with_files(made, section, env, run)
    }

    /// [`Agent::with_step_files`] with the files `made` (or why not).
    pub(crate) fn with_files(
        &mut self,
        made: std::io::Result<files::StepFiles>,
        section: &str,
        env: &[(String, String)],
        run: impl FnOnce(&mut Self, &[(String, String)]) -> Ran,
    ) -> (Ran, files::Written) {
        let step_files = match made {
            Ok(f) => f,
            Err(e) => return (Ran::Invalid(format!("can't make its step files: {e}")), files::Written::default()),
        };
        let env: Vec<(String, String)> = env.iter().cloned().chain(step_files.env()).collect();
        let ran = run(self, &env);
        let mut written = step_files.read();
        if let Some((text, cut)) = written.summary.take() {
            self.show_summary(section, &text, cut);
        }
        (ran, written)
    }

    /// A `uses:` of step `id`: the action or function `found` (or why
    /// not), called with `given`. What goes wrong names the step (`title`).
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn run_uses(
        &mut self,
        n: usize,
        section: &str,
        id: &str,
        title: &str,
        found: Result<Found, Ran>,
        given: Vec<(String, Value)>,
        env: Vec<(String, String)>,
        deadline: Deadline,
        depth: usize,
    ) -> Result<Called, Ran> {
        found.and_then(|f| self.invoke(n, section, id, &f, given, env, deadline, depth)).map_err(|ran| match ran {
            Ran::Invalid(e) => Ran::Invalid(format!("`{title}`: {e}")),
            other => other,
        })
    }

    /// What a step left in its step files: its variables and directories
    /// are kept for the next steps of the job, its problems shown.
    pub(crate) fn apply(&mut self, written: files::Written) -> Applied {
        for p in &written.problems {
            self.line(&format!("\x1b[33;1m{p}\x1b[0m"));
        }
        for (k, v) in &written.env {
            self.set_env(k.clone(), v.clone());
        }
        for d in &written.path {
            self.path.retain(|p| p != d);
            self.path.insert(0, d.clone());
        }
        Applied { outputs: written.outputs, env: written.env, path: written.path }
    }

    /// What a step wrote to `$GITHUB_STEP_SUMMARY`, in a collapsed section of the log.
    fn show_summary(&self, section: &str, text: &str, cut: bool) {
        let name = format!("{section}_summary");
        self.log(&section_start(&name, "\x1b[36mSummary\x1b[0m", true));
        self.log(text);
        if !text.ends_with('\n') {
            self.log("\n");
        }
        if cut {
            self.line("\x1b[33;1m(the summary is longer: the rest isn't shown)\x1b[0m");
        }
        self.out.log(section_end(&name).as_bytes());
    }
}
