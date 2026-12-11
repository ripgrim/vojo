use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
pub const MAX_SOURCE: usize = 1024 * 1024;
pub const SERVICES: [&str; 4] = [
    "ReplicatedStorage",
    "StarterPlayerScripts",
    "StarterCharacterScripts",
    "ServerScriptService",
];
pub fn service(name: &str) -> Option<&'static str> {
    SERVICES
        .into_iter()
        .find(|s| s.eq_ignore_ascii_case(&name.replace(' ', "")))
}
pub fn name(s: &str) -> Result<()> {
    let stem = s.split('.').next().unwrap_or("").to_ascii_lowercase();
    ensure!(
        !s.is_empty()
            && !s.ends_with(['.', ' '])
            && !s
                .chars()
                .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
            && !["con", "prn", "aux", "nul"].contains(&stem.as_str())
            && !(stem.len() == 4
                && (stem.starts_with("com") || stem.starts_with("lpt"))
                && matches!(stem.as_bytes()[3], b'1'..=b'9')),
        "Invalid path component: {s}"
    );
    Ok(())
}
pub fn native_path(s: &str) -> Result<()> {
    let parts: Vec<_> = s.split('/').collect();
    ensure!(
        parts.len() >= 2 && SERVICES.contains(&parts[0]),
        "Use a canonical service/script path"
    );
    for p in parts {
        name(p)?;
    }
    Ok(())
}
pub fn source(s: &str) -> Result<()> {
    ensure!(s.len() <= MAX_SOURCE, "Script exceeds 1 MiB");
    Ok(())
}
#[cfg(windows)]
fn plain(path: &Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    ensure!(
        fs::symlink_metadata(path)?.file_attributes() & 0x400 == 0,
        "Reparse points are not supported: {}",
        path.display()
    );
    Ok(())
}
#[cfg(unix)]
fn plain(path: &Path) -> Result<()> {
    ensure!(
        !fs::symlink_metadata(path)?.file_type().is_symlink(),
        "Links are not supported: {}",
        path.display()
    );
    Ok(())
}
/// Directory handle that pins a path component while an operation runs.
#[cfg(windows)]
fn open_dir(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .share_mode(3)
        .custom_flags(0x02200000)
        .open(path)
}
#[cfg(unix)]
fn open_dir(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}
/// Never follow a link in the final component.
#[cfg(windows)]
fn no_follow(options: &mut OpenOptions, share: u32) -> &mut OpenOptions {
    use std::os::windows::fs::OpenOptionsExt;
    options.share_mode(share).custom_flags(0x00200000)
}
/// O_NONBLOCK keeps a FIFO or device from stalling the open; it has no effect
/// on regular files, and check_handle rejects everything else.
#[cfg(unix)]
fn no_follow(options: &mut OpenOptions, _share: u32) -> &mut OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
}
#[cfg(unix)]
fn check_handle(file: &File) -> Result<fs::Metadata> {
    let info = file.metadata()?;
    ensure!(
        info.is_file() || info.is_dir(),
        "Only regular files and folders are supported"
    );
    Ok(info)
}
/// Where an open descriptor really is, as the kernel resolved it.
#[cfg(unix)]
fn real_path(file: &File) -> Result<PathBuf> {
    use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
    let mut buffer = [0u8; libc::PATH_MAX as usize];
    ensure!(
        unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buffer.as_mut_ptr()) } != -1,
        "Cannot inspect file location"
    );
    let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(&buffer[..end])))
}
/// Unix directory handles do not stop renames, so a folder in the path could
/// be swapped for a link after it was pinned. Confirm the opened file is still
/// inside the project root handle. (Windows handles deny the rename instead.)
#[cfg(unix)]
fn contained(file: &File, pins: &[File]) -> Result<()> {
    use anyhow::Context;
    let root = real_path(pins.first().context("Missing root handle")?)?;
    ensure!(
        real_path(file)?.starts_with(&root),
        "Path left the project folder while it was being opened"
    );
    Ok(())
}
#[cfg(windows)]
fn contained(_file: &File, _pins: &[File]) -> Result<()> {
    Ok(())
}
#[cfg(unix)]
fn links(info: &fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::nlink(info)
}
#[cfg(windows)]
fn links(info: &windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION) -> u64 {
    info.nNumberOfLinks.into()
}
#[cfg(windows)]
fn check_handle(
    file: &File,
) -> Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    let mut info = unsafe { std::mem::zeroed() };
    ensure!(
        unsafe {
            windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle(
                file.as_raw_handle(),
                &mut info,
            )
        } != 0,
        "Cannot inspect file identity"
    );
    ensure!(
        info.dwFileAttributes & 0x400 == 0,
        "Reparse points are not supported"
    );
    Ok(info)
}
pub fn root(path: &Path) -> Result<PathBuf> {
    let result = path.canonicalize()?;
    ensure!(result.is_dir(), "Project root must be a directory");
    plain(&result)?;
    Ok(result)
}
/// Pin each directory against rename/deletion for the duration of an operation.
pub fn pin(root: &Path, relative: &str, create: bool) -> Result<(PathBuf, Vec<File>)> {
    let mut at = root.to_path_buf();
    let mut handles = Vec::new();
    let parts: Vec<_> = relative.split('/').collect();
    ensure!(!parts.is_empty(), "Empty path");
    for (i, p) in parts.iter().enumerate() {
        name(p)?;
        plain(&at)?;
        let directory = open_dir(&at)?;
        check_handle(&directory)?;
        handles.push(directory);
        at.push(p);
        if i + 1 < parts.len() && create && !at.exists() {
            fs::create_dir(&at)?;
        }
    }
    if at.exists() {
        plain(&at)?;
    }
    Ok((at, handles))
}
pub fn read(root: &Path, relative: &str, limit: usize) -> Result<Option<String>> {
    let (path, pins) = pin(root, relative, false)?;
    let mut file = match no_follow(OpenOptions::new().read(true), 3).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(file.metadata()?.is_file(), "Not a regular file: {relative}");
    check_handle(&file)?;
    contained(&file, &pins)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "File exceeds size limit");
    Ok(Some(String::from_utf8(bytes)?))
}
pub fn cas(root: &Path, relative: &str, expected: Option<&str>, content: &str) -> Result<()> {
    source(content)?;
    let (path, pins) = pin(root, relative, true)?;
    let mut options = OpenOptions::new();
    no_follow(options.read(true).write(true), 0);
    if expected.is_none() {
        options.create_new(true);
    }
    let mut f = options.open(&path)?;
    // Windows denies sharing at open; Unix writers coordinate through flock.
    #[cfg(unix)]
    crate::platform::lock(&f)?;
    ensure!(f.metadata()?.is_file(), "Not a regular file: {relative}");
    let info = check_handle(&f)?;
    contained(&f, &pins)?;
    ensure!(
        links(&info) == 1,
        "Hard-linked source files cannot be written"
    );
    let mut previous = String::new();
    (&mut f)
        .take((MAX_SOURCE + 1) as u64)
        .read_to_string(&mut previous)?;
    ensure!(
        expected.is_none_or(|e| previous == e),
        "Local file changed since review: {relative}"
    );
    f.seek(SeekFrom::Start(0))?;
    f.write_all(content.as_bytes())?;
    f.set_len(content.len() as u64)?;
    f.sync_all()?;
    Ok(())
}
pub fn json_write(root: &Path, relative: &str, value: &Value) -> Result<()> {
    let (path, pins) = pin(root, relative, true)?;
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    contained(temp.as_file(), &pins)?;
    serde_json::to_writer_pretty(&mut temp, value)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(&path)?;
    Ok(())
}
pub fn backup(root: &Path, value: &Value) -> Result<String> {
    let path = format!(".vojo/backups/{}.json", uuid::Uuid::new_v4());
    json_write(root, &path, value)?;
    Ok(path)
}
pub fn local_file(root: &Path, path: &str, class: &str, container: bool) -> Result<String> {
    native_path(path)?;
    let (head, tail) = path.split_once('/').unwrap();
    let aliases: Vec<_> = fs::read_dir(root)?
        .filter_map(Result::ok)
        .filter(|e| service(&e.file_name().to_string_lossy()) == Some(head))
        .collect();
    ensure!(aliases.len() <= 1, "Ambiguous service folders");
    let folder = aliases
        .first()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .unwrap_or(head.to_owned());
    let suffix = match class {
        "Script" => ".server.luau",
        "LocalScript" => ".client.luau",
        "ModuleScript" => ".luau",
        _ => anyhow::bail!("Unsupported script class"),
    };
    let unsuffixed = root.join(&folder).join(tail);
    if container
        || unsuffixed.is_dir()
        || tail
            .rsplit('/')
            .next()
            .is_some_and(|n| n.eq_ignore_ascii_case("init"))
    {
        Ok(format!("{folder}/{tail}/init{suffix}"))
    } else {
        Ok(format!("{folder}/{tail}{suffix}"))
    }
}
pub fn scan(root: &Path) -> Result<Vec<Value>> {
    fn walk(
        root: &Path,
        folder: &Path,
        prefix: &str,
        out: &mut Vec<Value>,
        total: &mut usize,
    ) -> Result<()> {
        plain(folder)?;
        for entry in fs::read_dir(folder)? {
            let e = entry?;
            let n = e.file_name().to_string_lossy().into_owned();
            let meta = e.file_type()?;
            if meta.is_dir() {
                name(&n)?;
                walk(root, &e.path(), &format!("{prefix}/{n}"), out, total)?;
                continue;
            }
            let lower = n.to_ascii_lowercase();
            let suffix = [
                (".server.luau", "Script"),
                (".server.lua", "Script"),
                (".client.luau", "LocalScript"),
                (".client.lua", "LocalScript"),
                (".luau", "ModuleScript"),
                (".lua", "ModuleScript"),
            ]
            .into_iter()
            .find(|(s, _)| lower.ends_with(s));
            if let Some((suffix, class)) = suffix {
                let stem = &n[..n.len() - suffix.len()];
                name(stem)?;
                let path = if stem.eq_ignore_ascii_case("init") {
                    ensure!(
                        prefix.contains('/'),
                        "Service folders cannot have init scripts"
                    );
                    prefix.to_owned()
                } else {
                    format!("{prefix}/{stem}")
                };
                let file = e
                    .path()
                    .strip_prefix(root)?
                    .to_string_lossy()
                    .replace('\\', "/");
                let text = read(root, &file, MAX_SOURCE)?
                    .ok_or_else(|| anyhow::anyhow!("File changed during scan"))?;
                *total += text.len();
                ensure!(*total <= 64 * MAX_SOURCE, "Project snapshot exceeds 64 MiB");
                out.push(json!({"file":file,"path":path,"class_name":class,"source":text}));
            } else if meta.is_symlink() {
                anyhow::bail!("Links are not supported in mapped folders");
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut total = 0;
    for entry in fs::read_dir(root)? {
        let e = entry?;
        if let Some(s) = service(&e.file_name().to_string_lossy()) {
            ensure!(seen.insert(s), "Multiple folders map to {s}");
            walk(root, &e.path(), s, &mut out, &mut total)?;
        }
    }
    out.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    ensure!(
        out.iter()
            .map(|r| r["source"].as_str().unwrap().len())
            .sum::<usize>()
            <= 64 * MAX_SOURCE,
        "Project snapshot exceeds 64 MiB"
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn init_containers_siblings_and_duplicate_paths() {
        let dir = tempfile::tempdir().unwrap();
        for (file, source) in [
            ("ReplicatedStorage/Fusion/init.luau", "parent"),
            ("ReplicatedStorage/Fusion/Animation/Spring.luau", "child"),
            ("ServerScriptService/Runner/init.server.lua", "server"),
            ("StarterPlayerScripts/Client/init.client.luau", "client"),
        ] {
            cas(dir.path(), file, None, source).unwrap();
        }
        let rows = scan(dir.path()).unwrap();
        assert!(
            rows.iter()
                .any(|r| r["path"] == "ReplicatedStorage/Fusion" && r["source"] == "parent")
        );
        assert!(
            rows.iter()
                .any(|r| r["path"] == "ServerScriptService/Runner" && r["class_name"] == "Script")
        );
        assert_eq!(
            local_file(dir.path(), "ReplicatedStorage/Fusion", "ModuleScript", true).unwrap(),
            "ReplicatedStorage/Fusion/init.luau"
        );
        cas(
            dir.path(),
            "ReplicatedStorage/Fusion.luau",
            None,
            "duplicate",
        )
        .unwrap();
        let plan = crate::reconcile::plan(&Default::default(), &scan(dir.path()).unwrap(), &[]);
        assert!(
            plan["conflicts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["kind"] == "duplicate_path")
        );
        fs::remove_file(dir.path().join("ReplicatedStorage/Fusion/init.luau")).unwrap();
        assert!(crate::reconcile::plan(&Default::default(),&scan(dir.path()).unwrap(),&[])["conflicts"].as_array().unwrap().is_empty());
    }
    #[test]
    fn windows_names_and_traversal_are_rejected() {
        for n in [
            "",
            ".",
            "..",
            "x:",
            "CON",
            "con.txt",
            "com1",
            "lpt9",
            "trailing.",
            "trailing ",
            "a/b",
            "a\\b",
            "a\0b",
        ] {
            assert!(name(n).is_err(), "{n}");
        }
        for n in ["Config", "cöm1", "company", "server.client"] {
            name(n).unwrap();
        }
    }
    #[test]
    fn cas_preserves_concurrent_edits() {
        let dir = tempfile::tempdir().unwrap();
        cas(dir.path(), "ReplicatedStorage/A.luau", None, "one\r\n").unwrap();
        assert!(cas(dir.path(), "ReplicatedStorage/A.luau", None, "two").is_err());
        assert!(cas(dir.path(), "ReplicatedStorage/A.luau", Some("stale"), "two").is_err());
        assert_eq!(
            read(dir.path(), "ReplicatedStorage/A.luau", MAX_SOURCE)
                .unwrap()
                .unwrap(),
            "one\r\n"
        );
        cas(
            dir.path(),
            "ReplicatedStorage/A.luau",
            Some("one\r\n"),
            "two",
        )
        .unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn fifos_do_not_block_and_files_outside_the_root_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = std::ffi::CString::new(dir.path().join("pipe.lua").to_string_lossy().as_bytes())
            .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        // Would hang forever waiting for a writer without O_NONBLOCK.
        assert!(read(dir.path(), "pipe.lua", MAX_SOURCE).is_err());
        assert!(cas(dir.path(), "pipe.lua", Some(""), "x").is_err());
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("A.lua"), "x").unwrap();
        let root = open_dir(&dir.path().canonicalize().unwrap()).unwrap();
        let file = File::open(outside.path().join("A.lua")).unwrap();
        assert!(contained(&file, &[root]).is_err());
        fs::write(dir.path().join("B.lua"), "x").unwrap();
        let inside = File::open(dir.path().join("B.lua")).unwrap();
        assert!(contained(&inside, &[open_dir(dir.path()).unwrap()]).is_ok());
    }
    #[test]
    fn active_writer_and_hardlinks_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        cas(dir.path(), "A.lua", None, "one").unwrap();
        let writer = crate::platform::open_exclusive(
            OpenOptions::new().write(true),
            &dir.path().join("A.lua"),
        )
        .unwrap();
        assert!(cas(dir.path(), "A.lua", Some("one"), "two").is_err());
        drop(writer);
        fs::hard_link(dir.path().join("A.lua"), dir.path().join("B.lua")).unwrap();
        assert!(cas(dir.path(), "A.lua", Some("one"), "two").is_err());
        assert_eq!(fs::read_to_string(dir.path().join("A.lua")).unwrap(), "one");
    }
    #[test]
    fn folders_suffixes_utf8_and_limits() {
        let dir = tempfile::tempdir().unwrap();
        for (path, class) in [
            ("replicated storage/Nested/A.lua", "ModuleScript"),
            ("starterplayerscripts/A.client.luau", "LocalScript"),
            ("ServerScriptService/A.server.lua", "Script"),
        ] {
            cas(dir.path(), path, None, "-- ✓\r\n").unwrap();
            let row = scan(dir.path())
                .unwrap()
                .into_iter()
                .find(|r| r["file"] == path)
                .unwrap();
            assert_eq!(row["class_name"], class);
            assert_eq!(row["source"], "-- ✓\r\n");
        }
        assert!(cas(dir.path(), "huge.lua", None, &"a".repeat(MAX_SOURCE + 1)).is_err());
        fs::write(dir.path().join("replicated storage/invalid.lua"), [255]).unwrap();
        assert!(scan(dir.path()).is_err());
    }
    #[test]
    fn json_checkpoint_replaces_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        json_write(dir.path(), ".vojo/baseline.json", &json!({"a":1})).unwrap();
        json_write(dir.path(), ".vojo/baseline.json", &json!({"a":2})).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(
                &read(dir.path(), ".vojo/baseline.json", 100)
                    .unwrap()
                    .unwrap()
            )
            .unwrap()["a"],
            2
        );
    }
}
