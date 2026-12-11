//! Detached launch on Unix: a new session, null stdio, close-on-exec descriptors.
use anyhow::{Result, ensure};
use std::{
    fs::File,
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    sync::Mutex,
};
pub struct Background {
    child: Mutex<Child>,
    pub pid: u32,
}
impl Background {
    pub fn exit_code(&self) -> Result<Option<u32>> {
        let mut child = self.child.lock().unwrap();
        Ok(child
            .try_wait()?
            .map(|status| status.code().map_or(u32::MAX, |code| code as u32)))
    }
}
pub fn spawn(root: &Path, pid: Option<u32>) -> Result<Background> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("serve")
        .arg("--root")
        .arg(root)
        .arg("--server-child")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(pid) = pid {
        command.arg("--pid").arg(pid.to_string());
    }
    // A new session detaches the server from the terminal's hangup and
    // interrupt signals. Rust opens every other descriptor close-on-exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn()?;
    Ok(Background {
        pid: child.id(),
        child: Mutex::new(child),
    })
}
pub fn redirect_stderr(file: &File) -> Result<()> {
    ensure!(
        unsafe { libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO) } != -1,
        "Cannot open server log"
    );
    Ok(())
}
