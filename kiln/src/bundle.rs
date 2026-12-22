//! Static package linker. A single lazy loader cache is shared by all entries.
use crate::project::{Files, Script, read};
use anyhow::{Context, Result, bail, ensure};
use luaux::{TokenKind, tokenize};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    pub directory: String,
    pub target: String,
    pub compat: Option<String>,
    pub types: Option<String>,
    #[serde(default)]
    globals: Vec<String>,
    #[serde(default)]
    services: Vec<String>,
    entries: BTreeMap<String, String>,
}

fn normalize(base: &str, spec: &str) -> Result<String> {
    let mut parts = Vec::new();
    for part in base.split('/').chain(spec.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop().context("Import escaped package directory")?;
            }
            _ => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

struct Linker<'a> {
    config: &'a Bundle,
    dir: &'a Path,
    files: &'a Files,
    seen: HashSet<String>,
    modules: Vec<String>,
}

impl Linker<'_> {
    fn resolve(&self, parent: &str, spec: &str) -> Result<String> {
        let base = if let Some(pkg) = spec.strip_prefix("@pkg/") {
            let package = normalize("", pkg)?;
            let manifest = format!("{package}/package.json");
            ensure!(self.files.contains_key(&manifest), "Missing {manifest}");
            #[derive(Deserialize)]
            struct Package {
                main: String,
            }
            let json: Package =
                serde_json::from_str(&read(&self.dir.join(&manifest))?).context(manifest)?;
            normalize(&package, &json.main)?
        } else {
            normalize(parent.rsplit_once('/').map_or("", |(dir, _)| dir), spec)?
        };
        for suffix in ["", ".luau", ".lua", "/init.luau", "/init.lua"] {
            let file = format!("{base}{suffix}");
            if self.files.contains_key(&file) && (file.ends_with(".lua") || file.ends_with(".luau"))
            {
                return Ok(file);
            }
        }
        bail!("Unresolved import {spec} in {parent}")
    }

    fn visit(&mut self, file: String, depth: usize) -> Result<String> {
        if !self.seen.insert(file.clone()) {
            return Ok(file);
        }
        ensure!(depth < 128, "Import nesting too deep at {file}");
        let index = self.modules.len();
        self.modules.push(String::new());
        let source = read(&self.dir.join(&file))?;
        let body = self
            .rewrite(&file, &source, depth)
            .with_context(|| format!("Linking {file}"))?;
        self.modules[index] = format!("loaders[\"{file}\"] = function(require)\n{body}\nend\n");
        Ok(file)
    }

    fn rewrite(&mut self, file: &str, source: &str, depth: usize) -> Result<String> {
        let tokens: Vec<_> = tokenize(source)?
            .into_iter()
            .filter(|t| !t.is_trivia())
            .collect();
        let mut out = String::new();
        let mut start = 0;
        let mut i = 0;
        while i < tokens.len() {
            let at = |n: usize| tokens.get(i + n).map_or("", |t| t.text(source));
            let free = i == 0 || !matches!(tokens[i - 1].text(source), "." | ":");
            let (count, replace) = match at(0) {
                "export" if at(1) == "type" => (1, String::new()),
                "game"
                    if free
                        && at(1) == ":"
                        && at(2) == "GetService"
                        && at(3) == "("
                        && at(5) == ")"
                        && self
                            .config
                            .services
                            .iter()
                            .any(|s| Some(s.as_str()) == literal(at(4))) =>
                {
                    (6, format!("compat.{}", literal(at(4)).unwrap()))
                }
                "require" if free && at(1) == "(" => {
                    let (count, spec) = if let Some(name) = literal(at(2)).filter(|_| at(3) == ")")
                    {
                        (4, name.to_string())
                    } else if at(2) == "script"
                        && at(3) == "."
                        && at(4) == "Parent"
                        && at(5) == "."
                        && at(7) == ")"
                    {
                        (8, format!("./{}", at(6)))
                    } else if at(2) == "script"
                        && at(3) == "."
                        && at(4) == "Parent"
                        && at(5) == "["
                        && at(7) == "]"
                        && at(8) == ")"
                    {
                        (
                            9,
                            format!(
                                "./{}",
                                literal(at(6)).context("Expected literal sibling name")?
                            ),
                        )
                    } else {
                        bail!(
                            "Unsupported dynamic require on line {}",
                            source[..tokens[i].start].lines().count() + 1
                        )
                    };
                    let id = self.visit(self.resolve(file, &spec)?, depth + 1)?;
                    (count, format!("require(\"{id}\")"))
                }
                _ => {
                    i += 1;
                    continue;
                }
            };
            out.push_str(&source[start..tokens[i].start]);
            out.push_str(&replace);
            start = tokens[i + count - 1].end;
            i += count;
        }
        out.push_str(&source[start..]);
        Ok(out)
    }
}

fn literal(s: &str) -> Option<&str> {
    let q = s.chars().next()?;
    if !matches!(q, '"' | '\'') || s.contains('\\') {
        return None;
    }
    s.strip_prefix(q)?.strip_suffix(q)
}

// Preserve line numbers, token boundaries, directives, notices and literal bytes.
fn compact(source: &str) -> Result<String> {
    let mut out = String::new();
    let mut space = false;
    for token in tokenize(source)? {
        let text = token.text(source);
        let drop_comment = token.kind == TokenKind::Comment
            && !text.starts_with("--!")
            && !["copyright", "license", "spdx", "-- generated"]
                .iter()
                .any(|s| text.to_ascii_lowercase().contains(s));
        if drop_comment || token.kind == TokenKind::Whitespace {
            for _ in text.match_indices('\n') {
                out.push('\n')
            }
            space = !out.is_empty() && !out.ends_with('\n');
        } else {
            if space {
                out.push(' ')
            }
            out.push_str(text);
            space = false;
        }
    }
    Ok(out)
}

pub fn link(
    config: &Bundle,
    dir: &Path,
    files: &Files,
    compat: Option<&str>,
    release: bool,
) -> Result<Vec<Script>> {
    ensure!(!config.entries.is_empty(), "No package entries");
    ensure!(
        compat.is_some() || (config.globals.is_empty() && config.services.is_empty()),
        "Service and global adapters require compat"
    );
    for name in config
        .globals
        .iter()
        .chain(&config.services)
        .chain(config.entries.keys())
    {
        ensure!(
            !name.is_empty()
                && name.bytes().enumerate().all(|(i, b)| b == b'_'
                    || b.is_ascii_alphabetic()
                    || (i > 0 && b.is_ascii_digit())),
            "Invalid identifier {name}"
        );
    }
    let mut linker = Linker {
        config,
        dir,
        files,
        seen: HashSet::new(),
        modules: Vec::new(),
    };
    let mut entries = String::new();
    for (name, spec) in &config.entries {
        let id = linker.visit(linker.resolve("", spec)?, 0)?;
        entries.push_str(&format!("    {name} = import(\"{id}\"),\n"));
    }
    let mut prefix = String::from("-- Generated by Kiln\nreturn function(loaders, compat)\n");
    if !config.globals.is_empty() {
        prefix.push_str(&format!(
            "local {} = compat.{}\n",
            config.globals.join(", "),
            config.globals.join(", compat.")
        ));
    }
    let mut chunks = Vec::new();
    let mut current = prefix.clone();
    for module in linker.modules {
        if current.len() > prefix.len() && current.len() + module.len() > 190_000 {
            chunks.push(current + "end\n");
            current = prefix.clone();
        }
        current.push_str(&module);
    }
    chunks.push(current + "end\n");
    let mut scripts = Vec::new();
    let mut add = |suffix: &str, source: String| {
        scripts.push(Script {
            path: format!("{}{suffix}", config.target),
            file: "kiln.toml".into(),
            class_name: "ModuleScript",
            source,
        });
    };
    let mut init = String::from("-- Generated by Kiln\n");
    if let Some(source) = compat {
        add("/Compat", source.to_owned());
        init.push_str("local compat = require(script.Compat)\n");
    } else {
        init.push_str("local compat = {}\n")
    }
    init.push_str("local loaders, cache = {}, {}\n");
    for (i, chunk) in chunks.into_iter().enumerate() {
        let name = format!("Chunk{}", i + 1);
        add(
            &format!("/{name}"),
            if release { compact(&chunk)? } else { chunk },
        );
        init.push_str(&format!("require(script.{name})(loaders, compat)\n"));
    }
    init.push_str(
        r#"
local function import(name)
    if cache[name] == nil then
        local load = assert(loaders[name], "Missing dependency " .. name)
        loaders[name] = nil
        cache[name] = load(import)
    end
    return cache[name]
end

return {
"#,
    );
    add("", init + &entries + "}\n");
    Ok(scripts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_preserves_directives_lines_and_literal_contents() {
        let original = "--!strict\n-- SPDX-License-Identifier: MIT\nlocal x = [=[\n  -- literal  \n]=]\n  return x--[[comment]]and " .to_owned() + "'a  b' -- drop\n";
        let compacted = compact(&original).unwrap();
        assert_eq!(original.lines().count(), compacted.lines().count());
        assert!(compacted.starts_with("--!strict\n-- SPDX-License-Identifier: MIT"));
        assert!(compacted.contains("\n  -- literal  \n"));
        assert!(compacted.contains("return x and 'a  b'"));
        assert!(!compacted.contains("drop"));
    }
}
