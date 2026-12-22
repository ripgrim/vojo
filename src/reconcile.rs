use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub fn plan(
    base: &BTreeMap<String, Value>,
    local: &[Value],
    remote: &[Value],
    compiled: bool,
) -> Value {
    let mut paths: BTreeSet<String> = base.keys().cloned().collect();
    for r in local.iter().chain(remote) {
        paths.insert(r["path"].as_str().unwrap_or("").to_owned());
    }
    let live: BTreeSet<&str> = local
        .iter()
        .chain(remote)
        .filter_map(|r| r["path"].as_str())
        .collect();
    let mut actions = Vec::new();
    let mut conflicts = Vec::new();
    for path in paths {
        let ls: Vec<_> = local.iter().filter(|r| r["path"] == path).collect();
        let rs: Vec<_> = remote.iter().filter(|r| r["path"] == path).collect();
        let l = ls.first().copied().unwrap_or(&Value::Null);
        let r = rs.first().copied().unwrap_or(&Value::Null);
        let b = base.get(&path).unwrap_or(&Value::Null);
        let mut item = json!({"path":path,"base":b,"local":l,"remote":r});
        let case = live.iter().any(|other| {
            path.split('/')
                .zip(other.split('/'))
                .take_while(|(a, b)| a.to_lowercase() == b.to_lowercase())
                .any(|(a, b)| a != b)
        });
        let kind = if ls.len() > 1 || rs.len() > 1 {
            item["local_candidates"] = json!(ls);
            item["remote_candidates"] = json!(rs);
            "duplicate_path"
        } else if case {
            "case_collision"
        } else if l.is_null() && r.is_null() {
            "forget"
        } else if !b.is_null() && (l.is_null() || r.is_null()) {
            "deletion_or_move"
        } else if [b, l, r]
            .into_iter()
            .filter(|v| !v.is_null())
            .map(|v| v["class_name"].as_str())
            .collect::<BTreeSet<_>>()
            .len()
            > 1
        {
            "class_mismatch"
        } else if compiled && l.is_null() {
            "studio_only"
        } else if l.is_null() {
            "create_local"
        } else if r.is_null() {
            "create_remote"
        } else if l["source"] == r["source"] {
            "adopt"
        } else if b.is_null() {
            "initial_conflict"
        } else if compiled && l["source"] == b["source"] {
            "studio_edit"
        } else if l["source"] == b["source"] {
            "pull"
        } else if r["source"] == b["source"] {
            "push"
        } else {
            "both_changed"
        };
        item["kind"] = json!(kind);
        if [
            "forget",
            "adopt",
            "create_local",
            "create_remote",
            "pull",
            "push",
        ]
        .contains(&kind)
        {
            actions.push(item);
        } else {
            item["conflict_id"] = json!(crate::native::hash(item.to_string()));
            conflicts.push(item);
        }
    }
    json!({"actions":actions,"conflicts":conflicts})
}
#[cfg(test)]
mod tests {
    use super::*;
    fn r(s: &str) -> Value {
        json!({"path":"ReplicatedStorage/A","class_name":"ModuleScript","source":s})
    }
    #[test]
    fn three_way_matrix() {
        for (base, local, remote, expected) in [
            (None, Some("a"), None, "create_remote"),
            (None, None, Some("a"), "create_local"),
            (None, Some("a"), Some("b"), "initial_conflict"),
            (Some("a"), Some("b"), Some("a"), "push"),
            (Some("a"), Some("a"), Some("b"), "pull"),
            (Some("a"), Some("b"), Some("c"), "both_changed"),
            (Some("a"), None, Some("a"), "deletion_or_move"),
            (Some("a"), None, None, "forget"),
            (Some("a"), Some("b"), Some("b"), "adopt"),
        ] {
            let b = base
                .map(|s| BTreeMap::from([("ReplicatedStorage/A".into(), r(s))]))
                .unwrap_or_default();
            let p = plan(
                &b,
                &local.map(r).into_iter().collect::<Vec<_>>(),
                &remote.map(r).into_iter().collect::<Vec<_>>(),
                false,
            );
            assert_eq!(
                p["actions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .chain(p["conflicts"].as_array().unwrap())
                    .next()
                    .unwrap()["kind"],
                expected
            );
        }
    }
    #[test]
    fn namespace_collisions() {
        let mut other = r("b");
        other["path"] = json!("ReplicatedStorage/a");
        let p = plan(&BTreeMap::new(), &[r("a")], &[other], false);
        assert_eq!(p["conflicts"].as_array().unwrap().len(), 2);
    }
    #[test]
    fn scripts_can_contain_other_scripts() {
        let mut child = r("child");
        child["path"] = json!("ReplicatedStorage/A/Animation/Spring");
        let p = plan(&BTreeMap::new(), &[], &[r("parent"), child], false);
        assert_eq!(p["conflicts"].as_array().unwrap().len(), 0);
        assert_eq!(p["actions"].as_array().unwrap().len(), 2);
    }
    #[test]
    fn different_parents_allow_different_child_casing() {
        let mut a = r("a");
        a["path"] = json!("ReplicatedStorage/A/X/Name");
        let mut b = r("b");
        b["path"] = json!("ReplicatedStorage/A/Y/name");
        assert!(
            plan(&BTreeMap::new(), &[a], &[b], false)["conflicts"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
