//! Minimal Frida Core 17.11.0 ABI. All handles and calls stay on one owner thread.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr::null_mut,
    sync::mpsc,
    time::{Duration, Instant},
};
type Ptr = *mut c_void;
#[repr(C)]
struct GError {
    domain: u32,
    code: i32,
    message: *const c_char,
}
unsafe extern "C" {
    fn frida_init();
    fn frida_device_manager_new() -> Ptr;
    fn frida_device_manager_get_device_by_type_sync(
        manager: Ptr,
        kind: i32,
        timeout: i32,
        cancel: Ptr,
        error: *mut *mut GError,
    ) -> Ptr;
    fn frida_device_attach_sync(
        device: Ptr,
        pid: u32,
        options: Ptr,
        cancel: Ptr,
        error: *mut *mut GError,
    ) -> Ptr;
    fn frida_session_create_script_sync(
        session: Ptr,
        source: *const c_char,
        options: Ptr,
        cancel: Ptr,
        error: *mut *mut GError,
    ) -> Ptr;
    fn frida_script_load_sync(script: Ptr, cancel: Ptr, error: *mut *mut GError);
    fn frida_script_unload_sync(script: Ptr, cancel: Ptr, error: *mut *mut GError);
    fn frida_script_post(script: Ptr, json: *const c_char, data: Ptr);
    fn frida_session_is_detached(session: Ptr) -> i32;
    fn frida_session_detach_sync(session: Ptr, cancel: Ptr, error: *mut *mut GError);
    fn frida_device_manager_close_sync(manager: Ptr, cancel: Ptr, error: *mut *mut GError);
    fn frida_unref(object: Ptr);
    fn g_error_free(error: *mut GError);
    fn g_main_context_iteration(context: Ptr, may_block: i32) -> i32;
    fn g_signal_connect_data(
        object: Ptr,
        signal: *const c_char,
        callback: Option<unsafe extern "C" fn()>,
        data: Ptr,
        destroy: Option<unsafe extern "C" fn(Ptr, Ptr)>,
        flags: i32,
    ) -> u64;
    fn g_signal_handler_disconnect(object: Ptr, id: u64);
}
/// Studio's process name as the OS reports it.
#[cfg(windows)]
const STUDIO_PROCESS: &str = "VortexStudio.exe";
#[cfg(not(windows))]
const STUDIO_PROCESS: &str = "VortexStudio";
pub fn hash(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes.as_ref()))
}
pub fn processes() -> Value {
    let system = sysinfo::System::new_all();
    json!(system.processes().iter().filter(|(_, p)| p.name().eq_ignore_ascii_case(STUDIO_PROCESS)).map(|(id,p)| json!({"pid":id.as_u32(), "exe":p.exe(), "name":p.name().to_string_lossy(), "started":p.start_time()})).collect::<Vec<_>>())
}
pub(crate) fn identity(pid: u32) -> Result<(std::path::PathBuf, u64)> {
    let system = sysinfo::System::new_all();
    let p = system
        .process(sysinfo::Pid::from_u32(pid))
        .ok_or_else(|| anyhow::anyhow!("Studio PID no longer exists"))?;
    ensure!(
        p.name().eq_ignore_ascii_case(STUDIO_PROCESS),
        "PID is not Vortex Studio"
    );
    Ok((
        p.exe()
            .ok_or_else(|| anyhow::anyhow!("Cannot read process executable"))?
            .to_path_buf(),
        p.start_time(),
    ))
}
unsafe fn check(error: *mut GError) -> Result<()> {
    if !error.is_null() {
        let message = unsafe { CStr::from_ptr((*error).message) }
            .to_string_lossy()
            .into_owned();
        unsafe { g_error_free(error) };
        bail!(message);
    }
    Ok(())
}
unsafe extern "C" fn message(_: Ptr, raw: *const c_char, _: Ptr, data: Ptr) {
    // The callback only copies data into a channel; it never touches bridge state.
    let tx = unsafe { &*(data as *const mpsc::Sender<String>) };
    if !raw.is_null() {
        let _ = tx.send(
            unsafe { CStr::from_ptr(raw) }
                .to_string_lossy()
                .into_owned(),
        );
    }
}
pub struct Bridge {
    pub compatibility: Value,
    manager: Ptr,
    device: Ptr,
    session: Ptr,
    script: Ptr,
    signal: u64,
    sender: Box<mpsc::Sender<String>>,
    receiver: mpsc::Receiver<String>,
    serial: u64,
    pub context: Option<String>,
    failed: bool,
    probe: bool,
}
#[cfg(unix)]
fn privileged<T>(work: impl FnOnce() -> T) -> T {
    crate::elevate::as_root(work)
}
#[cfg(not(unix))]
fn privileged<T>(work: impl FnOnce() -> T) -> T {
    work()
}
impl Bridge {
    pub fn attach(pid: u32) -> Result<Self> {
        Self::attach_mode(pid, None)
    }
    pub(crate) fn attach_for_probe(
        pid: u32,
        verified: &crate::compatibility::probe::ProbeCandidate,
    ) -> Result<Self> {
        Self::attach_mode(pid, Some(verified))
    }
    fn attach_mode(
        pid: u32,
        guards: Option<&crate::compatibility::probe::ProbeCandidate>,
    ) -> Result<Self> {
        let before = identity(pid)?;
        let original = if guards.is_none() {
            Some(crate::compatibility::verify(&before.0)?)
        } else {
            None
        };
        let verified = guards
            .map(|g| &**g)
            .or(original.as_ref())
            .context("Missing attachment contract")?;
        let probe = guards.is_some();
        let mut profile = verified.summary();
        if probe {
            ensure!(
                hash(crate::compatibility::read_image(&before.0)?) == verified.file_sha256,
                "Probe candidate does not match owned Studio executable"
            );
            profile["verified"] = json!(false);
            profile["stage"] = json!("owned_disposable_probe");
        }
        let (tx, rx) = mpsc::channel();
        let mut b = Self {
            compatibility: profile.clone(),
            manager: null_mut(),
            device: null_mut(),
            session: null_mut(),
            script: null_mut(),
            signal: 0,
            sender: Box::new(tx),
            receiver: rx,
            serial: 0,
            context: None,
            failed: false,
            probe,
        };
        // Attaching needs root on macOS; everything after it runs as the person.
        privileged(|| -> Result<()> {
            unsafe {
                frida_init();
                b.manager = frida_device_manager_new();
                let mut error = null_mut();
                b.device = frida_device_manager_get_device_by_type_sync(
                    b.manager,
                    0,
                    5000,
                    null_mut(),
                    &mut error,
                );
                check(error)?;
                b.session =
                    frida_device_attach_sync(b.device, pid, null_mut(), null_mut(), &mut error);
                #[cfg(windows)]
                check(error).context("Frida could not attach to Studio")?;
                #[cfg(target_os = "macos")]
                check(error).context(
                    "Frida could not attach to Studio. macOS requires administrator permission",
                )?;
                let source = CString::new(format!(
                    "const VOJO_BINDINGS={};\nconst VOJO_MODULE_PATH={};\nconst VOJO_PROFILE={};\nconst VOJO_PROBE={};\nconst VOJO_LOCATORS={};\nconst VOJO_EXPECTED_REGISTRY={};\n{}\n{}\n{}\n{}\n{}",
                    serde_json::to_string(&verified.bindings)?,
                    serde_json::to_string(&before.0)?,
                    profile,
                    probe,
                    serde_json::to_string(&verified.locators)?,
                    serde_json::to_string(&verified.expected_registry)?,
                    include_str!("../agents/verify-bindings.js"),
                    include_str!("../agents/agent.js"),
                    include_str!("../agents/instance-agent.js"),
                    include_str!("../agents/output-agent.js"),
                    include_str!("../agents/registry-agent.js")
                ))?;
                b.script = frida_session_create_script_sync(
                    b.session,
                    source.as_ptr(),
                    null_mut(),
                    null_mut(),
                    &mut error,
                );
                check(error).context("Frida could not compile the native guards and bridge")?;
                b.signal = g_signal_connect_data(
                    b.script,
                    c"message".as_ptr(),
                    Some(std::mem::transmute::<
                        unsafe extern "C" fn(Ptr, *const c_char, Ptr, Ptr),
                        unsafe extern "C" fn(),
                    >(message)),
                    (&mut *b.sender as *mut mpsc::Sender<String>).cast(),
                    None,
                    0,
                );
                frida_script_load_sync(b.script, null_mut(), &mut error);
                check(error).context("Frida could not load the native guards and bridge")?;
            }
            Ok(())
        })?;
        let status = b.call("status", json!([]))?;
        ensure!(
            std::path::Path::new(status["module"].as_str().unwrap_or_default()).canonicalize()?
                == before.0.canonicalize()?,
            "Attached module does not match verified binary"
        );
        ensure!(
            identity(pid)? == before,
            "Studio process changed while attaching"
        );
        if !probe {
            b.call("verify_registry", json!([]))?;
        }
        // Exercise the read-only hierarchy/source path before exposing a connection.
        b.call("snapshot", json!([]))?;
        Ok(b)
    }
    pub fn call(&mut self, method: &str, args: Value) -> Result<Value> {
        ensure!(
            !self.failed && unsafe { frida_session_is_detached(self.session) } == 0,
            "Studio disconnected; reconnect before continuing"
        );
        self.serial += 1;
        let request =
            CString::new(json!(["frida:rpc", self.serial, "call", method, args]).to_string())?;
        unsafe { frida_script_post(self.script, request.as_ptr(), null_mut()) };
        let deadline = Instant::now()
            + Duration::from_secs(
                if method == "verify_registry"
                    || (self.probe
                        && matches!(
                            method,
                            "describe" | "describe_registry" | "probe_failures" | "output_probe"
                        ))
                {
                    30
                } else {
                    8
                },
            );
        loop {
            while unsafe { g_main_context_iteration(null_mut(), 0) } != 0 {}
            while let Ok(raw) = self.receiver.try_recv() {
                let msg: Value = serde_json::from_str(&raw)?;
                if msg["type"] == "error" {
                    bail!("Native agent error: {}", msg["description"]);
                }
                if msg["type"] != "send" {
                    continue;
                }
                let p = &msg["payload"];
                if self.probe
                    && let Some(step) = p.get("probe_step").and_then(Value::as_str)
                {
                    eprintln!("Checking reflected callbacks for {step}");
                    continue;
                }
                if p[0] != "frida:rpc" || p[1] != self.serial {
                    continue;
                }
                if p[2] != "ok" {
                    bail!("{}", p[3].as_str().unwrap_or("Native operation failed"));
                }
                let result = p[3].clone();
                if let Some(ctx) = result.get("context").and_then(Value::as_str) {
                    if let Some(expected) = &self.context {
                        ensure!(ctx == expected, "Studio project changed; reconnect");
                    } else {
                        self.context = Some(ctx.to_owned());
                    }
                }
                return Ok(result);
            }
            if Instant::now() >= deadline {
                self.failed = true;
                bail!(
                    "Native RPC {method} timed out; reconnect and inspect current state before retrying"
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for Bridge {
    fn drop(&mut self) {
        unsafe {
            if !self.script.is_null() {
                frida_script_unload_sync(self.script, null_mut(), null_mut());
                if self.signal != 0 {
                    g_signal_handler_disconnect(self.script, self.signal);
                }
                frida_unref(self.script);
            }
            if !self.session.is_null() {
                frida_session_detach_sync(self.session, null_mut(), null_mut());
                frida_unref(self.session);
            }
            if !self.device.is_null() {
                frida_unref(self.device);
            }
            if !self.manager.is_null() {
                frida_device_manager_close_sync(self.manager, null_mut(), null_mut());
                frida_unref(self.manager);
            }
        }
    }
}
