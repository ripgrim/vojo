//! VRTX v10 script projects and Studio selections.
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
    compress(&raw, release)
}

fn compress(raw: &[u8], release: bool) -> Result<Vec<u8>> {
    let mut out = b"VRTX\x0a".to_vec();
    out.extend(zstd::bulk::compress(raw, if release { 19 } else { 3 })?);
    Ok(out)
}

/// Selection rows use numerical parents since siblings may have identical names.
#[derive(Debug)]
pub enum Value<'a> {
    Bool(bool),
    Number(f64),
    Text(&'a str),
    Vector([f32; 3]),
    Frame([f32; 3], Option<[f32; 4]>),
    Color([f32; 3]),
    Enum(&'static str, &'static str),
}

#[derive(Default)]
pub struct Row<'a> {
    pub class: &'static str,
    pub parent: usize,
    pub props: Vec<(&'static str, Value<'a>)>,
    pub attrs: Vec<(&'a str, Value<'a>)>,
}

pub fn selection(rows: &[Row<'_>], release: bool) -> Result<Vec<u8>> {
    let mut ids = BTreeMap::new();
    let mut table = Vec::new();
    let mut body = Vec::new();
    let mut intern = |value| {
        let next = ids.len();
        *ids.entry(value).or_insert_with(|| {
            text(&mut table, value);
            next
        })
    };
    number(&mut body, rows.len());
    for (i, row) in rows.iter().enumerate() {
        number(&mut body, intern(row.class));
        ensure!(row.parent < i || i == 0, "Invalid selection hierarchy");
        number(&mut body, i - row.parent);
        for fields in [&row.props, &row.attrs] {
            number(&mut body, fields.len());
            for (key, value) in fields {
                number(&mut body, intern(key));
                match value {
                    Value::Bool(b) => body.push(u8::from(*b)),
                    Value::Number(n) => {
                        ensure!(n.is_finite(), "Non-finite {key}");
                        body.push(3);
                        body.extend(n.to_le_bytes());
                    }
                    Value::Text(s) => {
                        body.push(4);
                        text(&mut body, s);
                    }
                    Value::Enum(kind, item) => {
                        body.push(14);
                        number(&mut body, intern(kind));
                        number(&mut body, intern(item));
                    }
                    Value::Vector(v) | Value::Color(v) | Value::Frame(v, _) => {
                        body.push(match value {
                            Value::Vector(_) => 6,
                            Value::Frame(_, Some(_)) => 8,
                            Value::Frame(_, None) => 9,
                            _ => 10,
                        });
                        for n in v {
                            ensure!(n.is_finite(), "Non-finite {key}");
                            body.extend(n.to_le_bytes());
                        }
                        if let Value::Frame(_, Some(quat)) = value {
                            for n in quat {
                                body.extend(n.to_le_bytes());
                            }
                        }
                    }
                }
            }
        }
    }
    let mut raw = Vec::new();
    number(&mut raw, ids.len());
    raw.extend(table);
    raw.extend(body);
    compress(&raw, release)
}
