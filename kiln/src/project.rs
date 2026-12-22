use crate::bundle::{self, Bundle};
use anyhow::{Context, Result, ensure};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    name: String,
    bundle: Option<Bundle>,
    #[serde(default)]
    sourcemap: bool,
}

#[derive(Serialize, Clone, PartialEq)]
pub struct Script {
    pub path: String,
    pub class_name: &'static str,
    pub file: String,
    pub source: String,
}

pub struct Project {
    pub name: String,
    pub scripts: Vec<Script>,
}

fn component(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && !value.ends_with(['.', ' '])
            && !value.contains(['/', '\\', ':', '"', '*', '?', '|', '<', '>'])
            && !value.chars().any(char::is_control),
        "Invalid name {value:?}"
    );
    Ok(())
}

fn check(meta: &fs::Metadata) -> Result<()> {
    ensure!(
        meta.is_dir() || meta.is_file(),
        "Expected regular file or directory"
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Reparse points are unsupported"
        );
    }
    Ok(())
}

pub fn regular(path: &Path, directory: bool) -> Result<()> {
    let meta = path
        .symlink_metadata()
        .with_context(|| path.display().to_string())?;
    check(&meta)?;
    ensure!(
        meta.is_dir() == directory,
        "Unexpected file type at {}",
        path.display()
    );
    Ok(())
}

fn checked(root: &Path, relative: &str, directory: bool) -> Result<PathBuf> {
    let mut path = root.to_owned();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        component(part)?;
        path.push(part);
        regular(&path, directory || parts.peek().is_some())?;
    }
    Ok(path)
}

pub fn read(path: &Path) -> Result<String> {
    ensure!(
        path.metadata()?.len() <= 1 << 20,
        "File too large: {}",
        path.display()
    );
    Ok(fs::read_to_string(path)
        .with_context(|| path.display().to_string())?
        .replace("\r\n", "\n"))
}

pub(crate) type Files = BTreeMap<String, (SystemTime, u64)>;

fn scan(dir: &Path, prefix: &str, files: &mut Files, packages: bool) -> Result<()> {
    ensure!(
        prefix.matches('/').count() < 64,
        "Directory nesting too deep"
    );
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Invalid filename"))?;
        if name.starts_with('.') {
            continue;
        }
        component(&name)?;
        let meta = entry.metadata()?;
        check(&meta).with_context(|| entry.path().display().to_string())?;
        let relative = format!("{prefix}{name}");
        if meta.is_dir() {
            scan(&entry.path(), &format!("{relative}/"), files, packages)?;
        } else if name.ends_with(".luau")
            || name.ends_with(".lua")
            || (packages && name == "package.json")
            || (!packages && name.ends_with(".luaux"))
        {
            files.insert(relative, (meta.modified()?, meta.len()));
        }
    }
    Ok(())
}

fn globs(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = if pattern.contains('/') {
            pattern.clone()
        } else {
            format!("**/{pattern}")
        };
        builder.add(GlobBuilder::new(&glob).literal_separator(true).build()?);
    }
    Ok(builder.build()?)
}

fn compile(file: &str, text: &str, config: &luaux::Config) -> Result<String> {
    if !file.ends_with(".luaux") {
        return Ok(text.to_string());
    }
    use luaux::config::BackendKind;
    crate::syntax::lower(text)
        .and_then(|source| {
            let text = &source.text;
            match config.backend {
                BackendKind::Table => luaux::compile_verified(text, &luaux::Table, config),
                BackendKind::Element => luaux::compile_verified(text, &luaux::Element, config),
            }
            .map_err(|e| source.remap(e))
        })
        .map(|(output, _warnings)| output)
        .map_err(|e| {
            let before = text.get(..e.offset).unwrap_or(text);
            let line =
                before.lines().count() + usize::from(before.ends_with('\n') || before.is_empty());
            let column = before.rsplit('\n').next().unwrap().chars().count() + 1;
            anyhow::anyhow!(
                "{file}:{line}:{column}: {} {}",
                e.message,
                e.help.unwrap_or_default()
            )
        })
}

fn script(relative: &str, file: String, source: String) -> Result<Script> {
    let stem = relative.rsplit_once('.').context("Missing extension")?.0;
    let (path, class_name) = if let Some(path) = stem.strip_suffix(".client") {
        (path, "LocalScript")
    } else if let Some(path) = stem.strip_suffix(".server") {
        (path, "Script")
    } else {
        (stem, "ModuleScript")
    };
    Ok(Script {
        path: path.strip_suffix("/init").unwrap_or(path).into(),
        class_name,
        file,
        source,
    })
}

fn validate(scripts: &mut [Script]) -> Result<()> {
    scripts.sort_by(|a, b| a.path.cmp(&b.path));
    let mut seen = HashMap::new();
    let mut size = 0;
    let mut last = "";
    for script in scripts {
        let path = script.path.as_str();
        ensure!(path != last, "Duplicate script {path}");
        last = path;
        let service = path
            .split_once('/')
            .context("Script needs a service and a name")?
            .0;
        ensure!(
            matches!(
                service,
                "ReplicatedStorage"
                    | "StarterPlayerScripts"
                    | "StarterCharacterScripts"
                    | "ServerScriptService"
            ),
            "Unsupported service {service}"
        );
        for part in path.split('/') {
            component(part)?;
        }
        for end in path.match_indices('/').map(|(i, _)| i).chain([path.len()]) {
            let name = &path[..end];
            let prior = seen.entry(name.to_lowercase()).or_insert(name);
            ensure!(*prior == name, "Case collision: {prior} and {name}");
        }
        size += script.source.len();
        ensure!(
            script.source.len() <= 1 << 20 && size <= 64 << 20 && !script.source.contains('\0'),
            "Invalid or oversized source at {path}"
        );
    }
    Ok(())
}

#[derive(Default)]
pub struct Compiler {
    settings: Option<(String, String, bool)>,
    sources: BTreeMap<String, (String, Script)>,
    dependencies: Files,
    compat: Option<String>,
    packages: Vec<Script>,
}

impl Compiler {
    // Publish a new snapshot only once every input has compiled successfully.
    pub fn compile(&mut self, root: &Path, release: bool) -> Result<Option<Project>> {
        let manifest = read(&checked(root, "kiln.toml", false)?)?;
        let config = if root.join("luaux.toml").try_exists()? {
            read(&checked(root, "luaux.toml", false)?)?
        } else {
            String::new()
        };
        let settings = (manifest, config, release);
        let dirty = self.settings.as_ref() != Some(&settings);
        let project: Manifest = toml::from_str(&settings.0).context("kiln.toml")?;
        component(&project.name)?;
        let cfg = luaux::Config::parse(&settings.1).context("luaux.toml")?;
        let input = cfg
            .build
            .input
            .as_deref()
            .unwrap_or(Path::new("src"))
            .to_str()
            .context("Invalid source directory")?;
        let src = checked(root, input, true)?;
        let include = globs(&cfg.build.include)?;
        let exclude = globs(&cfg.build.exclude)?;
        let mut files = Files::new();
        scan(&src, "", &mut files, false)?;
        let mut sources = BTreeMap::new();
        let mut changed = dirty;
        for relative in files
            .keys()
            .filter(|p| include.is_match(p) && !exclude.is_match(p))
        {
            let text = read(&src.join(relative))?;
            let file = format!("{input}/{relative}");
            let item = if let Some((_, old)) = self
                .sources
                .get(relative)
                .filter(|(s, _)| !dirty && *s == text)
            {
                old.clone()
            } else {
                changed = true;
                let output = compile(&file, &text, &cfg)?;
                script(relative, file, output)?
            };
            sources.insert(relative.clone(), (text, item));
        }
        changed |= sources.len() != self.sources.len();
        let mut dependencies = Files::new();
        let mut compat = None;
        let mut packages = None;
        if let Some(bundle) = &project.bundle {
            let dir = checked(root, &bundle.directory, true)?;
            scan(&dir, "", &mut dependencies, true)?;
            if let Some(path) = &bundle.compat {
                compat = Some(read(&checked(root, path, false)?)?)
            }
            if dirty || dependencies != self.dependencies || compat != self.compat {
                packages = Some(bundle::link(
                    bundle,
                    &dir,
                    &dependencies,
                    compat.as_deref(),
                    release,
                )?);
            }
        } else if dirty {
            packages = Some(Vec::new())
        }
        if !changed && packages.is_none() {
            return Ok(None);
        }
        let mut scripts: Vec<_> = sources.values().map(|(_, s)| s.clone()).collect();
        scripts.extend_from_slice(packages.as_ref().unwrap_or(&self.packages));
        validate(&mut scripts)?;
        if project.sourcemap && (dirty || !sources.keys().eq(self.sources.keys())) {
            write_sourcemap(
                root,
                &scripts,
                input,
                cfg.build.output.as_deref(),
                project.bundle.as_ref(),
            )?;
        }
        self.settings = Some(settings);
        self.sources = sources;
        self.dependencies = dependencies;
        self.compat = compat;
        if let Some(packages) = packages {
            self.packages = packages
        }
        Ok(Some(Project {
            name: project.name,
            scripts,
        }))
    }
}

// The LuauX language server owns the generated documents. Only record their
// locations here, so Kiln never writes a second copy of the compiled scripts.
fn write_sourcemap(
    root: &Path,
    scripts: &[Script],
    input: &str,
    output: Option<&Path>,
    bundle: Option<&Bundle>,
) -> Result<()> {
    use serde_json::{Value, json};
    use std::io::Write;
    let mut children = BTreeMap::<&str, Vec<Value>>::new();
    for (path, (class, script)) in crate::vrtx::hierarchy(scripts).into_iter().rev() {
        let file = if let Some(script) = script {
            if let Some(bundle) = bundle.filter(|_| script.file == "kiln.toml") {
                if path != bundle.target {
                    continue;
                }
                if let Some(file) = &bundle.types {
                    checked(root, file, false)?;
                }
                bundle.types.clone()
            } else if let Some(stem) = script.file.strip_suffix(".luaux") {
                let relative = stem
                    .strip_prefix(&format!("{input}/"))
                    .context("Invalid source root")?;
                Some(format!(
                    "{}/{relative}.luau",
                    output
                        .unwrap_or(Path::new(input))
                        .to_string_lossy()
                        .replace('\\', "/")
                ))
            } else {
                Some(script.file.clone())
            }
        } else {
            None
        };
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let mut node = json!({"name":name,"className":class});
        if let Some(file) = file {
            node["filePaths"] = json!([file]);
        }
        if let Some(kids) = children.remove(path) {
            node["children"] = Value::Array(kids);
        }
        children.entry(parent).or_default().push(node);
    }
    let map = json!({"name":"Game","className":"DataModel","children":children.remove("").unwrap_or_default()});
    let dest = root.join("sourcemap.json");
    let bytes = serde_json::to_vec_pretty(&map)?;
    if dest.try_exists()? {
        regular(&dest, false)?;
        if fs::read(&dest)? == bytes {
            return Ok(());
        }
    }
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(&bytes)?;
    tmp.persist(dest)?;
    Ok(())
}
