//! The guided start: what people see when they double-click Vojo. It installs
//! and updates itself, waits for Studio, picks the folder, connects, syncs and
//! offers to connect Claude Code. Choosing the Studio window is the only step
//! that needs the person; everything else has a default they confirm with Enter.
use crate::{files, install, native, server, update};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    time::Duration,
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

/// Choices Vojo remembers so it asks each question once.
#[derive(Default, Serialize, Deserialize)]
struct Settings {
    /// Claude Code was offered (accepted or declined).
    #[serde(default)]
    claude_offered: bool,
    /// Unix seconds of the last update check.
    #[serde(default)]
    update_checked: u64,
    /// Studio project (file path or window title) to its scripts folder.
    #[serde(default)]
    folders: BTreeMap<String, PathBuf>,
}

fn settings() -> Settings {
    preferences()
        .ok()
        .and_then(|dir| std::fs::read(dir.join("settings.json")).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save(settings: &Settings) -> Result<()> {
    let dir = preferences()?;
    std::fs::create_dir_all(&dir)?;
    files::json_write(&dir, "settings.json", &json!(settings))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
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

fn yes(prompt: &str) -> Result<bool> {
    let answer = ask(prompt)?;
    Ok(answer.is_empty() || answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

/// Whether this process has the console window to itself, meaning it was
/// double-clicked rather than run from a terminal. The window closes when
/// Vojo exits, so errors must wait for Enter.
fn owns_console() -> bool {
    if std::env::var_os("VOJO_OWNS_CONSOLE").is_some() {
        return true;
    }
    #[cfg(windows)]
    {
        let mut pids = [0u32; 4];
        let count = unsafe {
            windows_sys::Win32::System::Console::GetConsoleProcessList(pids.as_mut_ptr(), 4)
        };
        count == 1
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn looks_like_project(dir: &Path) -> bool {
    dir.join(".vojo").is_dir()
        || dir.join("kiln.toml").is_file()
        || files::SERVICES.iter().any(|s| dir.join(s).is_dir())
}

/// Kiln projects compile `src` and sync its output to Studio one way.
fn compiled(root: &Path) -> bool {
    root.join("kiln.toml").is_file()
}

fn open_folder(path: &Path) {
    let opener = if cfg!(windows) { "explorer" } else { "open" };
    let _ = std::process::Command::new(opener).arg(path).spawn();
}

fn choose_root() -> Result<Option<PathBuf>> {
    let cwd = files::root(&std::env::current_dir()?)?;
    let mut options = Vec::new();
    if looks_like_project(&cwd) {
        options.push(cwd.clone());
    }
    for path in recent()?.into_iter().chain(Some(cwd.clone())) {
        if !options.contains(&path) {
            options.push(path);
        }
    }
    println!("\nScripts folder");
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
            "Folder [1] or a path (you can drag a folder here): "
        })?;
        if answer.eq_ignore_ascii_case("q") {
            return Ok(None);
        }
        if answer.eq_ignore_ascii_case("b") {
            if cfg!(windows) {
                return browse_folder();
            }
            println!("Drag a folder from Finder into this window, then press Enter.");
            continue;
        }
        let answer = if answer.is_empty() { "1" } else { &answer };
        if let Ok(n) = answer.parse::<usize>() {
            if let Some(path) = n.checked_sub(1).and_then(|i| options.get(i)) {
                return Ok(Some(path.clone()));
            }
        } else {
            // Terminals quote or backslash-escape dragged paths.
            let path = PathBuf::from(answer.trim_matches(['"', '\'']).replace("\\ ", " "));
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
/// Studio processes instead.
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

/// One open Studio editor.
struct Studio {
    pid: u32,
    title: String,
    /// Unix seconds when the process started.
    started: u64,
    /// The `.vrtx` file Studio was opened with, when its command line says.
    project: Option<PathBuf>,
}

impl Studio {
    /// A name for people: the project file, else the window title.
    fn name(&self) -> Option<String> {
        self.project
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .or_else(|| project_name(&self.title))
    }
    fn label(&self) -> String {
        self.name().unwrap_or_else(|| self.title.clone())
    }
    /// Remembers which folder belongs to this project. Studio without a project
    /// name has no key, so its folder is never guessed.
    fn key(&self) -> Option<String> {
        match &self.project {
            Some(p) => Some(format!("file:{}", p.to_string_lossy().to_lowercase())),
            None => project_name(&self.title).map(|n| format!("title:{}", n.to_lowercase())),
        }
    }
}

/// The project in a Studio window title such as `Vortex Studio - My Game*`.
fn project_name(title: &str) -> Option<String> {
    let rest = title.strip_prefix("Vortex Studio").unwrap_or(title);
    let rest = rest
        .trim_matches(|c: char| c.is_whitespace() || "-–—:|*".contains(c))
        .trim_end_matches(".vrtx")
        .trim();
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// A folder name that is valid everywhere Vojo runs.
fn folder_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(['.', ' ']).to_owned();
    if files::name(&cleaned).is_ok() {
        cleaned
    } else {
        "My Vortex Game".to_owned()
    }
}

/// The project file on Studio's command line, and when it started.
fn studio_process(pid: u32) -> (Option<PathBuf>, u64) {
    let system = sysinfo::System::new_all();
    let Some(process) = system.process(sysinfo::Pid::from_u32(pid)) else {
        return (None, 0);
    };
    let project = process.cmd().iter().map(PathBuf::from).find(|p| {
        p.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("vrtx"))
            && p.is_file()
    });
    (project, process.start_time())
}

/// "opened 5 min ago", to tell identical windows apart.
fn opened(started: u64) -> String {
    let minutes = now().saturating_sub(started) / 60;
    match minutes {
        _ if started == 0 => String::new(),
        0 => "opened just now".to_owned(),
        1..=59 => format!("opened {minutes} min ago"),
        _ if minutes < 48 * 60 => format!("opened {} h ago", minutes / 60),
        _ => format!("opened {} days ago", minutes / (24 * 60)),
    }
}

fn studios() -> Vec<Studio> {
    studio_windows()
        .into_iter()
        .map(|(pid, title)| {
            let (project, started) = studio_process(pid);
            Studio {
                pid,
                project,
                started,
                title,
            }
        })
        .collect()
}

/// Pick the Studio editor to connect to. With `wait`, keep looking until one
/// opens instead of failing.
async fn pick_studio(explicit: Option<u32>, wait: bool) -> Result<Option<Studio>> {
    let mut rows = studios();
    if let Some(pid) = explicit {
        return rows
            .into_iter()
            .find(|r| r.pid == pid)
            .map(Some)
            .with_context(|| {
                format!("PID {pid} is not an open Studio editor window; do not select Playtest")
            });
    }
    if rows.is_empty() {
        ensure!(wait, "Open your game in Vortex Studio, then run Vojo again");
        println!(
            "Waiting for Vortex Studio...\nOpen your game in Studio. Vojo continues by itself once it's open."
        );
        while rows.is_empty() {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if !studios().is_empty() {
                // Give a freshly opened window a moment to load its project.
                tokio::time::sleep(Duration::from_secs(2)).await;
                rows = studios();
            }
        }
    }
    if rows.len() == 1 {
        let row = rows.remove(0);
        println!("Studio: {}", row.label());
        return Ok(Some(row));
    }
    println!("\nMore than one Studio window is open. Pick the one with your game");
    println!("(not a Playtest window):");
    for (i, row) in rows.iter().enumerate() {
        let when = opened(row.started);
        if when.is_empty() {
            println!("  {}. {} (PID {})", i + 1, row.label(), row.pid);
        } else {
            println!("  {}. {}, {when} (PID {})", i + 1, row.label(), row.pid);
        }
    }
    loop {
        let answer = ask("Studio window number, or Q to cancel: ")?;
        if answer.eq_ignore_ascii_case("q") {
            return Ok(None);
        }
        if let Ok(n) = answer.parse::<usize>()
            && (1..=rows.len()).contains(&n)
        {
            return Ok(Some(rows.remove(n - 1)));
        }
        println!("Type one of the numbers above.");
    }
}

fn documents() -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    Some(PathBuf::from(home).join("Documents"))
}

/// The folder Vojo proposes for this Studio project, and why.
fn suggest_folder(studio: &Studio) -> Option<(PathBuf, &'static str)> {
    if let Some(folder) = studio.key().and_then(|k| settings().folders.remove(&k))
        && folder.is_dir()
    {
        return Some((folder, "used last time for this game"));
    }
    if let Ok(cwd) = std::env::current_dir()
        && looks_like_project(&cwd)
    {
        return Some((cwd, "current folder"));
    }
    // Without a project name (macOS), the last folder is the best guess.
    if studio.key().is_none()
        && let Some(last) = recent().ok().and_then(|r| r.into_iter().next())
    {
        return Some((last, "used last time"));
    }
    let name = folder_name(&studio.name().unwrap_or_default());
    Some((documents()?.join("Vojo").join(name), "new folder"))
}

fn pick_folder(explicit: Option<PathBuf>, studio: &Studio) -> Result<Option<PathBuf>> {
    if let Some(path) = explicit {
        return Ok(Some(files::root(&path)?));
    }
    let Some((folder, why)) = suggest_folder(studio) else {
        return choose_root();
    };
    println!("\nScripts folder ({why}):\n  {}", display(&folder));
    let answer = ask("Press Enter to use it, or C to choose a different folder: ")?;
    if answer.eq_ignore_ascii_case("c") {
        return choose_root();
    }
    if answer.eq_ignore_ascii_case("q") {
        return Ok(None);
    }
    std::fs::create_dir_all(&folder)
        .with_context(|| format!("Cannot create {}", display(&folder)))?;
    Ok(Some(files::root(&folder)?))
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

/// Studio-side changes in a plan. Only these need a yes: everything else
/// writes local files or nothing.
fn studio_changes(plan: &Value) -> Vec<&str> {
    plan["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| matches!(a["kind"].as_str(), Some("push" | "create_remote")))
        .filter_map(|a| a["path"].as_str())
        .collect()
}

/// How the person answers sync questions.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// `--yes`: apply without asking.
    Scripted,
    /// Ask only before Studio scripts change.
    Guided,
}

/// Preview and start watching. Returns false when the person declined.
async fn sync(ep: &server::Endpoint, root: &Path, mode: Mode) -> Result<bool> {
    let status = server::remote(ep, "sync_status", json!({})).await?;
    if status["watching"] == true {
        remember(root)?;
        println!(
            "Sync is already running. Conflicts: {}",
            status["conflict_count"]
        );
        return Ok(true);
    }
    let plan = server::remote(ep, "two_way_preview", json!({})).await?;
    println!("\n{}", preview_summary(&plan));
    let conflicts = plan["conflicts"]
        .as_array()
        .context("Invalid sync preview")?;
    if !conflicts.is_empty() {
        println!(
            "\n{} conflicts will be left unchanged (the script differs in Studio and in the folder):",
            conflicts.len()
        );
        for conflict in conflicts.iter().take(10) {
            println!(
                "  {} ({})",
                conflict["path"].as_str().unwrap_or("?"),
                conflict["kind"].as_str().unwrap_or("?")
            );
        }
        println!("Ask Claude to resolve them, or make both copies match.");
    }
    let ask_first = match mode {
        Mode::Scripted => false,
        Mode::Guided => !studio_changes(&plan).is_empty(),
    };
    if ask_first {
        let changes = studio_changes(&plan);
        if !changes.is_empty() {
            println!("\nThese scripts in Studio will be replaced or added from the folder:");
            for path in changes.iter().take(10) {
                println!("  {path}");
            }
            if changes.len() > 10 {
                println!("  ...and {} more", changes.len() - 10);
            }
        }
        let prompt = if compiled(root) {
            "\nSync Kiln output to Studio? [Y/n]: "
        } else {
            "\nStart two-way sync? [Y/n]: "
        };
        if !yes(prompt)? {
            return Ok(false);
        }
    }
    let applied = server::remote(
        ep,
        "two_way_start",
        json!({"plan_id":plan["plan_id"],"watch":true}),
    )
    .await?;
    ensure!(
        applied["watching"] == true,
        "Sync stopped: {}",
        applied["errors"]
    );
    remember(root)?;
    Ok(true)
}

/// Connect this folder's server to Studio, starting one if needed. Returns the
/// endpoint and whether this call started the server.
async fn connect(root: &Path, pid: u32, guided: bool) -> Result<(server::Endpoint, bool)> {
    if let Some(ep) = server::running(root).await {
        let stale = guided
            && server::version(&ep)
                .await
                .is_some_and(|v| v != env!("CARGO_PKG_VERSION"));
        if stale {
            println!("Restarting background sync with this version of Vojo...");
            server::stop(root).await?;
            for _ in 0..40 {
                if server::running(root).await.is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        } else {
            let status = server::remote(&ep, "sync_status", json!({})).await?;
            let other = !status["pid"].is_null() && status["pid"] != pid;
            if other && !guided {
                anyhow::bail!(
                    "This folder is connected to another Studio process; stop Vojo first"
                );
            }
            let broken = status["last_error"].is_string() && status["watching"] != true;
            if broken {
                println!(
                    "Previous sync stopped: {}",
                    status["last_error"].as_str().unwrap_or("")
                );
            }
            if other || broken {
                server::remote(&ep, "studio_disconnect", json!({})).await?;
            }
            if other || broken || status["connected"] != true {
                with_progress(server::remote(&ep, "studio_connect", json!({"pid":pid}))).await?;
            }
            return Ok((ep, false));
        }
    }
    if crate::launch::needs_password() {
        println!(
            "\nmacOS will ask for your Mac password next. Its window says a script started\nby \"vojo\" wants administrator access: that is Vojo connecting to Studio.\nmacOS only lets an administrator connect one app to another. Type your\npassword and click Allow Access."
        );
    }
    let ep = with_progress(server::background(root, Some(pid))).await?;
    Ok((ep, true))
}

/// Run a connection step, printing progress while Studio is verified.
async fn with_progress<T>(work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    println!(
        "\nConnecting to Studio...\nThe first time Vojo sees a Studio version, it runs a safety check that\ncan take a few minutes. Extra Studio windows may open and close by themselves;\nleave them alone."
    );
    let ticker = tokio::spawn(async {
        let start = std::time::Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let s = start.elapsed().as_secs();
            println!("  Still working ({}m {:02}s)...", s / 60, s % 60);
        }
    });
    let result = work.await;
    ticker.abort();
    result
}

/// Install onto this computer and offer updates. May relaunch the installed
/// copy, in which case this process exits with its result.
async fn maintain() {
    if std::env::var_os("VOJO_RELAUNCHED").is_some() {
        return;
    }
    let mut relaunch = false;
    if !install::running_installed() {
        // An incomplete download still runs; it just isn't installed.
        if let Ok(changed) = install::install_quietly() {
            if changed {
                println!(
                    "{}",
                    if cfg!(windows) {
                        "Installed Vojo. Next time, open it from the Start menu."
                    } else {
                        "Installed Vojo. Next time, open it from Spotlight: type Vojo."
                    }
                );
            }
            relaunch = true;
        }
    }
    let mut prefs = settings();
    if now().saturating_sub(prefs.update_checked) >= 24 * 60 * 60 {
        prefs.update_checked = now();
        let _ = save(&prefs);
        if let Some(version) = update::available().await {
            println!(
                "\nVojo {version} is available (you have {}).",
                env!("CARGO_PKG_VERSION")
            );
            if yes("Update now? [Y/n]: ").unwrap_or(false) {
                match update::run().await {
                    Ok(()) => relaunch = true,
                    Err(e) => println!("Update failed: {e:#}\nContinuing with this version."),
                }
            }
        }
    }
    if relaunch && let Ok(exe) = install::install_dir().map(|d| d.join(install::EXE)) {
        let mut command = std::process::Command::new(exe);
        command
            .args(std::env::args_os().skip(1))
            .env("VOJO_RELAUNCHED", "1");
        if owns_console() {
            command.env("VOJO_OWNS_CONSOLE", "1");
        }
        if let Ok(status) = command.status() {
            std::process::exit(status.code().unwrap_or(1));
        }
    }
}

/// When Vojo is already syncing, show that first. Returns a folder to
/// reconnect, `Some(None)` to set up another project, or `None` to quit.
async fn running_projects() -> Result<Option<Option<PathBuf>>> {
    let mut rows = Vec::new();
    for root in recent().unwrap_or_default() {
        if let Some(ep) = server::running(&root).await
            && let Ok(status) = server::remote(&ep, "sync_status", json!({})).await
        {
            rows.push((root, status));
        }
    }
    if rows.is_empty() {
        return Ok(Some(None));
    }
    println!("Vojo is running in the background:");
    for (root, status) in &rows {
        let state = if status["watching"] == true {
            match status["conflict_count"].as_u64().unwrap_or(0) {
                0 => "syncing with Studio".to_owned(),
                n => format!("syncing, {n} conflicts waiting"),
            }
        } else if let Some(error) = status["last_error"].as_str() {
            format!("stopped: {error}")
        } else {
            "not syncing".to_owned()
        };
        println!("  {}\n    {state}", display(root));
    }
    let stopped = rows.iter().find(|(_, s)| s["watching"] != true);
    println!();
    if let Some((root, _)) = stopped {
        println!("  Enter  Reconnect {}", display(root));
    } else {
        println!("  Enter  Keep syncing and close this window");
    }
    println!("  O      Open the folder\n  S      Stop syncing\n  N      Sync a different game");
    loop {
        let answer = ask("> ")?.to_ascii_lowercase();
        match answer.as_str() {
            "" => return Ok(stopped.map(|(root, _)| Some(root.clone()))),
            "o" => {
                open_folder(&rows[0].0);
                return Ok(None);
            }
            "s" => {
                for (root, _) in &rows {
                    server::stop(root).await?;
                }
                println!("Stopped. Your files and Studio are left as they are.");
                return Ok(None);
            }
            "n" => return Ok(Some(None)),
            _ => println!("Press Enter, or type O, S or N."),
        }
    }
}

fn find_claude() -> Option<&'static str> {
    let candidates: &[&str] = if cfg!(windows) {
        &["claude", "claude.cmd"]
    } else {
        &["claude"]
    };
    candidates.iter().copied().find(|c| {
        std::process::Command::new(c)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Register Vojo with Claude Code once, for every project. `vojo mcp` finds
/// the project from Claude's working folder, else the most recent one.
fn register_claude(claude: &str) -> Result<()> {
    let exe = install::preferred_exe()?;
    let quiet = || std::process::Stdio::null();
    let _ = std::process::Command::new(claude)
        .args(["mcp", "remove", "--scope", "user", "vojo"])
        .stdin(quiet())
        .stdout(quiet())
        .stderr(quiet())
        .status();
    let output = std::process::Command::new(claude)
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
        .arg("mcp")
        .stdin(quiet())
        .output()
        .context("Could not run Claude Code")?;
    ensure!(
        output.status.success(),
        "Claude Code did not accept the registration: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

fn offer_claude() {
    let mut prefs = settings();
    if prefs.claude_offered {
        return;
    }
    let Some(claude) = find_claude() else { return };
    println!(
        "\nClaude Code is installed. Connecting it lets Claude read and edit your game's scripts."
    );
    let accepted = yes("Connect Claude Code? [Y/n]: ").unwrap_or(false);
    prefs.claude_offered = true;
    let _ = save(&prefs);
    if accepted {
        match register_claude(claude) {
            Ok(()) => println!("Connected. Start a new Claude Code session to use Vojo."),
            Err(e) => println!("Could not connect Claude Code: {e:#}"),
        }
    }
}

fn finish(root: &Path) -> Result<()> {
    if compiled(root) {
        println!(
            "\nAll set. Kiln builds this project and Vojo sends the result to Studio:\n  {}\n\n\
             - Edit scripts under src. Each save rebuilds and updates Studio.\n\
             - Vojo's messages appear in Studio's Output pane. Save in Studio as usual.\n\
             - Autocomplete: set sourcemap = true in kiln.toml and Kiln keeps\n  \
               sourcemap.json up to date for luau-lsp.\n\
             - Sync keeps running after you close this window. Open Vojo again to\n  \
               check on it or stop it.\n",
            display(root)
        );
    } else {
        println!(
            "\nAll set. Studio and this folder now stay in sync:\n  {}\n\n\
             - Edit scripts in this folder or in Studio. Changes show up on the other side.\n\
             - Vojo's messages appear in Studio's Output pane. Save in Studio as usual.\n\
             - Autocomplete: install the luau-lsp extension in your editor.\n  \
               Vojo keeps sourcemap.json up to date, so it knows your game's parts.\n\
             - Sync keeps running after you close this window. Open Vojo again to\n  \
               check on it or stop it.\n",
            display(root)
        );
    }
    if ask("Press Enter to close, or O to open the folder: ")?.eq_ignore_ascii_case("o") {
        open_folder(root);
    }
    Ok(())
}

/// Plain-language advice for the errors people actually hit.
fn advice(message: &str) -> &'static str {
    if message.contains("Frida could not attach") && cfg!(target_os = "macos") {
        "macOS blocked Vojo from connecting to Studio. Open Vojo again and enter an\nadministrator's Mac password when asked."
    } else if message.contains("cancelled the password prompt")
        || message.contains("password prompt closed")
    {
        "Vojo needs your Mac password to connect to Studio. Open Vojo again when\nyou're ready."
    } else if message.contains("did not accept the password") {
        "macOS did not accept that password. Connecting needs the password of an\nadministrator account on this Mac. Open Vojo again to retry."
    } else if message.contains("owns this Studio process") {
        "Another Vojo is already syncing that Studio window. Open Vojo again and\nchoose Stop, or pick a different window."
    } else if message.contains("No editable Studio project") {
        "Studio has no game open yet. Open your game (not the start screen), then\nopen Vojo again."
    } else if message.contains("connection refused") || message.contains("unverified") {
        "Vojo doesn't support this Studio version yet. Your game was not changed.\nVojo checks for updates each day; try again after the next release."
    } else if message.contains("Input closed") {
        "Nothing was changed."
    } else {
        "Your files and Studio were not changed by this step. Open Vojo again to retry."
    }
}

/// `vojo` with no arguments, and `vojo start`.
pub async fn start(folder: Option<PathBuf>, pid: Option<u32>, yes: bool) -> Result<()> {
    ensure!(
        !yes || (folder.is_some() && pid.is_some()),
        "--yes requires a folder and --pid"
    );
    if yes {
        return scripted(folder.unwrap(), pid.unwrap()).await;
    }
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "Run vojo in a terminal, or use: vojo start <folder> --pid <editor-pid> --yes"
    );
    let owned = owns_console();
    if let Err(error) = guided(folder, pid).await {
        let message = format!("{error:#}");
        println!("\nVojo couldn't finish: {message}\n{}", advice(&message));
        if owned {
            let _ = ask("\nPress Enter to close.");
        }
        std::process::exit(1);
    }
    Ok(())
}

async fn guided(folder: Option<PathBuf>, pid: Option<u32>) -> Result<()> {
    if std::env::var_os("VOJO_RELAUNCHED").is_none() {
        println!("Vojo {}\n", env!("CARGO_PKG_VERSION"));
    }
    maintain().await;
    let mut folder = folder;
    if folder.is_none() && pid.is_none() {
        match running_projects().await? {
            None => return Ok(()),
            Some(reconnect) => folder = reconnect,
        }
    }
    let Some(studio) = pick_studio(pid, true).await? else {
        return Ok(());
    };
    let Some(root) = pick_folder(folder, &studio)? else {
        return Ok(());
    };
    let (ep, created) = connect(&root, studio.pid, true).await?;
    let synced = sync(&ep, &root, Mode::Guided).await;
    if created && !matches!(synced, Ok(true)) {
        let _ = server::stop(&root).await;
    }
    if !synced? {
        println!("Nothing was changed.");
        return Ok(());
    }
    if let Some(key) = studio.key() {
        let mut prefs = settings();
        prefs.folders.insert(key, root.clone());
        let _ = save(&prefs);
    }
    offer_claude();
    finish(&root)
}

/// `vojo start <folder> --pid <pid> --yes`, for scripts and tests: no
/// installs, update checks or questions.
async fn scripted(folder: PathBuf, pid: u32) -> Result<()> {
    println!("Vojo {}", env!("CARGO_PKG_VERSION"));
    let root = files::root(&folder)?;
    println!("Folder: {}", display(&root));
    let (ep, created) = match server::running(&root).await {
        Some(ep) => {
            let status = server::remote(&ep, "sync_status", json!({})).await?;
            ensure!(
                status["pid"].is_null() || status["pid"] == pid,
                "This folder is connected to another Studio process; stop Vojo first"
            );
            if status["last_error"].is_string() && status["watching"] != true {
                server::remote(&ep, "studio_disconnect", json!({})).await?;
                server::remote(&ep, "studio_connect", json!({"pid":pid})).await?;
            } else if status["connected"] != true {
                server::remote(&ep, "studio_connect", json!({"pid":pid})).await?;
            }
            (ep, false)
        }
        None => {
            pick_studio(Some(pid), false).await?;
            println!("Connecting to Studio...");
            if crate::launch::needs_password() {
                println!("macOS will ask for your Mac password; click Allow Access.");
            }
            (server::background(&root, Some(pid)).await?, true)
        }
    };
    let result = sync(&ep, &root, Mode::Scripted).await;
    if created && !matches!(result, Ok(true)) {
        let _ = server::stop(&root).await;
    }
    result?;
    println!(
        "\n{} in the background.",
        if compiled(&root) {
            "Syncing Kiln output to Studio"
        } else {
            "Syncing both ways"
        }
    );
    Ok(())
}

pub fn setup(_client: Client, _explicit: Option<PathBuf>) -> Result<()> {
    let claude = find_claude().context(
        "Claude Code isn't installed. Install it from https://claude.com/claude-code, then open Vojo again",
    )?;
    register_claude(claude)?;
    let mut prefs = settings();
    prefs.claude_offered = true;
    let _ = save(&prefs);
    println!("Claude Code is connected. Start a new Claude Code session and check /mcp.");
    Ok(())
}

/// Human-readable `vojo status`.
pub fn describe_status(root: &Path, status: &Value) -> String {
    let mut lines = vec![format!("Folder: {}", display(root))];
    lines.push(if status["watching"] == true {
        format!(
            "Syncing with Studio (PID {}).",
            status["pid"].as_u64().unwrap_or(0)
        )
    } else if status["connected"] == true {
        "Connected to Studio, but not syncing.".to_owned()
    } else {
        "Not connected to Studio.".to_owned()
    });
    if let Some(error) = status["last_error"].as_str() {
        lines.push(format!("Last problem: {error}"));
    }
    match status["conflict_count"].as_u64().unwrap_or(0) {
        0 => {}
        n => lines.push(format!(
            "{n} conflicts waiting. Ask Claude to resolve them."
        )),
    }
    lines.join("\n")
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
    #[test]
    fn only_studio_writes_need_a_yes() {
        let local = json!({"actions":[{"kind":"create_local","path":"A"},{"kind":"pull","path":"B"},{"kind":"adopt","path":"C"}]});
        assert!(studio_changes(&local).is_empty());
        let studio =
            json!({"actions":[{"kind":"push","path":"A"},{"kind":"create_remote","path":"B"}]});
        assert_eq!(studio_changes(&studio), ["A", "B"]);
    }
    #[test]
    fn names_projects_from_window_titles() {
        assert_eq!(
            project_name("Vortex Studio - My Game*").as_deref(),
            Some("My Game")
        );
        assert_eq!(
            project_name("Vortex Studio — Obby.vrtx").as_deref(),
            Some("Obby")
        );
        assert_eq!(project_name("Vortex Studio"), None);
        assert_eq!(folder_name("A/B: C?"), "A B  C");
        assert_eq!(folder_name("con"), "My Vortex Game");
        assert_eq!(folder_name(""), "My Vortex Game");
    }
    #[test]
    fn advice_explains_common_failures() {
        assert!(advice("Another Vojo server owns this Studio process").contains("Stop"));
        assert!(advice("connection refused (contract x)").contains("Studio version"));
        assert!(advice("anything else").contains("retry"));
        assert!(
            advice("You cancelled the password prompt, so Vojo did not connect").contains("ready")
        );
    }
}
