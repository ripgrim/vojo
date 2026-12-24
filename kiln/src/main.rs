mod bundle;
mod declarations;
mod project;
mod roblox;
mod syntax;
#[cfg(test)]
mod syntax_tests;
mod vrtx;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use project::Compiler;
use serde_json::json;
use std::{
    fs,
    io::{self, BufRead, Write},
    path::PathBuf,
    time::Instant,
};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Kiln project directory or Roblox .rbxlx, .rbxmx, .rbxl or .rbxm file
    #[arg(default_value = ".", value_name = "INPUT")]
    project: PathBuf,
    #[command(flatten)]
    convert: roblox::Options,
    /// Compact dependencies and use stronger compression
    #[arg(long)]
    release: bool,
    /// Private line protocol for Vojo's existing watcher.
    #[arg(long, hide = true, conflicts_with = "release")]
    vojo: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    // LuauX validates generated code with a recursive Luau parser.
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || run(cli))?
        .join()
        .map_err(|_| anyhow::anyhow!("Kiln worker failed"))?
}

fn run(cli: Cli) -> Result<()> {
    let start = Instant::now();
    let root = cli.project.canonicalize().context("Cannot open input")?;
    if root.is_file() && !cli.vojo {
        return roblox::convert(&cli.project, cli.convert, cli.release);
    }
    ensure!(
        cli.convert == roblox::Options::default(),
        "Conversion options require a Roblox file"
    );
    let mut compiler = Compiler::default();
    if cli.vojo {
        let mut stdout = io::BufWriter::new(io::stdout().lock());
        let mut previous = Vec::new();
        for request in io::stdin().lock().lines() {
            ensure!(request? == "snapshot", "Unexpected Vojo request");
            match compiler.compile(&root, false) {
                Ok(Some(project)) => {
                    // A null slot reuses the exact same script at the same sorted index.
                    // Ordinary UI edits never retransmit unchanged dependency chunks.
                    let delta: Vec<_> = project
                        .scripts
                        .iter()
                        .enumerate()
                        .map(|(i, s)| (previous.get(i) != Some(s)).then_some(s))
                        .collect();
                    serde_json::to_writer(&mut stdout, &delta)?;
                    previous = project.scripts;
                }
                Ok(None) => stdout.write_all(b"null")?,
                Err(error) => {
                    serde_json::to_writer(&mut stdout, &json!({"error":format!("{error:#}")}))?
                }
            }
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
        return Ok(());
    }
    let project = compiler
        .compile(&root, cli.release)?
        .context("No initial build")?;
    let bytes = vrtx::encode(&project.scripts, cli.release)?;
    let dist = root.join("dist");
    if !dist.try_exists()? {
        fs::create_dir(&dist)?;
    }
    project::regular(&dist, true)?;
    let suffix = if cli.release { "" } else { ".dev" };
    let output = dist.join(format!("{}{suffix}.vrtx", project.name));
    let mut temp = tempfile::NamedTempFile::new_in(&dist)?;
    temp.write_all(&bytes)?;
    temp.persist(&output)?;
    println!(
        "{} scripts, {} bytes in {:.1} ms -> {}",
        project.scripts.len(),
        bytes.len(),
        start.elapsed().as_secs_f64() * 1000.0,
        output.display()
    );
    Ok(())
}
