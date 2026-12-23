//! Optional project compiler. Only launch a trusted sibling of Vojo.
use crate::{engine::string, files};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

#[derive(Debug)]
pub struct BuildError(String);
impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Kiln: {}", self.0)
    }
}
impl std::error::Error for BuildError {}

pub struct Kiln {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    scripts: Option<Vec<Value>>,
}

impl Kiln {
    pub fn open(root: &Path) -> Result<Option<Self>> {
        if !root.join("kiln.toml").try_exists()? {
            return Ok(None);
        }
        let exe = std::env::current_exe()?
            .with_file_name(format!("kiln{}", std::env::consts::EXE_SUFFIX));
        Self::spawn(root, &exe).map(Some)
    }

    pub(crate) fn spawn(root: &Path, exe: &Path) -> Result<Self> {
        let mut command = Command::new(exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        command
            .arg("--vojo")
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        #[cfg(unix)]
        let spawned = crate::elevate::spawn(&mut command, false);
        #[cfg(not(unix))]
        let spawned = command.spawn();
        let mut child = spawned
            .with_context(|| format!("kiln.toml requires Kiln beside Vojo at {}", exe.display()))?;
        Ok(Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            scripts: None,
        })
    }

    pub fn snapshot(&mut self) -> Result<&[Value]> {
        self.input
            .write_all(b"snapshot\n")
            .context("Kiln disconnected")?;
        let mut line = String::new();
        self.output.by_ref().take(128 << 20).read_line(&mut line)?;
        ensure!(
            line.ends_with('\n'),
            "Incomplete or oversized Kiln response"
        );
        if line != "null\n" {
            let mut value: Value = serde_json::from_str(&line).context("Invalid Kiln response")?;
            if let Some(error) = value["error"].as_str() {
                return Err(BuildError(error.into()).into());
            }
            let scripts = value.as_array_mut().context("Expected Kiln scripts")?;
            for (index, s) in scripts.iter_mut().enumerate() {
                if s.is_null() {
                    *s = self
                        .scripts
                        .as_mut()
                        .and_then(|old| old.get_mut(index))
                        .context("Invalid Kiln snapshot reference")?
                        .take();
                    continue;
                }
                files::native_path(string(s, "path")?)?;
                files::source(string(s, "source")?)?;
                string(s, "file")?;
                ensure!(
                    matches!(
                        string(s, "class_name")?,
                        "Script" | "LocalScript" | "ModuleScript"
                    ),
                    "Invalid script class"
                );
            }
            self.scripts = Some(std::mem::take(scripts));
        }
        self.scripts
            .as_deref()
            .context("Missing initial Kiln build")
    }
}

impl Drop for Kiln {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
