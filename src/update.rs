use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Cursor, Read},
    path::Path,
};

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

async fn download(client: &reqwest::Client, url: &str, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        url.starts_with("https://github.com/ripgrim/vojo/releases/download/")
            || url == "https://api.github.com/repos/ripgrim/vojo/releases/latest",
        "Unexpected release URL"
    );
    let mut response = client.get(url).send().await?.error_for_status()?;
    ensure!(
        response.content_length().is_none_or(|n| n <= limit as u64),
        "Download exceeds size limit"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= limit,
            "Download exceeds size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn verify(bytes: &[u8], sums: &str, name: &str) -> Result<()> {
    let hashes: Vec<_> = sums
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let hash = fields.next()?;
            let file = fields.next()?.trim_start_matches('*');
            (file == name && fields.next().is_none()).then_some(hash)
        })
        .collect();
    ensure!(
        hashes.len() == 1
            && hashes[0].len() == 64
            && hashes[0].bytes().all(|b| b.is_ascii_hexdigit()),
        "Missing, duplicate, or invalid archive checksum"
    );
    ensure!(
        format!("{:x}", Sha256::digest(bytes)).eq_ignore_ascii_case(hashes[0]),
        "SHA-256 mismatch; update refused"
    );
    Ok(())
}

fn extract(bytes: &[u8], root: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    ensure!(archive.len() <= 512, "Too many archive entries");
    let mut total = 0u64;
    let mut names = std::collections::BTreeSet::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let path = entry
            .enclosed_name()
            .context("Unsafe archive path")?
            .to_path_buf();
        ensure!(
            !entry.name().contains([':', '\\'])
                && entry.unix_mode().is_none_or(|m| m & 0o170000 != 0o120000),
            "Unsafe archive entry"
        );
        ensure!(
            names.insert(path.to_string_lossy().to_lowercase()),
            "Duplicate archive entry"
        );
        total = total
            .checked_add(entry.size())
            .context("Archive size overflow")?;
        ensure!(total <= 256 * 1024 * 1024, "Expanded archive exceeds limit");
        let target = root.join(path);
        if entry.is_dir() {
            fs::create_dir_all(target)?;
        } else {
            fs::create_dir_all(target.parent().unwrap())?;
            let mut output = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(target)?;
            let copied =
                std::io::copy(&mut entry.by_ref().take(256 * 1024 * 1024 + 1), &mut output)?;
            ensure!(copied == entry.size(), "Archive entry size differs");
            // Keep the executable bit; never setuid, setgid or world-writable.
            #[cfg(unix)]
            if let Some(mode) = entry.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                output.set_permissions(fs::Permissions::from_mode(mode & 0o755))?;
            }
            output.sync_all()?;
        }
    }
    Ok(())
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

/// The release archive suffix for this build's platform.
#[cfg(windows)]
const PLATFORM: &str = "windows-x86_64";
#[cfg(not(windows))]
const PLATFORM: &str = "macos-arm64";

pub async fn run() -> Result<()> {
    use crate::install::EXE;
    use std::time::Duration;
    let install_dir = crate::install::install_dir()?;
    ensure!(
        install_dir.join(EXE).is_file(),
        "Install Vojo first with: vojo install"
    );
    let _lock = crate::platform::open_exclusive(
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true),
        &install_dir.join("update.lock"),
    )
    .context("Another Vojo update is running")?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("vojo/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(180))
        .https_only(true)
        .build()?;
    let release: Release = serde_json::from_slice(
        &download(
            &client,
            "https://api.github.com/repos/ripgrim/vojo/releases/latest",
            1024 * 1024,
        )
        .await?,
    )?;
    let version = release
        .tag_name
        .strip_prefix('v')
        .context("Invalid release tag")?;
    ensure!(
        !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit() || b == b'.'),
        "Invalid release version"
    );
    let name = format!("vojo-{version}-{PLATFORM}.zip");
    let asset = |name: &str| -> Result<&str> {
        let matches: Vec<_> = release.assets.iter().filter(|a| a.name == name).collect();
        ensure!(
            matches.len() == 1,
            "Missing or duplicate release asset: {name}"
        );
        Ok(&matches[0].browser_download_url)
    };
    println!("Downloading Vojo {version}...");
    let sums = download(&client, asset("SHA256SUMS")?, 64 * 1024).await?;
    let bytes = download(&client, asset(&name)?, 128 * 1024 * 1024).await?;
    verify(&bytes, std::str::from_utf8(&sums)?, &name)?;
    println!("SHA-256 verified.");
    let stage = tempfile::tempdir()?;
    extract(&bytes, stage.path())?;
    let target = install_dir;
    ensure!(
        target.join(EXE).is_file(),
        "Install Vojo first with: vojo install"
    );
    let files = crate::install::release_files(stage.path())?;
    // Install notices first; replacing the executable is the final step.
    for file in files.iter().filter(|p| p.as_path() != Path::new(EXE)) {
        let destination = target.join(file);
        fs::create_dir_all(destination.parent().unwrap())?;
        replace(&stage.path().join(file), &destination)?;
    }
    let new_exe = fs::read(stage.path().join(EXE))?;
    if fs::read(target.join(EXE))? == new_exe {
        println!("Vojo {version} is already installed (hash matches).");
    } else {
        replace(&stage.path().join(EXE), &target.join(EXE))?;
        ensure!(
            fs::read(target.join(EXE))? == new_exe,
            "Installed executable differs from verified download"
        );
        println!(
            "Updated to Vojo {version}. Restart running Vojo servers and MCP clients to use it."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_archive_traversal_and_case_collisions() {
        use std::io::Write;
        for names in [
            vec!["../outside"],
            vec!["vojo.exe", "VOJO.EXE"],
            vec!["evil:stream"],
        ] {
            let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for name in names {
                writer
                    .start_file(name, zip::write::FileOptions::default())
                    .unwrap();
                writer.write_all(b"x").unwrap();
            }
            let bytes = writer.finish().unwrap().into_inner();
            let temp = tempfile::tempdir().unwrap();
            assert!(extract(&bytes, temp.path()).is_err());
        }
    }
    #[cfg(unix)]
    #[test]
    fn keeps_the_executable_bit_but_drops_special_and_shared_write_bits() {
        use std::{io::Write, os::unix::fs::PermissionsExt};
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(
                "vojo",
                zip::write::FileOptions::default().unix_permissions(0o4777),
            )
            .unwrap();
        writer.write_all(b"x").unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        let temp = tempfile::tempdir().unwrap();
        extract(&bytes, temp.path()).unwrap();
        let mode = fs::metadata(temp.path().join("vojo"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o755);
    }
    #[test]
    fn refuses_corruption_missing_and_duplicate_checksums() {
        let hash = format!("{:x}", Sha256::digest(b"archive"));
        let sums = format!("{hash}  release.zip\n");
        verify(b"archive", &sums, "release.zip").unwrap();
        assert!(verify(b"corrupted", &sums, "release.zip").is_err());
        assert!(verify(b"archive", &sums, "other.zip").is_err());
        assert!(verify(b"archive", &format!("{sums}{sums}"), "release.zip").is_err());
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
