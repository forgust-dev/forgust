//! What the JSON schema says of a workflow, as an editor would.

use std::sync::LazyLock;

use saphyr::{LoadableYamlNode, ScalarOwned, YamlOwned};
use serde_json::Value;

pub static SCHEMA: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(forgust_workflows::SCHEMA).unwrap());
static VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| jsonschema::draft7::new(&SCHEMA).unwrap());

fn json(y: &YamlOwned) -> Value {
    match y {
        YamlOwned::Value(ScalarOwned::Null) => Value::Null,
        YamlOwned::Value(ScalarOwned::Boolean(b)) => (*b).into(),
        YamlOwned::Value(ScalarOwned::Integer(i)) => (*i).into(),
        YamlOwned::Value(ScalarOwned::FloatingPoint(f)) => f.into_inner().into(),
        YamlOwned::Value(ScalarOwned::String(s)) => s.as_str().into(),
        YamlOwned::Sequence(s) => s.iter().map(json).collect(),
        YamlOwned::Mapping(m) => {
            let key = |k: &YamlOwned| json(k).as_str().map_or_else(|| json(k).to_string(), str::to_owned);
            Value::Object(m.iter().map(|(k, v)| (key(k), json(v))).collect())
        }
        other => panic!("not in a workflow: {other:?}"),
    }
}

/// Where the schema refuses the file; empty when it takes it.
pub fn refused(src: &str) -> Vec<String> {
    let doc = YamlOwned::load_from_str(src).unwrap();
    VALIDATOR.iter_errors(&json(&doc[0])).map(|e| format!("{}: {e}", e.instance_path())).collect()
}
