//! Script-only VRTX v10. A path can be both a script and a parent.
use crate::project::Script;
use anyhow::{Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

fn number(out: &mut Vec<u8>, mut n: usize) {
    while n >= 128 {
        out.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn text(out: &mut Vec<u8>, value: &str) {
    number(out, value.len());
    out.extend(value.as_bytes());
}

pub(crate) fn hierarchy(scripts: &[Script]) -> BTreeMap<&str, (&str, Option<&Script>)> {
    let mut rows = BTreeMap::new();
    for script in scripts {
        let path = script.path.as_str();
        for (i, _) in path.match_indices('/') {
            let parent = &path[..i];
            let class = if parent.contains('/') {
                "Folder"
            } else {
                parent
            };
            rows.entry(parent).or_insert((class, None));
        }
        rows.insert(path, (script.class_name, Some(script)));
    }
    rows
}

pub fn encode(scripts: &[Script], release: bool) -> Result<Vec<u8>> {
    let rows = hierarchy(scripts);
    let mut strings = BTreeSet::from(["Name", "Source"]);
    strings.extend(rows.values().map(|(class, _)| *class));
    ensure!(rows.len() <= 100_000, "Too many instances");
    let mut raw = Vec::new();
    number(&mut raw, strings.len());
    let mut ids = BTreeMap::new();
    for (index, value) in strings.into_iter().enumerate() {
        ids.insert(value, index);
        text(&mut raw, value);
    }
    number(&mut raw, rows.len());
    let mut indices = BTreeMap::new();
    for (index, (path, (class, script))) in rows.into_iter().enumerate() {
        let source = script.map(|s| s.source.as_str());
        indices.insert(path, index);
        let (delta, name) = path
            .rsplit_once('/')
            .map_or((0, path), |(parent, name)| (index - indices[parent], name));
        number(&mut raw, ids[class]);
        number(&mut raw, delta);
        number(
            &mut raw,
            usize::from(name != class) + usize::from(source.is_some()),
        );
        for (key, value) in [
            ("Name", (name != class).then_some(name)),
            ("Source", source),
        ] {
            if let Some(value) = value {
                number(&mut raw, ids[key]);
                raw.push(4);
                text(&mut raw, value);
            }
        }
        raw.push(0); // attributes
    }
    let mut out = b"VRTX\x0a".to_vec();
    out.extend(zstd::bulk::compress(&raw, if release { 19 } else { 3 })?);
    Ok(out)
}
