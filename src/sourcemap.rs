//! Rojo-format `sourcemap.json`, so luau-lsp in any editor can autocomplete
//! instance names (`workspace.Map.Spawn`), services and `require` paths.
//! Built from the editor's instance tree while syncing. Nothing runs in Studio
//! or in the game; this only writes one file next to the synced scripts.
use crate::{files, native::hash};
use anyhow::{Result, ensure};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, path::Path};

pub const FILE: &str = "sourcemap.json";
/// The hash of the last sourcemap Vojo wrote. A `sourcemap.json` that does not
/// match it belongs to someone else (Rojo, for example) and is never replaced.
const OWNED: &str = ".vojo/sourcemap.sha256";
const SCRIPTS: [&str; 3] = ["Script", "LocalScript", "ModuleScript"];

/// Build the sourcemap from Studio's pre-order instance rows
/// (`id`, `name`, `class_name`, `path`, `parent_id`).
pub fn build(root: &Path, rows: &[Value]) -> Value {
    let mut children: HashMap<Option<&str>, Vec<&Value>> = HashMap::new();
    for row in rows {
        children
            .entry(row["parent_id"].as_str())
            .or_default()
            .push(row);
    }
    fn node(root: &Path, row: &Value, children: &HashMap<Option<&str>, Vec<&Value>>) -> Value {
        let class = row["class_name"].as_str().unwrap_or("");
        let top = row["parent_id"].is_null();
        let name = match row["name"].as_str() {
            // Services resolve by class name, as `game:GetService` does.
            _ if top => class,
            Some(n) if !n.is_empty() => n,
            _ => class,
        };
        let kids: Vec<Value> = row["id"]
            .as_str()
            .and_then(|id| children.get(&Some(id)))
            .into_iter()
            .flatten()
            .map(|r| node(root, r, children))
            .collect();
        let mut out = Map::new();
        out.insert("name".into(), json!(name));
        out.insert("className".into(), json!(class));
        if SCRIPTS.contains(&class)
            && let Some(path) = row["path"].as_str()
            && let Ok(file) = files::local_file(root, path, class, !kids.is_empty())
            && root.join(&file).is_file()
        {
            out.insert("filePaths".into(), json!([file]));
        }
        if !kids.is_empty() {
            out.insert("children".into(), json!(kids));
        }
        Value::Object(out)
    }
    let services: Vec<Value> = children
        .get(&None)
        .into_iter()
        .flatten()
        .map(|r| node(root, r, &children))
        .collect();
    json!({"name":"Game","className":"DataModel","children":services})
}

/// Write the sourcemap if it changed and the file is Vojo's (or absent).
/// Returns whether a file was written.
pub fn write(root: &Path, map: &Value) -> Result<bool> {
    let current = files::read(root, FILE, 64 * files::MAX_SOURCE)?;
    let owned = if root.join(".vojo").is_dir() {
        files::read(root, OWNED, 128)?
    } else {
        None
    };
    if let Some(text) = &current {
        ensure!(
            owned.as_deref().map(str::trim) == Some(hash(text).as_str()),
            "{FILE} was not written by Vojo; leaving it alone"
        );
        if serde_json::from_str::<Value>(text).ok().as_ref() == Some(map) {
            return Ok(false);
        }
    }
    files::json_write(root, FILE, map)?;
    let written = files::read(root, FILE, 64 * files::MAX_SOURCE)?.unwrap_or_default();
    std::fs::create_dir_all(root.join(".vojo"))?;
    let _ = std::fs::remove_file(root.join(OWNED));
    files::cas(root, OWNED, None, &hash(written))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(id: &str, parent: Option<&str>, name: &str, class: &str, path: &str) -> Value {
        json!({"id":id,"parent_id":parent,"name":name,"class_name":class,"path":path})
    }
    #[test]
    fn maps_instances_and_synced_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("ReplicatedStorage/Lib")).unwrap();
        std::fs::write(root.join("ReplicatedStorage/Lib/init.luau"), "").unwrap();
        std::fs::write(root.join("ReplicatedStorage/Lib/Util.luau"), "").unwrap();
        let rows = [
            row("1", None, "Workspace", "Workspace", "Workspace"),
            row("2", Some("1"), "SpawnPart", "Part", "Workspace/SpawnPart"),
            row("3", None, "", "ReplicatedStorage", "ReplicatedStorage"),
            row(
                "4",
                Some("3"),
                "Lib",
                "ModuleScript",
                "ReplicatedStorage/Lib",
            ),
            row(
                "5",
                Some("4"),
                "Util",
                "ModuleScript",
                "ReplicatedStorage/Lib/Util",
            ),
            row(
                "6",
                Some("3"),
                "Unsynced",
                "ModuleScript",
                "ReplicatedStorage/Unsynced",
            ),
        ];
        let map = build(root, &rows);
        assert_eq!(map["className"], "DataModel");
        let workspace = &map["children"][0];
        assert_eq!(workspace["children"][0]["name"], "SpawnPart");
        assert!(workspace["children"][0].get("filePaths").is_none());
        let storage = &map["children"][1];
        assert_eq!(storage["name"], "ReplicatedStorage");
        let lib = &storage["children"][0];
        assert_eq!(lib["filePaths"], json!(["ReplicatedStorage/Lib/init.luau"]));
        assert_eq!(
            lib["children"][0]["filePaths"],
            json!(["ReplicatedStorage/Lib/Util.luau"])
        );
        assert!(storage["children"][1].get("filePaths").is_none());
    }
    #[test]
    fn rewrites_only_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = json!({"name":"Game","className":"DataModel","children":[]});
        let b = json!({"name":"Game","className":"DataModel","children":[{"name":"Workspace","className":"Workspace"}]});
        assert!(write(root, &a).unwrap());
        assert!(!write(root, &a).unwrap());
        assert!(write(root, &b).unwrap());
        std::fs::write(root.join(FILE), "{\"from\":\"rojo\"}").unwrap();
        assert!(write(root, &a).is_err());
        assert_eq!(
            std::fs::read_to_string(root.join(FILE)).unwrap(),
            "{\"from\":\"rojo\"}"
        );
    }
}
