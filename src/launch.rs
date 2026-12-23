//! Detached launch without inheriting the caller's pipes or unrelated handles.
use anyhow::{Result, ensure};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::{
        Console::{STD_ERROR_HANDLE, SetStdHandle},
        Threading::{
            CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CreateProcessW, GetExitCodeProcess,
            PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
        },
    },
};

/// Windows never asks for a password to start the server.
pub fn needs_password() -> bool {
    false
}

pub(crate) fn quote(arg: &OsStr) -> Vec<u16> {
    let mut result = vec![b'"' as u16];
    let mut slashes = 0;
    for ch in arg.encode_wide() {
        if ch == b'\\' as u16 {
            slashes += 1;
            continue;
        }
        result.extend(std::iter::repeat_n(
            b'\\' as u16,
            if ch == b'"' as u16 {
                slashes * 2 + 1
            } else {
                slashes
            },
        ));
        slashes = 0;
        result.push(ch);
    }
    result.extend(std::iter::repeat_n(b'\\' as u16, slashes * 2));
    result.push(b'"' as u16);
    result
}
pub struct Background {
    handle: OwnedHandle,
    pub pid: u32,
}
impl Background {
    pub fn exit_code(&self) -> Result<Option<u32>> {
        if unsafe { WaitForSingleObject(self.handle.as_raw_handle(), 0) } != WAIT_OBJECT_0 {
            return Ok(None);
        }
        let mut code = 0;
        ensure!(
            unsafe { GetExitCodeProcess(self.handle.as_raw_handle(), &mut code) } != 0,
            "Cannot inspect background process"
        );
        Ok(Some(code))
    }
}
pub fn spawn(root: &Path, pid: Option<u32>) -> Result<Background> {
    let exe = std::env::current_exe()?;
    let mut args = vec![
        exe.as_os_str().to_owned(),
        OsString::from("serve"),
        OsString::from("--root"),
        root.as_os_str().to_owned(),
        OsString::from("--server-child"),
    ];
    if let Some(pid) = pid {
        args.extend([OsString::from("--pid"), OsString::from(pid.to_string())]);
    }
    let mut command = Vec::new();
    for arg in args {
        if !command.is_empty() {
            command.push(b' ' as u16);
        }
        command.extend(quote(&arg));
    }
    ensure!(!command.contains(&0), "Command contains NUL");
    command.push(0);
    let application: Vec<_> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // bInheritHandles=FALSE is essential: Rust's default Command inherits every
    // inheritable handle, including a PowerShell output pipe unrelated to stdio.
    let ok = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut process,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    unsafe {
        CloseHandle(process.hThread);
    }
    Ok(Background {
        handle: unsafe { OwnedHandle::from_raw_handle(process.hProcess) },
        pid: process.dwProcessId,
    })
}
pub fn redirect_stderr(file: &File) -> Result<()> {
    ensure!(
        unsafe { SetStdHandle(STD_ERROR_HANDLE, file.as_raw_handle()) } != 0,
        "Cannot open server log"
    );
    Ok(())
}

pub fn log_failure(mut log: &File, error: &anyhow::Error) {
    use std::io::Write;
    let message = format!("{error:#}").replace(['\r', '\n'], " ");
    let _ = writeln!(log, "Server error [{}]: {message}", std::process::id());
}

pub fn failure_detail(path: &Path, start: u64, pid: u32) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut log = File::open(path).ok()?;
    let end = log.metadata().ok()?.len();
    log.seek(SeekFrom::Start(start.max(end.saturating_sub(16384))))
        .ok()?;
    let mut bytes = Vec::new();
    log.take(16384).read_to_end(&mut bytes).ok()?;
    let prefix = format!("Server error [{pid}]: ");
    String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(&prefix).map(str::to_owned))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_reports_the_current_child_failure() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let pid = std::process::id();
        log_failure(file.as_file(), &anyhow::anyhow!("previous failure"));
        let start = file.as_file().metadata().unwrap().len();
        assert_eq!(failure_detail(file.path(), start, pid), None);
        let error = anyhow::anyhow!("append_output: missing").context("Outdated bindings");
        log_failure(file.as_file(), &error);
        assert_eq!(failure_detail(file.path(), start, pid + 1), None);
        assert_eq!(
            failure_detail(file.path(), start, pid).as_deref(),
            Some("Outdated bindings: append_output: missing")
        );
    }
    #[test]
    fn quotes_spaces_quotes_and_trailing_backslashes() {
        for (input, expected) in [
            ("C:\\project name\\", "\"C:\\project name\\\\\""),
            ("say\"hi", "\"say\\\"hi\""),
            ("é", "\"é\""),
        ] {
            assert_eq!(
                String::from_utf16(&quote(OsStr::new(input))).unwrap(),
                expected
            );
        }
    }
}
