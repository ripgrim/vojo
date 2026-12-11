//! Per-platform paths and exclusive file locks. The Windows branches keep the
//! behavior Vojo always had; macOS features that are not ported yet fail with a
//! clear error instead of guessing.
use anyhow::{Context, Result};
use std::{
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

/// Per-user local data root: `%LOCALAPPDATA%` on Windows and
/// `~/Library/Application Support` on macOS.
pub fn local_data() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        Ok(PathBuf::from(
            std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is missing")?,
        ))
    }
    #[cfg(not(windows))]
    {
        Ok(
            PathBuf::from(std::env::var_os("HOME").context("HOME is missing")?)
                .join("Library/Application Support"),
        )
    }
}

/// Open a file that no other handle may use at the same time. Windows denies
/// all sharing; Unix takes a non-blocking advisory `flock`, which every Vojo
/// lock site also takes.
pub fn open_exclusive(options: &OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.clone().share_mode(0).open(path)
    }
    #[cfg(unix)]
    {
        let file = options.open(path)?;
        lock(&file)?;
        Ok(file)
    }
}

/// Take an exclusive, non-blocking advisory lock on an open file.
#[cfg(unix)]
pub fn lock(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Whether `open_exclusive` failed only because another handle holds the file.
pub fn contended(error: &io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(error.raw_os_error(), Some(32 | 33))
    }
    #[cfg(unix)]
    {
        error.kind() == io::ErrorKind::WouldBlock
    }
}

/// The error for a feature whose macOS port has not landed yet.
#[cfg(not(windows))]
pub fn unsupported(what: &str) -> anyhow::Error {
    anyhow::anyhow!("{what} is not yet supported on macOS")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exclusive_open_refuses_a_second_holder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("held.lock");
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).read(true).write(true);
        let first = open_exclusive(&options, &path).unwrap();
        let error = open_exclusive(&options, &path).unwrap_err();
        assert!(contended(&error), "{error:?}");
        drop(first);
        open_exclusive(&options, &path).unwrap();
    }
}
