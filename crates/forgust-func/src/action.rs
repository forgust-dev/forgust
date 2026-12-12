//! GitHub's `action.yml`: the definition of a GitHub action, which a `uses:`
//! of `.forgust/workflows` (or a step of another action) runs. Only composite
//! actions (`runs.using: composite`) run so far: reading a Docker or a
//! JavaScript action says so.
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
    /// (name, `value:`): what the action gives back, evaluated after its steps.
    pub outputs: Vec<(String, String)>,
    /// Its steps (`runs.steps` of a composite action).
    pub runs: Vec<Step>,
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
    known(m, "", &["name", "author", "description", "inputs", "outputs", "runs", "branding"])?;
    let inputs = match m.get("inputs") {
        None | Some(Value::Null) => vec![],
        Some(v) => object(v, "inputs")?.iter().map(|(k, v)| input(k, v)).collect::<Result<_, _>>()?,
    };
    let runs = match m.get("runs") {
        Some(v) => object(v, "runs")?,
        None => return Err("an action needs `runs:`".into()),
    };
    let using = runs.get("using").and_then(scalar_text).ok_or("`runs.using` is missing: `composite`, `docker` or `node24`")?;
    let runs = match using.as_str() {
        "docker" => return Err("Docker actions (`runs.using: docker`) run in a later version".into()),
        v if v.starts_with("node") => return Err(format!("JavaScript actions (`runs.using: {v}`) run in a later version")),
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
            steps
        }
        v => return Err(format!("`runs.using: {v}`: `composite`, `docker` or `node24`")),
    };
    let outputs = match m.get("outputs") {
        None | Some(Value::Null) => vec![],
        Some(v) => object(v, "outputs")?
            .iter()
            .map(|(k, o)| {
                let at = format!("outputs.{k}");
                let o = object(o, &at)?;
                known(o, &at, &["description", "value"])?;
                match o.get("value") {
                    Some(v) => scalar_text(v).map(|v| (k.clone(), v)).ok_or_else(|| format!("`{at}.value` must be a string")),
                    None => Err(format!("`{at}` needs a `value:` in a composite action")),
                }
            })
            .collect::<Result<_, _>>()?,
    };
    Ok(Action { inputs, outputs, runs })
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
    known(m, &at, &["description", "required", "default", "deprecationMessage"])?;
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
        assert_eq!(a.outputs, [("said".into(), "${{ steps.say.outputs.text }}".into())]);
        let steps = &a.runs;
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
    fn what_doesnt_run_yet_or_is_wrong_is_said() {
        assert!(parse("runs: {using: docker, image: Dockerfile}").unwrap_err().contains("Docker actions"));
        assert!(parse("runs: {using: node24, main: index.js}").unwrap_err().contains("`runs.using: node24`) run in a later"));
        assert!(parse("runs: {using: composite, steps: [{run: x}]}").unwrap_err().contains("needs a `shell:`"));
        assert!(parse("runs: {using: composite, steps: [{run: x, uses: y, shell: sh}]}").unwrap_err().contains("not both"));
        assert!(parse("runs: {using: rust}").unwrap_err().contains("`runs.using: rust`"));
        assert!(parse("runz: {}").unwrap_err().contains("not a key here"));
        assert!(parse("outputs: {x: {description: d}}\nruns: {using: composite, steps: []}").unwrap_err().contains("needs a `value:`"));
        assert!(
            parse("runs: {using: composite, steps: [{id: a, run: x, shell: sh}, {id: a, run: y, shell: sh}]}")
                .unwrap_err()
                .contains("two steps have the id `a`")
        );
    }
}
