//! The main parts of maps already made, as JSON: `cargo run -p forgust-assay --example parts --
//! <folder of maps> <folder of repositories>`, each map `<owner>__<name>.json` and its
//! repository's manifests in `<owner>/<name>/`. What compares the rules with those measured.

use std::collections::HashMap;
use std::path::Path;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [maps, repos] = &args[..] else { anyhow::bail!("usage: parts <folder of maps> <folder of repositories>") };
    let mut names: Vec<String> =
        std::fs::read_dir(maps)?.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| n.ends_with(".json")).collect();
    names.sort();
    let mut out = serde_json::Map::new();
    for file in names {
        let name = file.replacen(".json", "", 1).replacen("__", "/", 1);
        let map: forgust_assay::RepoMap = serde_json::from_slice(&std::fs::read(Path::new(maps).join(&file))?)?;
        let texts: HashMap<String, String> = forgust_assay::parts::wanted(&map)
            .into_iter()
            .filter_map(|w| {
                let bytes = std::fs::read(Path::new(repos).join(&name).join(&w)).ok()?;
                Some((w, String::from_utf8_lossy(&bytes).into_owned()))
            })
            .collect();
        let parts = forgust_assay::parts::fold(&map, &texts, name.split('/').nth(1));
        out.insert(name, serde_json::to_value(&parts)?);
    }
    println!("{}", serde_json::Value::Object(out));
    Ok(())
}
