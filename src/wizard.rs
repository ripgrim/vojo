use crate::{files, native, server};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, clap::ValueEnum)]
pub enum Client {
    Claude,
}

fn preferences() -> Result<PathBuf> {
    Ok(crate::platform::local_data()?.join("Vojo"))
}

fn recent() -> Result<Vec<PathBuf>> {
    let path = preferences()?.join("projects.json");
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice::<Vec<PathBuf>>(&bytes)?
            .into_iter()
            .filter(|p| p.is_dir())
            .collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn remember(root: &Path) -> Result<()> {
    let mut projects = recent()?;
    projects.retain(|p| {
        !p.to_string_lossy()
            .eq_ignore_ascii_case(&root.to_string_lossy())
    });
    projects.insert(0, root.to_owned());
    projects.truncate(8);
    let dir = preferences()?;
    std::fs::create_dir_all(&dir)?;
    files::json_write(&dir, "projects.json", &json!(projects))
}

pub fn default_root(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(root) = explicit {
        return files::root(&root);
    }
    let cwd = std::env::current_dir()?;
    if cwd.join(".vojo").is_dir() || cwd.join("kiln.toml").is_file() {
        return files::root(&cwd);
    }
    files::root(&recent()?.first().cloned().unwrap_or(cwd))
}

fn display(path: &Path) -> String {
    path.to_string_lossy()
        .strip_prefix(r"\\?\")
        .unwrap_or(&path.to_string_lossy())
        .to_owned()
}

fn ask(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    ensure!(
        io::stdin().read_line(&mut line)? != 0,
        "Input closed; no further changes applied"
    );
    Ok(line.trim().to_owned())
}

fn choose_root() -> Result<Option<PathBuf>> {
    let cwd = files::root(&std::env::current_dir()?)?;
    let mut options = Vec::new();
    if cwd.join(".vojo").is_dir()
        || cwd.join("kiln.toml").is_file()
        || files::SERVICES.iter().any(|s| cwd.join(s).is_dir())
    {
        options.push(cwd.clone());
    }
    for path in recent()?.into_iter().chain(Some(cwd.clone())) {
        if !options.contains(&path) {
            options.push(path);
        }
    }
    println!("\nLocal scripts");
    for (i, path) in options.iter().enumerate() {
        println!(
            "  {}. {}{}",
            i + 1,
            display(path),
            if path == &cwd {
                " (current folder)"
            } else {
                ""
            }
        );
    }
    if cfg!(windows) {
        println!("  B. Browse for a folder (or create one)");
    }
    println!("  Q. Cancel");
    loop {
        let answer = ask(if cfg!(windows) {
            "Folder [1], B, or a path: "
        } else {
            "Folder [1] or a path: "
        })?;
        if answer.eq_ignore_ascii_case("q") {
            return Ok(None);
        }
        if answer.eq_ignore_ascii_case("b") {
            if cfg!(windows) {
                return browse_folder();
            }
            println!("Folder browsing is not available on macOS; type a folder path.");
            continue;
        }
        let answer = if answer.is_empty() { "1" } else { &answer };
        if let Ok(n) = answer.parse::<usize>() {
            if let Some(path) = n.checked_sub(1).and_then(|i| options.get(i)) {
                return Ok(Some(path.clone()));
            }
        } else {
            let path = PathBuf::from(answer.trim_matches('"'));
            if path.is_dir() {
                return Ok(Some(files::root(&path)?));
            }
        }
        println!(
            "{}",
            if cfg!(windows) {
                "Choose a listed number, B, or an existing folder path."
            } else {
                "Choose a listed number or an existing folder path."
            }
        );
    }
}

#[cfg(not(windows))]
fn browse_folder() -> Result<Option<PathBuf>> {
    Err(crate::platform::unsupported("The folder picker"))
}

#[cfg(windows)]
fn browse_folder() -> Result<Option<PathBuf>> {
    // The Windows folder dialog runs on its own STA thread; no terminal UI runtime.
    std::thread::spawn(|| -> Result<Option<PathBuf>> {
        use windows_sys::Win32::{System::Com::*, UI::Shell::*};
        unsafe {
            ensure!(
                CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) >= 0,
                "Cannot open folder picker"
            );
            let title: Vec<u16> = "Choose the folder for your local scripts\0"
                .encode_utf16()
                .collect();
            let mut name = [0u16; 260];
            let info = BROWSEINFOW {
                pszDisplayName: name.as_mut_ptr(),
                lpszTitle: title.as_ptr(),
                ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
                ..std::mem::zeroed()
            };
            let selected = SHBrowseForFolderW(&info);
            if selected.is_null() {
                CoUninitialize();
                return Ok(None);
            }
            let mut path = [0u16; 260];
            let found = SHGetPathFromIDListW(selected, path.as_mut_ptr());
            CoTaskMemFree(selected.cast());
            CoUninitialize();
            ensure!(found != 0, "Choose a local filesystem folder");
            let end = path.iter().position(|c| *c == 0).unwrap_or(path.len());
            Ok(Some(files::root(Path::new(&String::from_utf16_lossy(
                &path[..end],
            )))?))
        }
    })
    .join()
    .map_err(|_| anyhow::anyhow!("Folder picker failed"))?
}

/// macOS has no portable window enumeration without extra permissions; list
/// Studio processes instead. Attaching stays refused until the port is verified.
#[cfg(not(windows))]
fn studio_windows() -> Vec<(u32, String)> {
    let mut rows: Vec<(u32, String)> = native::processes()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["pid"].as_u64()? as u32, "Vortex Studio".to_owned())))
        .collect();
    rows.sort();
    rows
}

#[cfg(windows)]
fn studio_windows() -> Vec<(u32, String)> {
    use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};
    unsafe extern "system" fn collect(window: HWND, data: LPARAM) -> windows_sys::core::BOOL {
        unsafe {
            if IsWindowVisible(window) == 0 {
                return 1;
            }
            let rows = &mut *(data as *mut Vec<(u32, String)>);
            let mut pid = 0;
            GetWindowThreadProcessId(window, &mut pid);
            let mut title = [0u16; 512];
            let len = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
            if len > 0 {
                rows.push((pid, String::from_utf16_lossy(&title[..len as usize])));
            }
            1
        }
    }
    let mut windows: Vec<(u32, String)> = Vec::new();
    unsafe {
        EnumWindows(Some(collect), &mut windows as *mut _ as isize);
    }
    let processes = native::processes();
    windows.retain(|(pid, title)| {
        title.starts_with("Vortex Studio")
            && processes
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["pid"] == *pid)
    });
    windows.sort();
    windows.dedup_by_key(|r| r.0);
    windows
}

fn choose_pid(explicit: Option<u32>) -> Result<Option<u32>> {
    let rows = studio_windows();
    if let Some(pid) = explicit {
        ensure!(
            rows.iter().any(|r| r.0 == pid),
            "PID {pid} is not an open Studio editor window; do not select Playtest"
        );
        return Ok(Some(pid));
    }
    ensure!(
        !rows.is_empty(),
        "Open your project in Vortex Studio, then run Vojo again"
    );
    if rows.len() == 1 {
        println!("Studio: {} (PID {})", rows[0].1, rows[0].0);
        return Ok(Some(rows[0].0));
    }
    println!("\nStudio windows");
    for (i, (pid, title)) in rows.iter().enumerate() {
        println!("  {}. {title} (PID {pid})", i + 1);
    }
    loop {
        let answer = ask("Studio number, or Q to cancel: ")?;
        if answer.eq_ignore_ascii_case("q") {
            return Ok(None);
        }
        if let Ok(n) = answer.parse::<usize>()
            && let Some(row) = n.checked_sub(1).and_then(|i| rows.get(i))
        {
            return Ok(Some(row.0));
        }
        println!("Choose one of the listed windows.");
    }
}

pub fn preview_summary(plan: &Value) -> String {
    let mut counts = std::collections::BTreeMap::<&str, usize>::new();
    for action in plan["actions"].as_array().into_iter().flatten() {
        let label = match action["kind"].as_str().unwrap_or("") {
            "create_local" => "create local files",
            "create_remote" => "create Studio scripts",
            "pull" => "update local files",
            "push" => "update Studio scripts",
            "adopt" => "already match",
            "forget" => "removed on both sides",
            _ => "other",
        };
        *counts.entry(label).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(label, count)| format!("  {count} {label}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub async fn start(folder: Option<PathBuf>, pid: Option<u32>, yes: bool) -> Result<()> {
    ensure!(
        !yes || (folder.is_some() && pid.is_some()),
        "--yes requires a folder and --pid"
    );
    ensure!(
        yes || (io::stdin().is_terminal() && io::stdout().is_terminal()),
        "Run vojo in a terminal, or use: vojo start <folder> --pid <editor-pid> --yes"
    );
    println!("Vojo {}", env!("CARGO_PKG_VERSION"));
    let root = match folder {
        Some(path) => files::root(&path)?,
        None => match choose_root()? {
            Some(path) => path,
            None => return Ok(()),
        },
    };
    println!("Folder: {}", display(&root));
    let compiled = root.join("kiln.toml").try_exists()?;
    let existing = server::running(&root).await;
    let mut created = false;
    let ep = if let Some(ep) = existing {
        let status = server::remote(&ep, "sync_status", json!({})).await?;
        if let Some(pid) = pid {
            ensure!(
                status["pid"].is_null() || status["pid"] == pid,
                "This folder is connected to another Studio process; stop Vojo first"
            );
        }
        if status["last_error"].is_string() && status["watching"] != true {
            println!(
                "Previous sync stopped: {}",
                status["last_error"].as_str().unwrap()
            );
            let Some(pid) = choose_pid(pid)? else {
                return Ok(());
            };
            server::remote(&ep, "studio_disconnect", json!({})).await?;
            server::remote(&ep, "studio_connect", json!({"pid":pid})).await?;
        } else if status["connected"] != true {
            let Some(pid) = choose_pid(pid)? else {
                return Ok(());
            };
            server::remote(&ep, "studio_connect", json!({"pid":pid})).await?;
        }
        ep
    } else {
        let Some(pid) = choose_pid(pid)? else {
            return Ok(());
        };
        println!("Connecting to Studio...");
        let ep = server::background(&root, Some(pid)).await?;
        created = true;
        ep
    };
    let result = async {
        let status = server::remote(&ep, "sync_status", json!({})).await?;
        if status["watching"] == true {
            remember(&root)?;
            println!("Sync is already running. Conflicts: {}", status["conflict_count"]);
            return Ok(true);
        }
        let plan = server::remote(&ep, "two_way_preview", json!({})).await?;
        println!("\n{}", preview_summary(&plan));
        let conflicts = plan["conflicts"].as_array().context("Invalid sync preview")?;
        if !conflicts.is_empty() {
            println!("\n{} conflicts will be left unchanged:", conflicts.len());
            for conflict in conflicts.iter().take(10) {
                println!("  {} ({})", conflict["path"].as_str().unwrap_or("?"), conflict["kind"].as_str().unwrap_or("?"));
            }
            println!("Use Claude to review and resolve them.");
        }
        if !yes {
            let answer = ask(if compiled { "\nSync Kiln output to Studio? [Y/n]: " } else { "\nStart two-way sync? [Y/n]: " })?;
            if !answer.is_empty() && !answer.eq_ignore_ascii_case("y") && !answer.eq_ignore_ascii_case("yes") { return Ok(false); }
        }
        let applied = server::remote(&ep, "two_way_start", json!({"plan_id":plan["plan_id"],"watch":true})).await?;
        ensure!(applied["watching"] == true, "Sync stopped: {}", applied["errors"]);
        remember(&root)?;
        let mode = if compiled { "Syncing Kiln output to Studio" } else { "Syncing both ways" };
        println!("\n{mode} in the background. You can close this terminal.\nEvents appear in Studio's Output pane. Save your project in Studio.\n\nClaude Code: vojo setup claude\nStatus:      vojo status\nStop:        vojo stop");
        Ok::<bool, anyhow::Error>(true)
    }.await;
    if created && !matches!(result, Ok(true)) {
        let _ = server::stop(&root).await;
    }
    result.map(|_| ())
}

pub fn setup(_client: Client, explicit: Option<PathBuf>) -> Result<()> {
    let root = default_root(explicit)?;
    ensure!(
        root.join(".vojo").is_dir(),
        "Start Vojo for this project first"
    );
    let exe = std::env::current_exe()?;
    let status = std::process::Command::new("claude")
        .args([
            "mcp",
            "add",
            "--transport",
            "stdio",
            "--scope",
            "user",
            "vojo",
            "--",
        ])
        .arg(&exe)
        .args(["mcp", "--root"])
        .arg(&root)
        .status()
        .context("Could not run Claude Code. Install its CLI, then run vojo setup claude again")?;
    ensure!(
        status.success(),
        "Claude registration failed. If vojo already exists, remove that entry with claude mcp remove --scope user vojo, then retry"
    );
    println!(
        "Claude Code is configured for {}. Start a new Claude session and check /mcp.",
        display(&root)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_separates_source_directions_and_conflicts() {
        let plan = json!({"actions":[{"kind":"create_local"},{"kind":"create_remote"},{"kind":"pull"},{"kind":"push"},{"kind":"adopt"}], "conflicts":[{"kind":"both_changed"}]});
        let summary = preview_summary(&plan);
        for label in [
            "create local files",
            "create Studio scripts",
            "update local files",
            "update Studio scripts",
            "already match",
        ] {
            assert!(summary.contains(label));
        }
        assert_eq!(summary.lines().count(), 5);
    }
}
