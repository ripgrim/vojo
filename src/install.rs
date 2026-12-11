use anyhow::{Context, Result, ensure};
use std::path::Path;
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

pub(crate) fn release_files(from: &Path) -> Result<Vec<std::path::PathBuf>> {
    let files = [
        EXE,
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
fn copy_release(from: &Path, to: &Path) -> Result<()> {
    let files = release_files(from)?;
    std::fs::create_dir_all(to.join("licenses"))?;
    for file in files {
        let source = from.join(&file);
        let destination = to.join(file);
        if destination.is_file() && std::fs::read(&source)? == std::fs::read(&destination)? {
            continue;
        }
        // Unix: never rewrite a file in place. A running vojo keeps its old
        // inode, and macOS kills processes whose signed pages change.
        #[cfg(unix)]
        {
            let parent = destination.parent().context("Missing destination folder")?;
            let staged = tempfile::Builder::new()
                .prefix(".vojo-install-")
                .tempfile_in(parent)?;
            std::fs::copy(&source, staged.path())?;
            staged
                .persist(&destination)
                .with_context(|| format!("Cannot install {}", destination.display()))?;
            continue;
        }
        #[cfg(windows)]
        std::fs::copy(source, &destination).with_context(|| {
            format!(
                "Cannot update {}. Stop Vojo and close connected MCP clients before updating",
                destination.display()
            )
        })?;
    }
    Ok(())
}

/// macOS: copy the release to ~/.local/share/vojo and link ~/.local/bin/vojo
/// to it. Nothing outside the user's home changes and no shell profile is
/// edited; the user is told how to add ~/.local/bin to PATH if needed.
#[cfg(not(windows))]
pub fn install() -> Result<()> {
    let exe = std::env::current_exe()?;
    let directory = install_dir()?;
    copy_release(
        exe.parent().context("Executable has no directory")?,
        &directory,
    )?;
    let bin = home()?.join(".local/bin");
    std::fs::create_dir_all(&bin)?;
    let link = bin.join("vojo");
    let target = directory.join(EXE);
    match std::fs::symlink_metadata(&link) {
        Ok(meta) if meta.file_type().is_symlink() => {
            if std::fs::read_link(&link)? != target {
                ensure!(
                    std::fs::read_link(&link)?.starts_with(&directory),
                    "{} links elsewhere; remove it and run install again",
                    link.display()
                );
                std::fs::remove_file(&link)?;
                std::os::unix::fs::symlink(&target, &link)?;
            }
        }
        Ok(_) => anyhow::bail!(
            "{} already exists and is not Vojo's link; remove it and run install again",
            link.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::os::unix::fs::symlink(&target, &link)?;
        }
        Err(e) => return Err(e.into()),
    }
    println!(
        "Installed to {}\nLinked {}",
        directory.display(),
        link.display()
    );
    let on_path =
        std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|p| p == bin));
    if on_path {
        println!("Open a new terminal and run: vojo");
    } else {
        println!(
            "{} is not on your PATH. Add this line to ~/.zprofile, then open a new terminal:\n  export PATH=\"$HOME/.local/bin:$PATH\"",
            bin.display()
        );
    }
    Ok(())
}

#[cfg(windows)]
pub fn install() -> Result<()> {
    let exe = std::env::current_exe()?;
    let directory = install_dir()?;
    let (previous, kind) = user_path()?;
    let updated = append_path(&previous, &directory.to_string_lossy());
    ensure!(
        updated.encode_utf16().count() < 32767,
        "User PATH would exceed the Windows limit"
    );
    copy_release(
        exe.parent().context("Executable has no directory")?,
        &directory,
    )?;
    if updated != previous {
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
    println!(
        "Installed to {}\nOpen a new terminal and run: vojo",
        directory.display()
    );
    Ok(())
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
}
