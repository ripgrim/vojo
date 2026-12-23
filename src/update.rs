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

/// The release archive suffix for this build's platform.
#[cfg(windows)]
const PLATFORM: &str = "windows-x86_64";
#[cfg(not(windows))]
const PLATFORM: &str = "macos-arm64";

async fn latest(client: &reqwest::Client) -> Result<(Release, String)> {
    let release: Release = serde_json::from_slice(
        &download(
            client,
            "https://api.github.com/repos/ripgrim/vojo/releases/latest",
            1024 * 1024,
        )
        .await?,
    )?;
    let version = release
        .tag_name
        .strip_prefix('v')
        .context("Invalid release tag")?
        .to_owned();
    ensure!(
        !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit() || b == b'.'),
        "Invalid release version"
    );
    Ok((release, version))
}
fn client(timeout: std::time::Duration) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("vojo/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .https_only(true)
        .build()?)
}
/// Whether dotted version `a` is newer than `b`.
pub fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> { v.split('.').map(|n| n.parse().unwrap_or(0)).collect() };
    let (mut a, mut b) = (parse(a), parse(b));
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a > b
}
/// A newer published version, if the check finishes within a few seconds.
pub async fn available() -> Option<String> {
    let client = client(std::time::Duration::from_secs(4)).ok()?;
    let (_, version) = latest(&client).await.ok()?;
    newer(&version, env!("CARGO_PKG_VERSION")).then_some(version)
}
pub async fn run() -> Result<()> {
    use crate::install::EXE;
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
    let client = client(std::time::Duration::from_secs(180))?;
    let (release, version) = latest(&client).await?;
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
    let changed = crate::install::copy_release(stage.path(), &target)?;
    #[cfg(unix)]
    crate::install::link_tools(&target)?;
    if changed {
        println!(
            "Updated Vojo and Kiln to {version}. Restart running Vojo servers and MCP clients to use them."
        );
    } else {
        println!("Vojo and Kiln {version} are already installed (hashes match).");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_versions_numerically() {
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0", "0.99.0"));
        assert!(!newer("0.8.0", "0.8"));
        assert!(!newer("0.7.0", "0.8.0"));
    }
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
}
