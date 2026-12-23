//! Detached launch on Unix: a new session, null stdio, close-on-exec descriptors.
//! On macOS the server needs root to attach to Studio, so a launch from an
//! ordinary account goes through the standard macOS password dialog.
use anyhow::{Result, ensure};
use std::{
    fs::File,
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    sync::Mutex,
};
pub struct Background {
    /// None when the password dialog started the server, which then is not
    /// this process's child.
    child: Option<Mutex<Child>>,
    pub pid: u32,
}
impl Background {
    pub fn exit_code(&self) -> Result<Option<u32>> {
        let Some(child) = &self.child else {
            // A root process answers EPERM while it lives.
            let alive = unsafe { libc::kill(self.pid as libc::pid_t, 0) } == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
            return Ok((!alive).then_some(u32::MAX));
        };
        let mut child = child.lock().unwrap();
        Ok(child
            .try_wait()?
            .map(|status| status.code().map_or(u32::MAX, |code| code as u32)))
    }
}
/// Whether starting the server will ask for the Mac's password.
pub fn needs_password() -> bool {
    cfg!(target_os = "macos")
        && unsafe { libc::geteuid() } != 0
        && !crate::elevate::active()
        && std::env::var_os("VOJO_NO_ELEVATE").is_none()
}
pub fn spawn(root: &Path, pid: Option<u32>) -> Result<Background> {
    let exe = std::env::current_exe()?;
    let mut args = vec![
        "serve".into(),
        "--root".into(),
        root.as_os_str().to_owned(),
        "--server-child".into(),
    ];
    if let Some(pid) = pid {
        args.extend(["--pid".into(), pid.to_string().into()]);
    }
    if needs_password() {
        return elevated(&exe, &args);
    }
    let mut command = Command::new(exe);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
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
    let child = crate::elevate::spawn(&mut command, true)?;
    Ok(Background {
        pid: child.id(),
        child: Some(Mutex::new(child)),
    })
}

/// Quote for /bin/sh.
fn shell(arg: &std::ffi::OsStr) -> String {
    format!("'{}'", arg.to_string_lossy().replace('\'', r"'\''"))
}
/// The shell command the password dialog runs as root: start the server in
/// the background and print its PID.
fn root_command(exe: &Path, args: &[std::ffi::OsString]) -> String {
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let mut line = format!(
        "{}={uid}:{gid} {}",
        crate::elevate::USER_ENV,
        shell(exe.as_os_str())
    );
    for arg in args {
        line.push(' ');
        line.push_str(&shell(arg));
    }
    line + " </dev/null >/dev/null 2>&1 & echo $!"
}
/// An AppleScript string literal.
fn applescript(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}
fn elevated(exe: &Path, args: &[std::ffi::OsString]) -> Result<Background> {
    let script = format!(
        "do shell script {} with prompt {} with administrator privileges",
        applescript(&root_command(exe, args)),
        applescript(
            "Vojo needs your Mac password to connect to Vortex Studio. macOS only lets an administrator connect one app to another."
        )
    );
    let output = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .stdin(Stdio::null())
        .output()?;
    let error = String::from_utf8_lossy(&output.stderr);
    ensure!(
        !error.contains("-128"),
        "You cancelled the password prompt, so Vojo did not connect to Studio"
    );
    ensure!(
        output.status.success() || !error.trim().is_empty(),
        "The password prompt closed, so Vojo did not connect to Studio"
    );
    ensure!(
        output.status.success(),
        "macOS did not accept the password: {}",
        error.trim()
    );
    let pid = String::from_utf8_lossy(&output.stdout).trim().parse()?;
    Ok(Background { child: None, pid })
}
pub fn redirect_stderr(file: &File) -> Result<()> {
    ensure!(
        unsafe { libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO) } != -1,
        "Cannot open server log"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quotes_the_root_command() {
        let line = root_command(
            Path::new("/Apps/Vo'jo"),
            &["--root".into(), "/My \"Game\"".into()],
        );
        assert!(line.contains(r"'/Apps/Vo'\''jo' '--root' '/My "));
        assert!(line.ends_with("& echo $!"));
        let script = applescript(&line);
        assert!(script.contains(r#"\"Game\""#));
    }
}
