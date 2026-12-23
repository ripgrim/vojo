use anyhow::{Context, Result, ensure};
use std::{fs, path::Path};
#[cfg(windows)]
use windows_sys::Win32::{Foundation::*, System::Registry::*, UI::WindowsAndMessaging::*};

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

#[cfg(windows)]
fn append_path(existing: &str, directory: &str) -> String {
    if existing.split(';').any(|p| {
        p.trim()
            .trim_matches('"')
            .replace('/', "\\")
            .trim_end_matches('\\')
            .eq_ignore_ascii_case(directory.replace('/', "\\").trim_end_matches('\\'))
    }) {
        existing.to_owned()
    } else if existing.is_empty() {
        directory.to_owned()
    } else {
        format!("{};{directory}", existing.trim_end_matches(';'))
    }
}

#[cfg(windows)]
fn user_path() -> Result<(String, u32)> {
    let mut size = 0;
    let mut kind = REG_EXPAND_SZ;
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide("Environment").as_ptr(),
            wide("Path").as_ptr(),
            flags,
            &mut kind,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok((String::new(), REG_EXPAND_SZ));
    }
    ensure!(
        status == ERROR_SUCCESS,
        "Cannot read user PATH (Windows error {status})"
    );
    let mut bytes = vec![0u16; size as usize / 2 + 1];
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide("Environment").as_ptr(),
            wide("Path").as_ptr(),
            flags,
            &mut kind,
            bytes.as_mut_ptr().cast(),
            &mut size,
        )
    };
    ensure!(
        status == ERROR_SUCCESS,
        "Cannot read user PATH (Windows error {status})"
    );
    let end = bytes.iter().position(|n| *n == 0).unwrap_or(bytes.len());
    Ok((String::from_utf16(&bytes[..end])?, kind))
}

/// The executable's name inside a release archive and an installation.
#[cfg(windows)]
pub(crate) const EXE: &str = "vojo.exe";
#[cfg(not(windows))]
pub(crate) const EXE: &str = "vojo";
#[cfg(windows)]
const NATIVE_BUILD: &str = "native-build.json";
#[cfg(not(windows))]
const NATIVE_BUILD: &str = "native-build-macos-arm64.json";

/// Where `vojo install` puts the release: `%LOCALAPPDATA%\Programs\Vojo` on
/// Windows and `~/.local/share/vojo` on macOS.
pub(crate) fn install_dir() -> Result<std::path::PathBuf> {
    #[cfg(windows)]
    {
        Ok(crate::platform::local_data()?.join("Programs").join("Vojo"))
    }
    #[cfg(not(windows))]
    {
        Ok(home()?.join(".local/share/vojo"))
    }
}
#[cfg(not(windows))]
fn home() -> Result<std::path::PathBuf> {
    Ok(std::path::PathBuf::from(
        std::env::var_os("HOME").context("HOME is missing")?,
    ))
}

#[cfg(windows)]
const KILN: &str = "kiln.exe";
#[cfg(unix)]
const KILN: &str = "kiln";

fn release_files(from: &Path) -> Result<Vec<std::path::PathBuf>> {
    let files = [
        EXE,
        KILN,
        "LICENSE",
        "THIRD-PARTY-NOTICES",
        NATIVE_BUILD,
        "RUST-LICENSES.json",
        "licenses/Frida-wxWindows.txt",
        "licenses/LGPL-2.0.txt",
    ];
    for file in files {
        ensure!(
            from.join(file).is_file(),
            "Missing {file}. Extract the full Vojo release ZIP before running install"
        );
    }
    let mut result: Vec<std::path::PathBuf> = files.iter().map(std::path::PathBuf::from).collect();
    for entry in std::fs::read_dir(from.join("licenses"))? {
        let entry = entry?;
        ensure!(entry.file_type()?.is_file(), "Unexpected license entry");
        let path = std::path::PathBuf::from("licenses").join(entry.file_name());
        if !result.contains(&path) {
            result.push(path);
        }
    }
    Ok(result)
}

fn replace(source: &Path, target: &Path) -> Result<()> {
    let parent = target.parent().context("Missing installation directory")?;
    let stage = tempfile::Builder::new()
        .prefix(".vojo-update-")
        .tempdir_in(parent)?;
    let staged = stage.path().join("new");
    fs::copy(source, &staged)?;
    ensure!(
        fs::read(source)? == fs::read(&staged)?,
        "Staged file hash differs"
    );
    // rename(2) replaces the target atomically and a running vojo keeps its
    // inode, so Unix never leaves the installed path empty.
    #[cfg(unix)]
    {
        fs::rename(&staged, target)?;
        Ok(())
    }
    #[cfg(windows)]
    replace_with_backup(&staged, target)
}

#[cfg(windows)]
fn replace_with_backup(staged: &Path, target: &Path) -> Result<()> {
    let parent = target.parent().context("Missing installation directory")?;
    let backup = parent.join(format!(".vojo-old-{}", uuid::Uuid::new_v4()));
    let existed = target.exists();
    if existed {
        fs::rename(target, &backup)
            .context("Cannot move installed file; close Vojo clients and retry")?;
    }
    if let Err(error) = fs::rename(staged, target) {
        if existed {
            fs::rename(&backup, target).context("Update failed and backup restoration failed")?;
        }
        return Err(error.into());
    }
    if existed && fs::remove_file(&backup).is_err() {
        // Windows retains a running executable until all its users exit.
        use std::os::windows::ffi::OsStrExt;
        let path: Vec<_> = backup.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                path.as_ptr(),
                std::ptr::null(),
                windows_sys::Win32::Storage::FileSystem::MOVEFILE_DELAY_UNTIL_REBOOT,
            );
        }
    }
    Ok(())
}

fn needs_copy(source: &Path, dest: &Path) -> Result<bool> {
    ensure!(!dest.is_dir(), "Expected a file at {}", dest.display());
    if !dest.is_file() {
        return Ok(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(source)?.permissions().mode() & 0o111
            != fs::metadata(dest)?.permissions().mode() & 0o111
        {
            return Ok(true);
        }
    }
    Ok(fs::read(source)? != fs::read(dest)?)
}

// Both install and update validate the complete bundle before touching either tool.
pub(crate) fn copy_release(from: &Path, to: &Path) -> Result<bool> {
    let files = release_files(from)?;
    for tool in [KILN, EXE] {
        ensure!(fs::metadata(from.join(tool))?.len() > 0, "Empty {tool}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                fs::metadata(from.join(tool))?.permissions().mode() & 0o100 != 0,
                "{tool} is not executable"
            );
        }
    }
    let kiln = to.join(KILN);
    let vojo = to.join(EXE);
    let update_kiln = needs_copy(&from.join(KILN), &kiln)?;
    let update_vojo = needs_copy(&from.join(EXE), &vojo)?;
    fs::create_dir_all(to.join("licenses"))?;
    for file in files {
        if file == Path::new(EXE) || file == Path::new(KILN) {
            continue;
        }
        let source = from.join(&file);
        let dest = to.join(&file);
        if needs_copy(&source, &dest)? {
            replace(&source, &dest)?;
        }
    }
    // Swap Vojo last. Keep a rollback copy only when changing both executables.
    let backup = if update_kiln && update_vojo && kiln.is_file() {
        let backup = tempfile::tempdir_in(to)?;
        fs::copy(&kiln, backup.path().join(KILN))?;
        Some(backup)
    } else {
        None
    };
    if update_kiln {
        replace(&from.join(KILN), &kiln).context("Cannot install Kiln")?;
    }
    if update_vojo && let Err(error) = replace(&from.join(EXE), &vojo) {
        if let Some(backup) = backup {
            let previous = backup.path().join(KILN);
            if let Err(restore) = replace(&previous, &kiln) {
                let _ = backup.keep();
                return Err(error.context(format!(
                    "Kiln rollback failed ({restore}). Previous compiler saved at {}",
                    previous.display()
                )));
            }
        } else if update_kiln {
            fs::remove_file(kiln).context("Cannot roll back new Kiln installation")?;
        }
        return Err(error.context("Cannot install Vojo"));
    }
    Ok(update_vojo || update_kiln)
}

#[cfg(unix)]
pub(crate) fn link_tools(directory: &Path) -> Result<()> {
    let bin = home()?.join(".local/bin");
    fs::create_dir_all(&bin)?;
    for tool in [EXE, KILN] {
        let link = bin.join(tool);
        let target = directory.join(tool);
        match fs::symlink_metadata(&link) {
            Ok(meta) if meta.file_type().is_symlink() && fs::read_link(&link)? == target => {}
            Ok(_) if tool == KILN => eprintln!(
                "{} already exists. Leaving it unchanged. Vojo will use {}.",
                link.display(),
                target.display()
            ),
            Ok(_) => anyhow::bail!("{} already exists and is not Vojo's link", link.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::os::unix::fs::symlink(&target, &link)?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Whether this process already runs from the installed copy.
pub fn running_installed() -> bool {
    let (Ok(exe), Ok(dir)) = (std::env::current_exe(), install_dir()) else {
        return false;
    };
    let canonical = |p: &Path| fs::canonicalize(p).ok();
    canonical(&exe)
        .and_then(|e| e.parent().map(Path::to_path_buf))
        .is_some_and(|p| Some(p) == canonical(&dir))
}

/// The executable MCP clients should launch: the installed copy when there is
/// one, so a registration survives the download folder being cleaned up.
pub fn preferred_exe() -> Result<std::path::PathBuf> {
    let installed = install_dir()?.join(EXE);
    if installed.is_file() {
        Ok(installed)
    } else {
        Ok(std::env::current_exe()?)
    }
}

/// Install quietly for the guided start. Returns whether anything changed.
pub fn install_quietly() -> Result<bool> {
    install_files().map(|(changed, _)| changed)
}

pub fn install() -> Result<()> {
    let (_, note) = install_files()?;
    println!("{note}");
    Ok(())
}

#[cfg(unix)]
fn install_files() -> Result<(bool, String)> {
    let exe = std::env::current_exe()?;
    let directory = install_dir()?;
    let mut changed = copy_release(
        exe.parent().context("Executable has no directory")?,
        &directory,
    )?;
    link_tools(&directory)?;
    #[cfg(target_os = "macos")]
    release_quarantine(&directory);
    changed |= app_launcher(&directory.join(EXE));
    let bin = home()?.join(".local/bin");
    let mut note = format!("Installed Vojo and Kiln to {}", directory.display());
    let on_path =
        std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|p| p == bin));
    if on_path {
        note.push_str("\nOpen a new terminal and run: vojo");
    } else {
        note.push_str(&format!(
            "\n{} is not on your PATH. Add this line to ~/.zprofile, then open a new terminal:\n  export PATH=\"$HOME/.local/bin:$PATH\"",
            bin.display()
        ));
    }
    Ok((changed, note))
}

/// The person already chose to open this download, so Gatekeeper should not
/// block the installed copies again (the old manual `xattr -d` step). Only
/// Vojo's own installed files are touched.
#[cfg(target_os = "macos")]
fn release_quarantine(directory: &Path) {
    let name = c"com.apple.quarantine";
    for tool in [EXE, KILN] {
        if let Ok(path) =
            std::ffi::CString::new(directory.join(tool).as_os_str().as_encoded_bytes())
        {
            unsafe { libc::removexattr(path.as_ptr(), name.as_ptr(), libc::XATTR_NOFOLLOW) };
        }
    }
}

/// `~/Applications/Vojo.command` opens Vojo in Terminal from Finder or
/// Spotlight. Best effort. Returns whether it changed.
#[cfg(unix)]
fn app_launcher(target: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Ok(home) = home() else { return false };
    let dir = home.join("Applications");
    let file = dir.join("Vojo.command");
    let script = format!(
        "#!/bin/sh\nexec '{}'\n",
        target.to_string_lossy().replace('\'', "'\\''")
    );
    if fs::read_to_string(&file).is_ok_and(|s| s == script) {
        return false;
    }
    fs::create_dir_all(&dir).is_ok()
        && fs::write(&file, script).is_ok()
        && fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).is_ok()
}

/// A Start Menu entry so Vojo opens like any other app. Best effort: the
/// install still succeeds without it. Returns whether one was created.
#[cfg(windows)]
fn start_menu_shortcut(target: &Path) -> bool {
    let Some(appdata) = std::env::var_os("APPDATA") else {
        return false;
    };
    let link =
        std::path::PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Vojo.lnk");
    if link.exists() {
        return false;
    }
    let quote = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "''"));
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut({});$s.TargetPath={};$s.WorkingDirectory={};$s.Description='Sync scripts with Vortex Studio';$s.Save()",
        quote(&link),
        quote(target),
        quote(target.parent().unwrap_or(target)),
    );
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(windows)]
fn install_files() -> Result<(bool, String)> {
    let exe = std::env::current_exe()?;
    let directory = install_dir()?;
    let (previous, kind) = user_path()?;
    let updated = append_path(&previous, &directory.to_string_lossy());
    ensure!(
        updated.encode_utf16().count() < 32767,
        "User PATH would exceed the Windows limit"
    );
    let mut changed = copy_release(
        exe.parent().context("Executable has no directory")?,
        &directory,
    )?;
    if updated != previous {
        changed = true;
        let bytes = wide(&updated);
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide("Environment").as_ptr(),
                wide("Path").as_ptr(),
                kind,
                bytes.as_ptr().cast(),
                (bytes.len() * 2) as u32,
            )
        };
        ensure!(
            status == ERROR_SUCCESS,
            "Cannot update user PATH (Windows error {status})"
        );
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                wide("Environment").as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                2000,
                std::ptr::null_mut(),
            );
        }
    }
    changed |= start_menu_shortcut(&directory.join(EXE));
    Ok((
        changed,
        format!(
            "Installed Vojo and Kiln to {}\nOpen a new terminal and run: vojo",
            directory.display()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn path_install_preserves_variables_and_does_not_duplicate_entries() {
        assert_eq!(
            append_path(r"%USERPROFILE%\bin;C:\Tools;", r"C:\Vojo"),
            r"%USERPROFILE%\bin;C:\Tools;C:\Vojo"
        );
        assert_eq!(
            append_path(r#"C:\Tools;"C:\VOJO""#, r"c:\vojo"),
            r#"C:\Tools;"C:\VOJO""#
        );
        assert_eq!(append_path("", r"C:\Vojo"), r"C:\Vojo");
    }
    #[test]
    fn incomplete_release_does_not_create_an_installation() {
        let source = tempfile::tempdir().unwrap();
        let target = source.path().join("installed");
        assert!(copy_release(source.path(), &target).is_err());
        assert!(!target.exists());
    }
    #[test]
    fn both_tools_install_update_and_repair_independently() {
        let source = tempfile::tempdir().unwrap();
        let stage = source.path();
        let target = stage.join("install");
        fs::create_dir(stage.join("licenses")).unwrap();
        for name in [
            EXE,
            KILN,
            "LICENSE",
            "THIRD-PARTY-NOTICES",
            NATIVE_BUILD,
            "RUST-LICENSES.json",
            "licenses/Frida-wxWindows.txt",
            "licenses/LGPL-2.0.txt",
        ] {
            fs::write(stage.join(name), name).unwrap();
        }
        #[cfg(unix)]
        for name in [EXE, KILN] {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(stage.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(copy_release(stage, &target).unwrap());
        assert!(!copy_release(stage, &target).unwrap());
        fs::remove_file(target.join(KILN)).unwrap();
        assert!(copy_release(stage, &target).unwrap());
        assert_eq!(fs::read(target.join(KILN)).unwrap(), KILN.as_bytes());
        fs::write(target.join(KILN), "stale").unwrap();
        assert!(copy_release(stage, &target).unwrap());
        assert_eq!(fs::read(target.join(KILN)).unwrap(), KILN.as_bytes());
        fs::write(stage.join(KILN), "new compiler").unwrap();
        fs::write(stage.join(EXE), "new vojo").unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Allow the comparison read but deny the final executable rename.
            let _locked = fs::OpenOptions::new()
                .read(true)
                .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
                .open(target.join(EXE))
                .unwrap();
            let error = copy_release(stage, &target).unwrap_err();
            assert!(error.to_string().contains("Cannot install Vojo"));
            assert_eq!(fs::read(target.join(KILN)).unwrap(), KILN.as_bytes());
            assert_eq!(fs::read(target.join(EXE)).unwrap(), EXE.as_bytes());
        }
        assert!(copy_release(stage, &target).unwrap());
        assert_eq!(fs::read(target.join(KILN)).unwrap(), b"new compiler");
        assert_eq!(fs::read(target.join(EXE)).unwrap(), b"new vojo");
        fs::remove_file(stage.join(KILN)).unwrap();
        fs::write(stage.join(EXE), "incomplete upgrade").unwrap();
        assert!(copy_release(stage, &target).is_err());
        assert_eq!(fs::read(target.join(EXE)).unwrap(), b"new vojo");
        assert_eq!(fs::read(target.join(KILN)).unwrap(), b"new compiler");
    }

    #[test]
    fn replaces_files_and_preserves_a_complete_executable() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("vojo.exe");
        fs::write(&source, b"new").unwrap();
        fs::write(&target, b"old").unwrap();
        replace(&source, &target).unwrap();
        assert_eq!(fs::read(target).unwrap(), b"new");
    }
}
