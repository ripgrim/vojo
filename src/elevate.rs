//! Root access on macOS. Frida can attach to Studio only as root while macOS
//! developer mode is off, so Vojo starts its sync server through the standard
//! macOS password dialog. The server then works as the person who typed the
//! password, and becomes root only to attach or to start another verifier.
//! Everything it writes stays theirs.
use std::{
    io,
    process::{Child, Command},
    sync::{Mutex, OnceLock},
};

/// `uid:gid` of the person a root Vojo works for.
pub const USER_ENV: &str = "VOJO_USER";
static USER: OnceLock<(u32, u32)> = OnceLock::new();
static ROOT: Mutex<()> = Mutex::new(());

fn check(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn ids(uid: &str, gid: &str) -> Option<(u32, u32)> {
    Some((uid.parse().ok()?, gid.parse().ok()?))
}

/// Run before anything else, while the process has one thread: a root Vojo
/// started for someone (by the password dialog or by sudo) keeps root in
/// reserve and works as them.
pub fn adopt_user() -> io::Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    let env = |key| std::env::var(key).unwrap_or_default();
    let found = env(USER_ENV)
        .split_once(':')
        .and_then(|(uid, gid)| ids(uid, gid))
        .or_else(|| ids(&env("SUDO_UID"), &env("SUDO_GID")));
    let Some((uid, gid)) = found.filter(|&(uid, _)| uid != 0) else {
        return Ok(());
    };
    let home = unsafe {
        let entry = libc::getpwuid(uid);
        (!entry.is_null() && !(*entry).pw_dir.is_null())
            .then(|| std::ffi::CStr::from_ptr((*entry).pw_dir).to_owned())
    };
    unsafe {
        let groups = [gid as libc::gid_t];
        check(libc::setgroups(1, groups.as_ptr()))?;
        check(libc::setegid(gid))?;
        // The saved user ID stays root, so as_root can switch back.
        check(libc::seteuid(uid))?;
        // Paths under HOME are the person's, not root's. Single-threaded here.
        if let Some(home) = home {
            std::env::set_var(
                "HOME",
                std::ffi::OsStr::from_encoded_bytes_unchecked(home.to_bytes()),
            );
        }
        std::env::set_var(USER_ENV, format!("{uid}:{gid}"));
    }
    let _ = USER.set((uid, gid));
    Ok(())
}

/// Whether this process can become root without asking.
pub fn active() -> bool {
    USER.get().is_some()
}

/// Run `work` as root. Without root in reserve, run it as is.
pub fn as_root<T>(work: impl FnOnce() -> T) -> T {
    let Some(&(uid, _)) = USER.get() else {
        return work();
    };
    let _held = ROOT.lock().unwrap_or_else(|e| e.into_inner());
    unsafe { libc::seteuid(0) };
    let result = work();
    unsafe { libc::seteuid(uid) };
    result
}

/// Spawn a child. A Vojo child that attaches to Studio gets root in reserve
/// too (`root`); any other program runs entirely as the person.
pub fn spawn(command: &mut Command, root: bool) -> io::Result<Child> {
    use std::os::unix::process::CommandExt;
    let Some(&(uid, gid)) = USER.get() else {
        return command.spawn();
    };
    as_root(|| {
        if !root {
            command.uid(uid).gid(gid);
        }
        command.spawn()
    })
}
