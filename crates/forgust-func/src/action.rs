//! GitHub's `action.yml`: the definition of a GitHub action, which a `uses:`
//! of `.forgust/workflows` (or a step of another action) runs: composite
//! actions (`runs.using: composite`), JavaScript actions (`node20`,
//! `node24`…) and Docker actions (`docker`).
//!
//! Strings keep their `${{ }}` expressions: the step agent evaluates them
//! when the action runs, with GitHub's contexts (`inputs`, `steps`, `env`,
//! `github`, `runner`, `job`).

use serde_json::{Map, Value};

use crate::{known, object, scalar_text};

/// The definition's file names in an action's folder, in the order looked for.
pub const FILES: [&str; 2] = ["action.yml", "action.yaml"];

/// Most steps a composite action has.
const MAX_STEPS: usize = 256;

#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub inputs: Vec<Input>,
    pub runs: Runs,
}

/// How an action runs (`runs:`).
#[derive(Debug, Clone, PartialEq)]
pub enum Runs {
    /// `using: composite`: its steps, and what it gives back.
    Composite {
        steps: Vec<Step>,
        /// (name, `value:`): its outputs, evaluated after its steps.
        outputs: Vec<(String, String)>,
    },
    /// `using: node24` (or another `nodeNN`): scripts Node runs. Its outputs
    /// are what `main` writes to `$GITHUB_OUTPUT`.
    Node(Node),
    /// `using: docker`: a container of its image, beside the job's. Its
    /// outputs are what it writes to `$GITHUB_OUTPUT`.
    Docker(Docker),
}

impl Runs {
    /// What runs before the job's first step (a JavaScript action's `pre`, a
    /// Docker action's `pre-entrypoint`), and its `pre-if`.
    pub fn pre(&self) -> Option<(&str, &str)> {
        match self {
            Runs::Node(n) => n.pre.as_deref().map(|p| (p, n.pre_if.as_str())),
            Runs::Docker(d) => d.pre.as_deref().map(|p| (p, d.pre_if.as_str())),
            Runs::Composite { .. } => None,
        }
    }
}

/// A JavaScript action's scripts, paths in its folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// The Node it was written for: the NN of `nodeNN`.
    pub version: u32,
    pub main: String,
    /// Run before the job's first step (when `pre_if` holds).
    pub pre: Option<String>,
    /// `pre-if`, as written; `always()` when missing.
    pub pre_if: String,
    /// Run after the job's last step (when `post_if` holds).
    pub post: Option<String>,
    /// `post-if`, as written; `always()` when missing.
    pub post_if: String,
}

/// A Docker action: its image, and what its container runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Docker {
    pub image: Image,
    /// Replaces the image's entrypoint.
    pub entrypoint: Option<String>,
    /// The container's arguments, one each (expressions kept).
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// `pre-entrypoint`: run in a container of the image before the job's
    /// first step (when `pre_if` holds), with the same `args`.
    pub pre: Option<String>,
    /// `pre-if`, as written; `always()` when missing.
    pub pre_if: String,
    /// `post-entrypoint`: run after the job's last step (when `post_if` holds).
    pub post: Option<String>,
    /// `post-if`, as written; `always()` when missing.
    pub post_if: String,
}

/// Where a Docker action's image comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum Image {
    /// `docker://image`: pulled as written.
    Pull(String),
    /// A Dockerfile, a path in the action's folder: built by the runner.
    Dockerfile(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub name: String,
    pub required: bool,
    /// May hold expressions (`${{ github.token }}`).
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub id: Option<String>,
    pub name: Option<String>,
    pub call: StepCall,
    pub env: Vec<(String, String)>,
    /// `if:`, as written (with or without `${{ }}`).
    pub condition: Option<String>,
    pub working_directory: Option<String>,
    /// `continue-on-error:`, as written: `true`, `false` or an expression.
    pub continue_on_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StepCall {
    /// `run:` with its `shell:` (required in a composite action).
    Run { script: String, shell: String },
    /// `uses:` with its `with:`.
    Uses { reference: String, with: Vec<(String, String)> },
}

/// Reads an `action.yml`.
pub fn parse(source: &str) -> Result<Action, String> {
    let docs = crate::documents(source)?;
    let [doc] = docs.as_slice() else { return Err("an action is one YAML document".into()) };
    let m = object(doc, "")?;
    // keys it doesn't know are left alone, here and in an input or an output, as
    // GitHub's runner does: published actions have some (`env:`, an input's `type:`)
    let inputs = match m.get("inputs") {
        None | Some(Value::Null) => vec![],
        Some(v) => object(v, "inputs")?.iter().map(|(k, v)| input(k, v)).collect::<Result<_, _>>()?,
    };
    let runs = match m.get("runs") {
        Some(v) => object(v, "runs")?,
        None => return Err("an action needs `runs:`".into()),
    };
    let using = runs.get("using").and_then(scalar_text).ok_or("`runs.using` is missing: `composite`, `docker` or `node24`")?;
    let text = |k: &str| -> Result<Option<String>, String> {
        match runs.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => scalar_text(v).map(Some).ok_or_else(|| format!("`runs.{k}` must be a string")),
        }
    };
    let condition = |k: &str| text(k).map(|c| c.unwrap_or_else(|| "always()".into()));
    let runs = match using.as_str() {
        "docker" => {
            known(
                runs,
                "runs",
                &["using", "image", "entrypoint", "args", "env", "pre-entrypoint", "pre-if", "post-entrypoint", "post-if"],
            )?;
            let image = match text("image")? {
                None => return Err("`runs.image` is missing: `Dockerfile` (a path in the action) or `docker://image`".into()),
                Some(i) => match i.strip_prefix("docker://") {
                    Some("") => return Err("`runs.image: docker://` names no image".into()),
                    Some(image) => Image::Pull(image.to_owned()),
                    None => Image::Dockerfile(in_folder("image", i)?),
                },
            };
            let args = match runs.get("args") {
                None | Some(Value::Null) => vec![],
                Some(Value::Array(items)) => {
                    items.iter().map(|a| scalar_text(a).ok_or("`runs.args` is a list of strings")).collect::<Result<_, _>>()?
                }
                Some(_) => return Err("`runs.args` is a list of strings".into()),
            };
            let docker = Docker {
                image,
                entrypoint: text("entrypoint")?,
                args,
                env: pairs(runs.get("env"), "runs.env")?,
                pre: text("pre-entrypoint")?,
                pre_if: condition("pre-if")?,
                post: text("post-entrypoint")?,
                post_if: condition("post-if")?,
            };
            outputs(m, false)?;
            Runs::Docker(docker)
        }
        v if v.strip_prefix("node").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) => {
            known(runs, "runs", &["using", "main", "pre", "pre-if", "post", "post-if"])?;
            let script = |k: &str| text(k)?.map(|p| in_folder(k, p)).transpose();
            let version = v["node".len()..].parse().map_err(|_| format!("`runs.using: {v}`: a Node version too large"))?;
            let node = Node {
                version,
                main: script("main")?.ok_or("`runs.main` is missing: the script Node runs")?,
                pre: script("pre")?,
                pre_if: condition("pre-if")?,
                post: script("post")?,
                post_if: condition("post-if")?,
            };
            outputs(m, false)?;
            Runs::Node(node)
        }
        "composite" => {
            known(runs, "runs", &["using", "steps"])?;
            let Some(Value::Array(items)) = runs.get("steps") else { return Err("`runs.steps` is a list of steps".into()) };
            if items.len() > MAX_STEPS {
                return Err(format!("`runs.steps`: more than {MAX_STEPS} steps"));
            }
            let steps: Vec<Step> = items.iter().enumerate().map(|(i, s)| step(s, &format!("runs.steps[{i}]"))).collect::<Result<_, _>>()?;
            for (i, s) in steps.iter().enumerate() {
                if let Some(id) = &s.id
                    && steps[..i].iter().any(|o| o.id.as_ref() == Some(id))
                {
                    return Err(format!("`runs.steps[{i}]`: two steps have the id `{id}`"));
                }
            }
            Runs::Composite { steps, outputs: outputs(m, true)? }
        }
        v => return Err(format!("`runs.using: {v}`: `composite`, `docker` or `node24`")),
    };
    Ok(Action { inputs, runs })
}

/// `runs.<key>`'s path `p`, when it stays in the action's folder.
fn in_folder(key: &str, p: String) -> Result<String, String> {
    if p.is_empty() || p.starts_with('/') || p.split(['/', '\\']).any(|c| c == "..") {
        return Err(format!("`runs.{key}`: a path in the action's folder"));
    }
    Ok(p)
}

/// `outputs:`: a composite action says what each is (`value:`); a
/// JavaScript or Docker action's are what it writes, their `description`
/// all there is.
fn outputs(m: &Map<String, Value>, composite: bool) -> Result<Vec<(String, String)>, String> {
    let mut out = vec![];
    let Some(v) = m.get("outputs").filter(|v| !v.is_null()) else { return Ok(out) };
    for (k, o) in object(v, "outputs")? {
        let at = format!("outputs.{k}");
        let o = match o {
            Value::Null => &Map::new(),
            o => object(o, &at)?,
        };
        match o.get("value") {
            Some(v) if composite => out.push((k.clone(), scalar_text(v).ok_or_else(|| format!("`{at}.value` must be a string"))?)),
            None if composite => return Err(format!("`{at}` needs a `value:` in a composite action")),
            _ => {}
        }
    }
    Ok(out)
}

fn input(name: &str, v: &Value) -> Result<Input, String> {
    let at = format!("inputs.{name}");
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(format!("`{at}`: a name has letters, digits, `_` and `-`"));
    }
    let m = match v {
        Value::Null => &Map::new(),
        v => object(v, &at)?,
    };
    let required = match m.get("required") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) if s == "true" || s == "false" => s == "true",
        Some(_) => return Err(format!("`{at}.required` is `true` or `false`")),
    };
    let default = match m.get("default") {
        None | Some(Value::Null) => None,
        Some(d) => Some(scalar_text(d).ok_or_else(|| format!("`{at}.default` must be a string"))?),
    };
    Ok(Input { name: name.to_owned(), required, default })
}

fn step(v: &Value, at: &str) -> Result<Step, String> {
    let m = object(v, at)?;
    known(m, at, &["id", "name", "run", "shell", "uses", "with", "env", "if", "working-directory", "continue-on-error"])?;
    let text = |k: &str| -> Result<Option<String>, String> {
        match m.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => scalar_text(v).map(Some).ok_or_else(|| format!("`{at}.{k}` must be a string")),
        }
    };
    let id = text("id")?;
    if let Some(id) = &id
        && (id.is_empty()
            || !id.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
    {
        return Err(format!("`{at}.id`: letters, digits, `_` and `-`, starting with a letter or `_`"));
    }
    let call = match (text("run")?, text("uses")?) {
        (Some(_), Some(_)) => return Err(format!("`{at}` has `run:` or `uses:`, not both")),
        (None, None) => return Err(format!("`{at}` needs `run:` or `uses:`")),
        (Some(script), None) => {
            if m.contains_key("with") {
                return Err(format!("`{at}.with` goes with `uses:`"));
            }
            let shell =
                text("shell")?.ok_or_else(|| format!("`{at}` needs a `shell:` (e.g. `bash`): composite actions have no default"))?;
            StepCall::Run { script, shell }
        }
        (None, Some(reference)) => {
            if m.contains_key("shell") {
                return Err(format!("`{at}.shell` goes with `run:`"));
            }
            let with = pairs(m.get("with"), &format!("{at}.with"))?;
            StepCall::Uses { reference, with }
        }
    };
    let continue_on_error = match m.get("continue-on-error") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(b.to_string()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(format!("`{at}.continue-on-error` is `true`, `false` or an expression")),
    };
    Ok(Step {
        id,
        name: text("name")?,
        call,
        env: pairs(m.get("env"), &format!("{at}.env"))?,
        condition: text("if")?,
        working_directory: text("working-directory")?,
        continue_on_error,
    })
}

fn pairs(v: Option<&Value>, at: &str) -> Result<Vec<(String, String)>, String> {
    match v {
        None | Some(Value::Null) => Ok(vec![]),
        Some(v) => object(v, at)?
            .iter()
            .map(|(k, v)| {
                // a list or a mapping, as GitHub writes it: its JSON
                let s = scalar_text(v).unwrap_or_else(|| if v.is_null() { String::new() } else { v.to_string() });
                Ok((k.clone(), s))
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_composite_action_is_read() {
        let a = parse(
            r#"
name: Greet
inputs:
  who: { description: whom, required: true }
  greeting: { default: "hello ${{ github.actor }}" }
outputs:
  said: { description: what, value: "${{ steps.say.outputs.text }}" }
runs:
  using: composite
  steps:
    - id: say
      run: echo "${{ inputs.greeting }} ${{ inputs.who }}"
      shell: bash
      env: { N: 1 }
    - uses: ./inner
      with: { x: 2, list: [a, b] }
      if: always()
      continue-on-error: true
"#,
        )
        .unwrap();
        assert_eq!(
            a.inputs,
            [
                Input { name: "greeting".into(), required: false, default: Some("hello ${{ github.actor }}".into()) },
                Input { name: "who".into(), required: true, default: None },
            ]
        );
        let Runs::Composite { steps, outputs } = &a.runs else { panic!("{:?}", a.runs) };
        assert_eq!(outputs, &[("said".into(), "${{ steps.say.outputs.text }}".into())]);
        assert_eq!(steps[0].id.as_deref(), Some("say"));
        assert_eq!(steps[0].env, [("N".into(), "1".into())]);
        assert!(matches!(&steps[0].call, StepCall::Run { shell, .. } if shell == "bash"));
        assert_eq!(
            steps[1].call,
            StepCall::Uses { reference: "./inner".into(), with: vec![("list".into(), r#"["a","b"]"#.into()), ("x".into(), "2".into())] }
        );
        assert_eq!(steps[1].continue_on_error.as_deref(), Some("true"));
    }

    #[test]
    fn a_javascript_action_is_read() {
        let a = parse(
            r#"
name: Setup
inputs:
  version: { default: "1" }
outputs:
  path: { description: where it went }
  bare:
runs:
  using: node20
  main: dist/index.js
  post: dist/cleanup.js
  post-if: success()
"#,
        )
        .unwrap();
        assert_eq!(
            a.runs,
            Runs::Node(Node {
                version: 20,
                main: "dist/index.js".into(),
                pre: None,
                pre_if: "always()".into(),
                post: Some("dist/cleanup.js".into()),
                post_if: "success()".into(),
            })
        );
        assert_eq!(a.inputs[0].default.as_deref(), Some("1"));
        let Runs::Node(n) = parse("runs: {using: node24, main: a.js, pre: p.js}").unwrap().runs else { panic!() };
        assert_eq!((n.version, n.pre.as_deref(), n.pre_if.as_str()), (24, Some("p.js"), "always()"));
    }

    #[test]
    fn a_docker_action_is_read() {
        let a = parse(
            r#"
inputs:
  who: { default: world }
outputs:
  greeting: { description: what it said }
runs:
  using: docker
  image: docker/Dockerfile
  entrypoint: /greet.sh
  args: ["${{ inputs.who }}", --loud, 2]
  env: { MODE: fast }
  post-entrypoint: /cleanup.sh
  post-if: failure()
"#,
        )
        .unwrap();
        assert_eq!(
            a.runs,
            Runs::Docker(Docker {
                image: Image::Dockerfile("docker/Dockerfile".into()),
                entrypoint: Some("/greet.sh".into()),
                args: vec!["${{ inputs.who }}".into(), "--loud".into(), "2".into()],
                env: vec![("MODE".into(), "fast".into())],
                pre: None,
                pre_if: "always()".into(),
                post: Some("/cleanup.sh".into()),
                post_if: "failure()".into(),
            })
        );
        let Runs::Docker(d) = parse("runs: {using: docker, image: 'docker://alpine:3.22', pre-entrypoint: /p.sh}").unwrap().runs else {
            panic!()
        };
        assert_eq!((d.image, d.pre.as_deref(), d.args.len()), (Image::Pull("alpine:3.22".into()), Some("/p.sh"), 0));
    }

    #[test]
    fn what_is_wrong_is_said() {
        assert!(parse("runs: {using: docker}").unwrap_err().contains("`runs.image` is missing"));
        assert!(parse("runs: {using: docker, image: 'docker://'}").unwrap_err().contains("names no image"));
        assert!(parse("runs: {using: docker, image: ../Dockerfile}").unwrap_err().contains("a path in the action's folder"));
        assert!(parse("runs: {using: docker, image: Dockerfile, args: a b}").unwrap_err().contains("a list of strings"));
        assert!(parse("runs: {using: docker, image: Dockerfile, args: [[a]]}").unwrap_err().contains("a list of strings"));
        assert!(parse("runs: {using: docker, image: Dockerfile, main: x.js}").unwrap_err().contains("not a key here"));
        assert!(parse("runs: {using: node24}").unwrap_err().contains("`runs.main` is missing"));
        assert!(parse("runs: {using: node24, main: ../x.js}").unwrap_err().contains("a path in the action's folder"));
        assert!(parse("runs: {using: node24, main: /x.js}").unwrap_err().contains("a path in the action's folder"));
        assert!(parse("runs: {using: node24, main: x.js, steps: []}").unwrap_err().contains("not a key here"));
        assert!(parse("runs: {using: nodejs, main: x.js}").unwrap_err().contains("`runs.using: nodejs`"));
        assert!(parse("runs: {using: composite, steps: [{run: x}]}").unwrap_err().contains("needs a `shell:`"));
        assert!(parse("runs: {using: composite, steps: [{run: x, uses: y, shell: sh}]}").unwrap_err().contains("not both"));
        assert!(parse("runs: {using: rust}").unwrap_err().contains("`runs.using: rust`"));
        assert!(parse("runz: {}").unwrap_err().contains("needs `runs:`"));
        let more = "env: {TOKEN: x}\ninputs: {a: {type: boolean, default: 'true'}}\noutputs: {o: {type: string}}\nruns: {using: node24, main: x.js}";
        assert_eq!(parse(more).unwrap().inputs[0].default.as_deref(), Some("true"));
        assert!(parse("outputs: {x: {description: d}}\nruns: {using: composite, steps: []}").unwrap_err().contains("needs a `value:`"));
        assert!(
            parse("runs: {using: composite, steps: [{id: a, run: x, shell: sh}, {id: a, run: y, shell: sh}]}")
                .unwrap_err()
                .contains("two steps have the id `a`")
        );
    }
}
