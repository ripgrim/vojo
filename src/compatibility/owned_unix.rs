//! Own and reap only the disposable child process group created here.
use anyhow::{Context, Result};
use std::{
    os::unix::process::{CommandExt, ExitStatusExt},
    process::{Command, Stdio},
    sync::Mutex,
};

pub(super) struct Child {
    pid: u32,
    process: Mutex<std::process::Child>,
}
impl Child {
    pub fn spawn(command: &Command) -> Result<Self> {
        let mut child = Command::new(command.get_program());
        child
            .args(command.get_args())
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(cwd) = command.get_current_dir() {
            child.current_dir(cwd);
        }
        for (key, value) in command.get_envs() {
            if let Some(value) = value {
                child.env(key, value);
            } else {
                child.env_remove(key);
            }
        }
        // Verifier Vojos attach to Studio and need root in reserve; Studio itself does not.
        let vojo = std::env::current_exe().is_ok_and(|exe| exe == command.get_program());
        let process =
            crate::elevate::spawn(&mut child, vojo).context("Launching disposable process")?;
        Ok(Self {
            pid: process.id(),
            process: Mutex::new(process),
        })
    }
    pub fn id(&self) -> u32 {
        self.pid
    }
    #[cfg(test)]
    pub fn terminate_process_only(&self) -> Result<()> {
        self.process.lock().unwrap().kill()?;
        Ok(())
    }
    pub fn try_wait(&self) -> Result<Option<u32>> {
        Ok(self
            .process
            .lock()
            .unwrap()
            .try_wait()?
            .map(|s| s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(1)) as u32))
    }
}
impl Drop for Child {
    fn drop(&mut self) {
        let child = self.process.get_mut().unwrap_or_else(|e| e.into_inner());
        // Do not signal a PID after wait has reaped it.
        if matches!(child.try_wait(), Ok(None)) {
            // SAFETY: process_group(0) creates a private group with the child's PID.
            unsafe {
                libc::kill(-(self.pid as i32), libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reaps_only_owned_processes() {
        let child = Child::spawn(Command::new("/bin/sleep").arg("20")).unwrap();
        let pid = child.id();
        let other = Child::spawn(Command::new("/bin/sleep").arg("20")).unwrap();
        drop(child);
        assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
        assert!(other.try_wait().unwrap().is_none());
        other.terminate_process_only().unwrap();
    }
}
