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
#[cfg(unix)]
fn check_handle(file: &File) -> Result<fs::Metadata> {
    let info = file.metadata()?;
    ensure!(
        info.is_file() || info.is_dir(),
        "Only regular files and folders are supported"
    );
    Ok(info)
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
#[cfg(windows)]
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
/// Unix directory handles do not stop renames, so every step is taken
/// relative to the previous descriptor with O_NOFOLLOW: a folder swapped for a
/// link after it was checked fails instead of leading outside the project.
/// The last handle is the final component's parent; open it with open_pinned.
#[cfg(unix)]
pub fn pin(root: &Path, relative: &str, create: bool) -> Result<(PathBuf, Vec<File>)> {
    let parts: Vec<_> = relative.split('/').collect();
    ensure!(!parts.is_empty(), "Empty path");
    for p in &parts {
        name(p)?;
    }
    plain(root)?;
    let mut handles = vec![open_dir(root)?];
    let mut at = root.to_path_buf();
    for p in &parts[..parts.len() - 1] {
        let parent = handles.last().unwrap();
        let directory = match at_open(parent, p, libc::O_RDONLY | libc::O_DIRECTORY, 0) {
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => {
                let c = cstr(p)?;
                if unsafe { libc::mkdirat(fd(parent), c.as_ptr(), 0o777) } != 0 {
                    let e = std::io::Error::last_os_error();
                    ensure!(e.kind() == std::io::ErrorKind::AlreadyExists, e);
                }
                at_open(parent, p, libc::O_RDONLY | libc::O_DIRECTORY, 0)?
            }
            other => other?,
        };
        handles.push(directory);
        at.push(p);
    }
    at.push(parts[parts.len() - 1]);
    Ok((at, handles))
}
#[cfg(unix)]
fn fd(file: &File) -> std::os::fd::RawFd {
    std::os::fd::AsRawFd::as_raw_fd(file)
}
#[cfg(unix)]
fn cstr(name: &str) -> Result<std::ffi::CString> {
    Ok(std::ffi::CString::new(name)?)
}
/// openat(2) that never follows a link and never blocks on a FIFO.
#[cfg(unix)]
fn at_open(parent: &File, name: &str, flags: i32, mode: libc::mode_t) -> std::io::Result<File> {
    use std::os::fd::FromRawFd;
    let c = std::ffi::CString::new(name)?;
    let flags = flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    let raw = unsafe { libc::openat(fd(parent), c.as_ptr(), flags, libc::c_uint::from(mode)) };
    if raw < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(raw) })
}
enum Open {
    Read,
    Write { create_new: bool },
}
/// Open the final component of a pinned path.
#[cfg(windows)]
fn open_pinned(path: &Path, _pins: &[File], how: Open) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    match how {
        Open::Read => no_follow(options.read(true), 3),
        Open::Write { create_new } => {
            no_follow(options.read(true).write(true), 0).create_new(create_new)
        }
    }
    .open(path)
}
#[cfg(unix)]
fn open_pinned(path: &Path, pins: &[File], how: Open) -> std::io::Result<File> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| std::io::Error::other("Invalid file name"))?;
    let flags = match how {
        Open::Read => libc::O_RDONLY,
        Open::Write { create_new: true } => libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
        Open::Write { create_new: false } => libc::O_RDWR,
    };
    at_open(
        pins.last().expect("pin keeps the root handle"),
        name,
        flags,
        0o666,
    )
}
pub fn read(root: &Path, relative: &str, limit: usize) -> Result<Option<String>> {
    let (path, pins) = pin(root, relative, false)?;
    let mut file = match open_pinned(&path, &pins, Open::Read) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(file.metadata()?.is_file(), "Not a regular file: {relative}");
    check_handle(&file)?;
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
    let mut f = open_pinned(
        &path,
        &pins,
        Open::Write {
            create_new: expected.is_none(),
        },
    )?;
    // Windows denies sharing at open; Unix writers coordinate through flock.
    #[cfg(unix)]
    crate::platform::lock(&f)?;
    ensure!(f.metadata()?.is_file(), "Not a regular file: {relative}");
    let info = check_handle(&f)?;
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
#[cfg(unix)]
pub fn json_write(root: &Path, relative: &str, value: &Value) -> Result<()> {
    let (path, pins) = pin(root, relative, true)?;
    let parent = pins.last().unwrap();
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let temp = format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple());
    let result = (|| -> Result<()> {
        let mut file = at_open(
            parent,
            &temp,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o666,
        )?;
        serde_json::to_writer_pretty(&mut file, value)?;
        file.flush()?;
        file.sync_all()?;
        let (from, to) = (cstr(&temp)?, cstr(&name)?);
        ensure!(
            unsafe { libc::renameat(fd(parent), from.as_ptr(), fd(parent), to.as_ptr()) } == 0,
            std::io::Error::last_os_error()
        );
        Ok(())
    })();
    if result.is_err() {
        let from = cstr(&temp)?;
        unsafe { libc::unlinkat(fd(parent), from.as_ptr(), 0) };
    }
    result
}
#[cfg(windows)]
pub fn json_write(root: &Path, relative: &str, value: &Value) -> Result<()> {
    let (path, _pins) = pin(root, relative, true)?;
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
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
        let plan =
            crate::reconcile::plan(&Default::default(), &scan(dir.path()).unwrap(), &[], false);
        assert!(
            plan["conflicts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["kind"] == "duplicate_path")
        );
        fs::remove_file(dir.path().join("ReplicatedStorage/Fusion/init.luau")).unwrap();
        assert!(crate::reconcile::plan(&Default::default(),&scan(dir.path()).unwrap(),&[],false)["conflicts"].as_array().unwrap().is_empty());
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
    fn fifos_do_not_block_and_linked_folders_are_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = std::ffi::CString::new(dir.path().join("pipe.lua").to_string_lossy().as_bytes())
            .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        // Would hang forever waiting for a writer without O_NONBLOCK.
        assert!(read(dir.path(), "pipe.lua", MAX_SOURCE).is_err());
        assert!(cas(dir.path(), "pipe.lua", Some(""), "x").is_err());
        // A folder replaced by a link is never followed, for reads, new
        // files, new folders or JSON checkpoints.
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("A.lua"), "x").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("Linked")).unwrap();
        assert!(read(dir.path(), "Linked/A.lua", MAX_SOURCE).is_err());
        assert!(cas(dir.path(), "Linked/B.lua", None, "x").is_err());
        assert!(cas(dir.path(), "Linked/New/C.lua", None, "x").is_err());
        assert!(json_write(dir.path(), "Linked/D.json", &json!({})).is_err());
        let mut left: Vec<_> = fs::read_dir(outside.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["A.lua"]);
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
