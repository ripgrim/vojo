use anyhow::{Context, Result, ensure};
use std::path::Path;
use windows_sys::Win32::{Foundation::*, System::Registry::*, UI::WindowsAndMessaging::*};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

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

pub(crate) fn release_files(from: &Path) -> Result<Vec<std::path::PathBuf>> {
    let files = [
        "vojo.exe",
        "LICENSE",
        "THIRD-PARTY-NOTICES",
        "native-build.json",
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
        std::fs::copy(source, &destination).with_context(|| {
            format!(
                "Cannot update {}. Stop Vojo and close connected MCP clients before updating",
                destination.display()
            )
        })?;
    }
    Ok(())
}

pub fn install() -> Result<()> {
    let exe = std::env::current_exe()?;
    let directory = std::path::PathBuf::from(
        std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is missing")?,
    )
    .join("Programs")
    .join("Vojo");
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
