//! Owned-process behavioral proof. A successful run is evidence, not permission
//! to bypass unresolved ABI contracts in the normal connection path.
use super::{owned::Child, vrtx};
use crate::{engine::Engine, native::Bridge};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const SEED: &[u8] = include_bytes!("../../tests/fixtures/compatibility.vrtx");
const SCRIPT_CLASSES: [&str; 3] = ["Script", "LocalScript", "ModuleScript"];

/// This is deliberately not an attachment permission. Only the disposable
/// runner constructs it, and only its owned child uses the native probe path.
pub(crate) struct ProbeCandidate(super::Verified);
impl std::ops::Deref for ProbeCandidate {
    type Target = super::Verified;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for ProbeCandidate {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

fn equivalent(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equivalent(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, a)| b.get(k).is_some_and(|b| equivalent(a, b)))
        }
        _ => a == b,
    }
}

struct Studio {
    // Field order ensures child exits before the session handle and directory
    // are dropped, on success as well as every error return.
    child: Child,
    _session: File,
    profile: tempfile::TempDir,
}

#[cfg(windows)]
const STUDIO_DATA: &str = "Local/VortexStudio";
#[cfg(target_os = "macos")]
const STUDIO_DATA: &str = "Library/Application Support/VortexStudio";

fn command(exe: &Path, profile: &Path, instance: &str) -> Command {
    let mut command = Command::new(exe);
    command
        .current_dir(exe.parent().unwrap())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("LOCALAPPDATA", profile.join("Local"))
        .env("APPDATA", profile.join("Roaming"))
        .env("VORTEX_INSTANCE", instance)
        .env("VORTEX_STUDIO_NO_UPDATE", "1");
    #[cfg(target_os = "macos")]
    command
        .env("HOME", profile)
        .env("CFFIXED_USER_HOME", profile)
        .env("TMPDIR", profile);
    command
}

impl Studio {
    fn open(exe: &Path, session: &Path, fixture: &Path, parent: &Path) -> Result<Self> {
        let profile = tempfile::Builder::new()
            .prefix("profile-")
            .tempdir_in(parent)?;
        let instance = format!("vojo-probe-{}", uuid::Uuid::new_v4());
        let data = profile
            .path()
            .join(STUDIO_DATA)
            .join(format!("instance-{instance}"));
        fs::create_dir_all(&data)?;
        fs::create_dir_all(profile.path().join("Roaming"))?;
        let source = File::open(session).context("Studio session is unavailable")?;
        ensure!(
            source.metadata()?.len() <= 1024 * 1024,
            "Session exceeds size limit"
        );
        // Windows deletes this handle's file even if the verifier terminates
        // without unwinding. Never print or include session bytes in reports.
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            options
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
        }
        // Elsewhere the copy is owner-only and removed with the profile directory.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut copied = options.open(data.join("session.json"))?;
        let copied_bytes = std::io::copy(&mut source.take(1024 * 1024 + 1), &mut copied)?;
        ensure!(
            copied_bytes <= 1024 * 1024,
            "Session grew beyond the size limit while copying"
        );
        copied.flush()?;
        let mut launch = command(exe, profile.path(), &instance);
        if cfg!(target_os = "macos") {
            // Darwin launches a new process for each invocation.
            launch.arg(fixture);
        }
        let child = Child::spawn(&launch)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        // The scoped log is created after Studio selects its profile. On Windows
        // start without argv first to avoid exiting at the global mutex.
        while !data.join("logs/crash.log").exists() {
            ensure!(
                child.try_wait()?.is_none(),
                "Disposable Studio exited during startup"
            );
            ensure!(
                Instant::now() < deadline,
                "Disposable Studio startup timed out"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        #[cfg(windows)]
        {
            let forwarder = Child::spawn(command(exe, profile.path(), &instance).arg(fixture))?;
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some(status) = forwarder.try_wait()? {
                    ensure!(status == 0, "Studio file forwarding failed");
                    break;
                }
                ensure!(
                    Instant::now() < deadline,
                    "Studio file forwarding timed out"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        // File delivery and game initialization are asynchronous. Readiness is
        // verified by the seed oracle after attachment, never by this delay.
        std::thread::sleep(Duration::from_secs(3));
        ensure!(
            child.try_wait()?.is_none(),
            "Disposable Studio exited while opening fixture"
        );
        Ok(Self {
            child,
            _session: copied,
            profile,
        })
    }
    fn attach(&self, verified: &ProbeCandidate) -> Result<Bridge> {
        Bridge::attach_for_probe(self.child.id(), verified)
    }
    fn recovery(&mut self, expected: &Expected) -> Result<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_secs(150);
        let recovery = self.profile.path().join(STUDIO_DATA).join("recovery");
        let mut last = String::from("No recovery file has been written");
        let mut next_notice = Instant::now() + Duration::from_secs(20);
        loop {
            ensure!(
                self.child.try_wait()?.is_none(),
                "Disposable Studio exited before saving"
            );
            if let Ok(entries) = fs::read_dir(&recovery) {
                for entry in entries {
                    let path = entry?.path();
                    if path.extension().is_none_or(|x| x != "vrtx") {
                        continue;
                    }
                    let file = File::open(&path)?;
                    ensure!(
                        file.metadata()?.len() <= 8 * 1024 * 1024,
                        "Recovery file exceeds limit"
                    );
                    let mut bytes = Vec::new();
                    file.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
                    match expected.check_file(&bytes) {
                        Ok(()) => return Ok(bytes),
                        Err(e) => last = e.to_string(),
                    }
                }
            }
            ensure!(
                Instant::now() < deadline,
                "Recovery proof timed out: {last}"
            );
            if Instant::now() >= next_notice {
                eprintln!("Waiting for Studio recovery save: {last}");
                next_notice = Instant::now() + Duration::from_secs(20);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn prefixed_dirs(
        root: &Path,
        prefix: &str,
    ) -> Result<std::collections::BTreeSet<std::path::PathBuf>> {
        Ok(fs::read_dir(root)?
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry.file_name().to_string_lossy().starts_with(prefix) && entry.path().is_dir()
            })
            .map(|entry| entry.path())
            .collect())
    }
    fn copied_session(root: &Path) -> Option<std::path::PathBuf> {
        for profile in fs::read_dir(root).ok()?.flatten() {
            let studio = profile.path().join(STUDIO_DATA);
            if let Ok(instances) = fs::read_dir(studio) {
                for instance in instances.flatten() {
                    let session = instance.path().join("session.json");
                    if session.is_file() {
                        return Some(session);
                    }
                }
            }
        }
        None
    }
    async fn crash_verifier_parent(command: &Command, root: &Path, pid: u32) -> Result<()> {
        let temporary = std::env::temp_dir().canonicalize()?;
        let cache = crate::platform::local_data()?
            .join("Vojo/compatibility")
            .canonicalize()?;
        let before = prefixed_dirs(&temporary, "vojo-proof-")?;
        let before_reports = prefixed_dirs(&cache, "verification-")?;
        let server = Child::spawn(command)?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let ep = loop {
            if let Some(ep) = crate::server::running(root).await {
                break ep;
            }
            ensure!(
                server.try_wait()?.is_none() && Instant::now() < deadline,
                "Crash-test server did not start"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let connect = tokio::spawn(async move {
            crate::server::remote(&ep, "studio_connect", json!({"pid":pid})).await
        });
        let (profile, session, descendants) = loop {
            let fresh = prefixed_dirs(&temporary, "vojo-proof-")?;
            if let Some((profile, session)) = fresh
                .difference(&before)
                .find_map(|path| copied_session(path).map(|s| (path.clone(), s)))
            {
                let system = sysinfo::System::new_all();
                let children: Vec<_> = system
                    .processes()
                    .values()
                    .filter(|p| p.parent().is_some_and(|p| p.as_u32() == server.id()))
                    .map(|p| p.pid().as_u32())
                    .collect();
                let studios: Vec<_> = system
                    .processes()
                    .values()
                    .filter(|p| p.parent().is_some_and(|p| children.contains(&p.as_u32())))
                    .map(|p| p.pid().as_u32())
                    .collect();
                if !children.is_empty() && !studios.is_empty() {
                    break (profile, session, [children, studios].concat());
                }
            }
            ensure!(
                Instant::now() < deadline,
                "Verifier did not create an owned Studio/session"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        // Keep our outer job alive: only the server's own process is killed.
        // Its kernel-owned verifier job must clean up without Rust destructors.
        server.terminate_process_only()?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let system = sysinfo::System::new_all();
            if !session.exists()
                && descendants
                    .iter()
                    .all(|pid| system.process(sysinfo::Pid::from_u32(*pid)).is_none())
            {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "Forced server exit left its verifier, Studio, or session alive"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = connect.await;
        // The crash removed credentials; remove only newly observed, owned
        // non-secret test directories after all their processes are gone.
        let profile = profile.canonicalize()?;
        ensure!(
            profile.parent() == Some(temporary.as_path()),
            "Unexpected proof cleanup path"
        );
        fs::remove_dir_all(profile)?;
        for report in prefixed_dirs(&cache, "verification-")?.difference(&before_reports) {
            let report = report.canonicalize()?;
            ensure!(
                report.parent() == Some(cache.as_path()),
                "Unexpected report cleanup path"
            );
            fs::remove_dir_all(report)?;
        }
        Ok(())
    }
    #[test]
    #[ignore = "requires Studio, authorized session copy, and a built release executable"]
    fn disposable_server_verifies_then_reconnects_from_cache() -> Result<()> {
        let exe = std::path::PathBuf::from(
            std::env::var_os("VOJO_PROOF_STUDIO").context("VOJO_PROOF_STUDIO")?,
        );
        let vojo = std::path::PathBuf::from(
            std::env::var_os("VOJO_PROOF_VOJO").context("VOJO_PROOF_VOJO")?,
        );
        let session = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
            .join("VortexStudio/session.json");
        let image_hash = crate::native::hash(super::super::read_image(&exe)?);
        ensure!(
            super::super::cache::load(&image_hash).is_err(),
            "This test requires a fresh verifier receipt key"
        );
        let temp = tempfile::Builder::new()
            .prefix("vojo-server-proof-")
            .tempdir()?;
        let fixture = temp.path().join("fixture.vrtx");
        fs::write(&fixture, SEED)?;
        let root = temp.path().join("scripts");
        fs::create_dir(&root)?;
        let root = root.canonicalize()?;
        let report = {
            let studio = Studio::open(&exe, &session, &fixture, temp.path())?;
            let mut command = Command::new(&vojo);
            command
                .arg("serve")
                .arg("--root")
                .arg(&root)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit());
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(crash_verifier_parent(&command, &root, studio.child.id()))?;
            ensure!(
                super::super::cache::load(&image_hash).is_err(),
                "Interrupted verification published approval"
            );
            let server = Child::spawn(&command)?;
            runtime.block_on(async {
                let deadline = Instant::now() + Duration::from_secs(20);
                let ep = loop {
                    if let Some(ep) = crate::server::running(&root).await { break ep; }
                    ensure!(server.try_wait()?.is_none() && Instant::now() < deadline, "Test server did not start");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                };
                let args = json!({"pid":studio.child.id()});
                let first = crate::server::remote(&ep, "studio_connect", args.clone()).await?;
                ensure!(first["connected"] == true, "Automatic connection failed");
                let scripts = crate::server::remote(&ep, "studio_list_scripts", json!({})).await?;
                ensure!(scripts["scripts"].as_array().is_some_and(|s|s.len() == 8), "Seed scripts missing through normal server");
                crate::server::remote(&ep, "studio_disconnect", json!({})).await?;
                let started = Instant::now();
                let cached = crate::server::remote(&ep, "studio_connect", args).await?;
                ensure!(cached["connected"] == true, "Cached connection failed");
                let seconds = started.elapsed().as_secs_f64();
                super::super::cache::load(&image_hash)?;
                crate::server::stop(&root).await?;
                Ok::<_, anyhow::Error>(json!({"uncached_connection":first,"cached_connection":cached,"cached_connect_seconds":seconds,"seed_scripts":8,"forced_server_exit_cleanup":true}))
            })?
        };
        temp.close()
            .context("Server proof profile cleanup failed")?;
        let mut report = report;
        report["session_cleanup"] = json!(true);
        fs::write(
            std::env::var_os("VOJO_SERVER_PROOF").context("VOJO_SERVER_PROOF")?,
            serde_json::to_vec_pretty(&report)?,
        )?;
        Ok(())
    }
    #[test]
    fn failed_launch_removes_session_copy_and_preserves_source() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source-session.json");
        fs::write(&source, b"disposable test credential").unwrap();
        assert!(
            Studio::open(
                &temp.path().join("missing.exe"),
                &source,
                &temp.path().join("fixture.vrtx"),
                temp.path()
            )
            .is_err()
        );
        assert_eq!(fs::read(&source).unwrap(), b"disposable test credential");
        let files = fs::read_dir(temp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(files, vec![std::ffi::OsString::from("source-session.json")]);
    }
    #[test]
    fn oracle_comparison_accepts_numeric_encoding_but_not_different_values() {
        assert!(equivalent(
            &json!({"value":[1,2.0]}),
            &json!({"value":[1.0,2]})
        ));
        assert!(!equivalent(
            &json!({"value":[1,2]}),
            &json!({"value":[1,3]})
        ));
        assert!(!equivalent(
            &json!({"value":[1]}),
            &json!({"value":[1],"extra":true})
        ));
    }
}

#[derive(Default)]
struct Expected {
    scripts: BTreeMap<String, String>,
    instances: BTreeMap<String, (String, BTreeMap<String, Value>)>,
    native_failures: Value,
    output_ownership: Value,
    image_reads: usize,
}
impl Expected {
    fn check_file(&self, bytes: &[u8]) -> Result<()> {
        let rows = vrtx::decode(bytes)?;
        let scripts = rows
            .values()
            .filter(|r| SCRIPT_CLASSES.contains(&r.class.as_str()))
            .count();
        ensure!(scripts == self.scripts.len(), "Saved script count differs");
        for (path, source) in &self.scripts {
            let row = rows
                .get(path)
                .with_context(|| format!("Saved script missing: {path}"))?;
            ensure!(
                row.properties
                    .get("Source")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    == source,
                "Saved source differs: {path}"
            );
        }
        for (path, (class, values)) in &self.instances {
            let row = rows
                .get(path)
                .with_context(|| format!("Saved instance missing: {path}"))?;
            ensure!(row.class == *class, "Saved class differs: {path}");
            for (key, value) in values {
                let flat = value.get("value").unwrap_or(value);
                ensure!(
                    row.properties
                        .get(key)
                        .is_some_and(|actual| equivalent(actual, flat)),
                    "Saved property differs or is omitted: {path}.{key}"
                );
            }
        }
        Ok(())
    }
    fn check_live(&self, engine: &mut Engine) -> Result<()> {
        let scripts = engine.dispatch("studio_list_scripts", json!({}))?;
        let scripts = scripts["scripts"]
            .as_array()
            .context("Missing script inventory")?;
        ensure!(
            scripts.len() == self.scripts.len(),
            "Reopened script count differs"
        );
        for item in scripts {
            let path = item["path"].as_str().context("Missing script path")?;
            let read = engine.dispatch("studio_read_script", json!({"script_id":item["id"]}))?;
            ensure!(
                self.scripts.get(path).is_some_and(|s| read["source"] == *s),
                "Reopened source differs: {path}"
            );
        }
        let inventory = engine.dispatch("studio_list_instances", json!({}))?;
        let inventory = inventory["instances"]
            .as_array()
            .context("Missing instance inventory")?;
        for (path, (class, values)) in &self.instances {
            let matches: Vec<_> = inventory.iter().filter(|i| i["path"] == *path).collect();
            ensure!(
                matches.len() == 1 && matches[0]["class_name"] == *class,
                "Reopened instance differs: {path}"
            );
            let read = engine.dispatch("studio_read_properties", json!({"instance_id":matches[0]["id"],"properties":values.keys().collect::<Vec<_>>()}))?;
            for (key, value) in values {
                ensure!(
                    equivalent(&read["properties"][key], value),
                    "Reopened property differs: {path}.{key}"
                );
            }
        }
        Ok(())
    }
}

fn typed(kind: &str, values: Value) -> Value {
    json!({"type":kind,"value":values})
}
fn inventory_id(engine: &mut Engine, path: &str) -> Result<Value> {
    let inventory = engine.dispatch("studio_list_instances", json!({}))?;
    let found: Vec<_> = inventory["instances"]
        .as_array()
        .context("Missing inventory")?
        .iter()
        .filter(|i| i["path"] == path)
        .collect();
    ensure!(found.len() == 1, "Missing or ambiguous probe parent {path}");
    Ok(found[0]["id"].clone())
}
fn read_script(engine: &mut Engine, path: &str) -> Result<Value> {
    let id = inventory_id(engine, path)?;
    engine.dispatch("studio_read_script", json!({"script_id":id}))
}
fn write_script(engine: &mut Engine, path: &str, source: &str) -> Result<Value> {
    let before = read_script(engine, path)?;
    engine.dispatch(
        "studio_write_script",
        json!({"script_id":before["id"],"expected_sha256":before["sha256"],"source":source}),
    )
}
fn synchronize(engine: &mut Engine) -> Result<()> {
    let plan = engine.dispatch("two_way_preview", json!({}))?;
    ensure!(
        plan["conflicts"].as_array().is_some_and(Vec::is_empty),
        "Unexpected sync conflicts in disposable proof"
    );
    let applied = engine.dispatch(
        "two_way_start",
        json!({"plan_id":plan["plan_id"],"watch":false}),
    )?;
    ensure!(
        applied["errors"].as_array().is_some_and(Vec::is_empty),
        "Probe sync failed"
    );
    Ok(())
}

fn exercise(engine: &mut Engine, marker: &str) -> Result<Expected> {
    eprintln!("Probe: checking fixture and bidirectional script operations");
    let seed = vrtx::decode(SEED)?;
    let mut expected = Expected::default();
    for (path, row) in &seed {
        if !SCRIPT_CLASSES.contains(&row.class.as_str()) {
            continue;
        }
        let source = row.properties["Source"]
            .as_str()
            .context("Seed source missing")?;
        expected.scripts.insert(path.clone(), source.into());
        let suffix = match row.class.as_str() {
            "Script" => ".server.luau",
            "LocalScript" => ".client.luau",
            _ => ".luau",
        };
        let file = engine.root.join(format!("{path}{suffix}"));
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, source)?;
    }
    expected
        .check_live(engine)
        .context("Disposable fixture identity mismatch")?;
    synchronize(engine)?;
    let path = "ReplicatedStorage/RootProbe";
    let file = engine.root.join("ReplicatedStorage/RootProbe.luau");
    let local_source = format!("-- {marker} local\nreturn '雪 🌪'\n");
    fs::write(&file, &local_source)?;
    synchronize(engine)?;
    ensure!(
        read_script(engine, path)?["source"] == local_source,
        "Local-to-Studio sync failed"
    );
    write_script(engine, path, "")?;
    synchronize(engine)?;
    ensure!(
        fs::read_to_string(&file)?.is_empty(),
        "Empty-source Studio-to-local sync failed"
    );
    let long_source = format!("-- {marker} {}\nreturn true\n", "unicode 雪 ".repeat(8192));
    write_script(engine, path, &long_source)?;
    synchronize(engine)?;
    ensure!(
        fs::read_to_string(&file)? == long_source,
        "Long Unicode source sync failed"
    );
    fs::write(&file, "-- local conflict")?;
    write_script(engine, path, "-- studio conflict")?;
    let conflict = engine.dispatch("two_way_conflicts", json!({"path":path}))?;
    ensure!(
        conflict["kind"] == "both_changed",
        "Two-sided conflict was not preserved"
    );
    let merged = format!("-- {marker} merged\nreturn '雪'\n");
    engine.dispatch("two_way_resolve", json!({"path":path,"conflict_id":conflict["conflict_id"],"choice":"merged","source":merged}))?;
    ensure!(
        fs::read_to_string(&file)? == merged && read_script(engine, path)?["source"] == merged,
        "Conflict resolution failed"
    );
    expected.scripts.insert(path.into(), merged);
    let local_new = format!("-- {marker} created on disk");
    fs::write(
        engine
            .root
            .join("ServerScriptService/ProbeLocal.server.luau"),
        &local_new,
    )?;
    synchronize(engine)?;
    expected
        .scripts
        .insert("ServerScriptService/ProbeLocal".into(), local_new);
    let remote_new = format!("return '{marker} created in Studio'");
    engine.dispatch("studio_create_script", json!({"path":"ReplicatedStorage/ProbeRemote","class_name":"ModuleScript","source":remote_new}))?;
    synchronize(engine)?;
    ensure!(
        fs::read_to_string(engine.root.join("ReplicatedStorage/ProbeRemote.luau"))? == remote_new,
        "Studio-side creation did not reach disk"
    );
    expected
        .scripts
        .insert("ReplicatedStorage/ProbeRemote".into(), remote_new);
    let stale = read_script(engine, path)?;
    ensure!(
        engine
            .dispatch(
                "studio_write_script",
                json!({"script_id":stale["id"],"expected_sha256":"stale","source":"must not write"})
            )
            .is_err(),
        "Stale source guard accepted"
    );

    eprintln!("Probe: testing nested module containers and init mapping");
    let package = "ReplicatedStorage/Packages/Fusion";
    for (path, source) in [
        (package.to_owned(), "return {}"),
        (format!("{package}/Animation/Spring"), "return 'spring'"),
    ] {
        engine.dispatch(
            "studio_create_script",
            json!({"path":path,"class_name":"ModuleScript","source":source}),
        )?;
        expected.scripts.insert(path, source.into());
    }
    synchronize(engine)?;
    let parent_file = engine.root.join(format!("{package}/init.luau"));
    ensure!(
        fs::read_to_string(&parent_file)? == "return {}",
        "Module container did not export as init.luau"
    );
    let child_file = engine.root.join(format!("{package}/Animation/Spring.luau"));
    fs::write(&child_file, "return 'local spring'")?;
    fs::write(
        engine
            .root
            .join(format!("{package}/Animation/NewChild.luau")),
        "return 'new child'",
    )?;
    synchronize(engine)?;
    ensure!(
        read_script(engine, &format!("{package}/Animation/Spring"))?["source"]
            == "return 'local spring'",
        "Nested local edit failed"
    );
    expected.scripts.insert(
        format!("{package}/Animation/Spring"),
        "return 'local spring'".into(),
    );
    expected.scripts.insert(
        format!("{package}/Animation/NewChild"),
        "return 'new child'".into(),
    );
    fs::write(&parent_file, "return 'local parent'")?;
    synchronize(engine)?;
    ensure!(
        read_script(engine, package)?["source"] == "return 'local parent'",
        "Init local edit failed"
    );
    write_script(engine, package, "return 'studio parent'")?;
    synchronize(engine)?;
    ensure!(
        fs::read_to_string(&parent_file)? == "return 'studio parent'",
        "Init Studio edit failed"
    );
    expected
        .scripts
        .insert(package.into(), "return 'studio parent'".into());
    let local_package = "ReplicatedStorage/LocalPackage";
    fs::create_dir_all(engine.root.join(local_package))?;
    fs::write(
        engine.root.join(format!("{local_package}/init.luau")),
        "return 'local package'",
    )?;
    fs::write(
        engine.root.join(format!("{local_package}/Child.luau")),
        "return 'local child'",
    )?;
    synchronize(engine)?;
    expected
        .scripts
        .insert(local_package.into(), "return 'local package'".into());
    expected.scripts.insert(
        format!("{local_package}/Child"),
        "return 'local child'".into(),
    );
    expected.check_live(engine)?;

    eprintln!("Probe: creating and editing the thirteen native classes");
    let classes = [
        ("Workspace", "Folder", "ProbeFolder", json!({})),
        ("Workspace/ProbeFolder", "Model", "ProbeModel", json!({})),
        (
            "Workspace/ProbeFolder/ProbeModel",
            "Part",
            "ProbePart",
            json!({"Position":typed("Vector3",json!([7.0,11.0,-3.0])),"Size":typed("Vector3",json!([6.0,2.0,4.0])),"Color":typed("Color3",json!([0.25,0.5,0.75])),"Anchored":false,"CanCollide":false}),
        ),
        (
            "Workspace/ProbeFolder",
            "MeshPart",
            "ProbeMesh",
            json!({"Size":typed("Vector3",json!([2.0,3.0,4.0])),"Transparency":0.5,"MeshId":"/mesh/4242","TextureID":"/texture/2424"}),
        ),
        (
            "StarterGui",
            "ScreenGui",
            "ProbeGui",
            json!({"Enabled":false,"DisplayOrder":17,"ResetOnSpawn":false}),
        ),
        (
            "StarterGui/ProbeGui",
            "Frame",
            "Panel",
            json!({"Position":typed("UDim2",json!([0.5,-100,0.25,17])),"Size":typed("UDim2",json!([0.0,320,0.0,180])),"AnchorPoint":typed("Vector2",json!([0.25,0.75])),"BackgroundColor3":typed("Color3",json!([0.25,0.5,0.75])),"Visible":false}),
        ),
        (
            "StarterGui/ProbeGui/Panel",
            "TextLabel",
            "Title",
            json!({"Text":format!("{marker} 雪 🌪"),"TextSize":27}),
        ),
        (
            "StarterGui/ProbeGui/Panel",
            "TextButton",
            "Button",
            json!({"Text":"probe button 雪"}),
        ),
        (
            "StarterGui/ProbeGui/Panel",
            "ImageLabel",
            "Image",
            json!({"ImageTransparency":0.25}),
        ),
        (
            "StarterGui/ProbeGui/Panel",
            "ImageButton",
            "ImageButton",
            json!({"ImageTransparency":0.75}),
        ),
        (
            "StarterGui/ProbeGui/Panel",
            "UICorner",
            "Corners",
            json!({"CornerRadius":typed("UDim",json!([0.25,17]))}),
        ),
        ("ReplicatedStorage", "RemoteEvent", "ProbeEvent", json!({})),
        (
            "ReplicatedStorage",
            "RemoteFunction",
            "ProbeFunction",
            json!({}),
        ),
    ];
    for (parent, class, name, mut properties) in classes {
        let id = inventory_id(engine, parent)?;
        let created = engine.dispatch(
            "studio_create_instance",
            json!({"parent_id":id,"class_name":class,"name":name,"properties":properties}),
        )?;
        ensure!(
            created["complete"] == true,
            "Incomplete creation: {class}: {}",
            created["error"]
        );
        properties["Name"] = json!(name);
        expected.instances.insert(
            format!("{parent}/{name}"),
            (class.into(), serde_json::from_value(properties)?),
        );
    }
    let part_path = "Workspace/ProbeFolder/ProbeModel/ProbePart";
    let part_id = inventory_id(engine, part_path)?;
    let part = engine.dispatch(
        "studio_read_properties",
        json!({"instance_id":part_id,"properties":["Name","Position"]}),
    )?;
    let parent = inventory_id(engine, "Workspace/ProbeFolder")?;
    let moved = engine.dispatch(
        "studio_reparent_instance",
        json!({"instance_id":part_id,"parent_id":parent,"expected_sha256":part["sha256"]}),
    )?;
    ensure!(moved["complete"] == true, "Reparent probe failed");
    let row = expected.instances.remove(part_path).unwrap();
    expected
        .instances
        .insert("Workspace/ProbeFolder/ProbePart".into(), row);
    expected.check_live(engine)?;
    eprintln!("Probe: exercising native rejections and guarded result buffers");
    expected.native_failures = engine
        .bridge
        .as_mut()
        .unwrap()
        .call("probe_failures", json!([part_id]))?;
    for key in [
        "resolution_rejected",
        "property_read_rejected",
        "property_write_rejected",
        "creation_rejected",
        "canaries_intact",
    ] {
        ensure!(
            expected.native_failures[key] == true,
            "Native rejection/cleanup probe failed: {key}"
        );
    }
    for path in [
        "StarterGui/ProbeGui/Panel/Image",
        "StarterGui/ProbeGui/Panel/ImageButton",
    ] {
        let id = inventory_id(engine, path)?;
        let read = engine.dispatch(
            "studio_read_properties",
            json!({"instance_id":id,"properties":["Image"]}),
        )?;
        ensure!(
            read["properties"]["Image"].is_string(),
            "Native Image getter did not return a String"
        );
        expected.image_reads += 1;
    }
    eprintln!("Probe: checking Output delivery");
    for level in ["info", "warning", "error"] {
        let output = engine.bridge.as_mut().unwrap().call(
            "output",
            json!([level, format!("Vojo verification {marker} {level}")]),
        )?;
        ensure!(output["delivered"] == true, "Output probe failed");
    }
    eprintln!("Probe: exercising Output growth, Unicode ownership and eviction");
    expected.output_ownership = engine
        .bridge
        .as_mut()
        .unwrap()
        .call("output_probe", json!([marker]))?;
    ensure!(
        expected.output_ownership["appends"] == 2003
            && expected.output_ownership["history_count"] == 2000
            && expected.output_ownership["oldest_verified"] == true,
        "Output ownership probe failed"
    );
    Ok(expected)
}

const WINDOWS_BINDINGS: &str = "Vojo's Windows bindings may be out of date for this Studio build. Run `vojo update` and retry. If it still fails, report this compatibility error";

/// Explicit session path is consent to make short-lived copies for these owned
/// test processes. No existing Studio PID or user project can be selected.
pub fn run(executable: &Path, session: &Path) -> Result<Value> {
    let exe = executable.canonicalize()?;
    let image = super::read_image(&exe)?;
    eprintln!("Checking full-function, caller, ownership table and data contracts");
    let mut verified = if cfg!(target_os = "macos") {
        ProbeCandidate(super::macho::preflight(&image)?)
    } else {
        let bindings = super::family::preflight(&image).context(WINDOWS_BINDINGS)?;
        let registry_location =
            super::family::registry_location(&image, &bindings).context(WINDOWS_BINDINGS)?;
        let mut verified = ProbeCandidate(super::Verified {
            abi: "vortex-native-family-candidate-v1".into(),
            file_sha256: crate::native::hash(&image),
            contract_sha256: crate::native::hash(concat!(
                include_str!("../../compatibility/instruction-rules.json"),
                include_str!("../../compatibility/reflection-family.json"),
                include_str!("../../compatibility/dependency-graph.json")
            )),
            bindings,
            locators: BTreeMap::new(),
            expected_registry: None,
        });
        verified
            .locators
            .insert("class_registry".into(), registry_location);
        let dependency_preflight = super::graph::check(&image, &verified.bindings, None, None)
            .context(WINDOWS_BINDINGS)?;
        verified.bindings.extend(dependency_preflight.bindings);
        verified
    };
    let static_guards = verified.bindings.len();
    let temp = tempfile::Builder::new().prefix("vojo-proof-").tempdir()?;
    let fixture = temp.path().join("fixture.vrtx");
    fs::write(&fixture, SEED)?;
    let marker = uuid::Uuid::new_v4().to_string();
    eprintln!("Opening fixture in owned disposable Studio");
    let (expected, saved, descriptors, dependency_report, registry) = {
        let mut studio = Studio::open(&exe, session, &fixture, temp.path())?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let mut engine = Engine::new(root)?;
        engine.bridge = Some(Box::new(studio.attach(&verified)?));
        eprintln!("Checking script sync, creation, conflicts, native classes and Output");
        let expected = exercise(&mut engine, &marker)?;
        eprintln!("Probe: capturing reflected callback contracts");
        let descriptors = engine
            .bridge
            .as_mut()
            .unwrap()
            .call("describe", json!([]))
            .context("Descriptor capture failed")?;
        eprintln!("Probe: capturing hierarchy callbacks from the complete class registry");
        let registry = engine
            .bridge
            .as_mut()
            .unwrap()
            .call("describe_registry", json!([]))?;
        for (class, descriptor) in descriptors
            .as_object()
            .context("Missing class descriptors")?
        {
            ensure!(
                registry["classes"][class]["descriptor"] == descriptor["descriptor"],
                "Registry disagrees with resolved instance class {class}"
            );
        }
        let dependency_report = if cfg!(target_os = "macos") {
            super::arm64_profile::validate_registry(&verified, &registry)?;
            let reference: Value = serde_json::from_str(super::arm64_profile::PROFILE)?;
            json!({"direct_dependencies":reference["direct_dependencies"],"guard_count":verified.bindings.len()})
        } else {
            verified
                .bindings
                .extend(super::family::validate(&image, &descriptors).context(WINDOWS_BINDINGS)?);
            verified.bindings.extend(
                super::family::validate_registry(&image, &registry).context(WINDOWS_BINDINGS)?,
            );
            let dependencies = super::graph::check(
                &image,
                &verified.bindings,
                Some(&descriptors),
                Some(&registry),
            )
            .context(WINDOWS_BINDINGS)?;
            verified.bindings.extend(dependencies.bindings);
            dependencies.report
        };
        eprintln!("Checking Studio recovery save with independent VRTX decoder");
        let bytes = studio.recovery(&expected)?;
        // Detach before terminating only the process owned by this scope.
        drop(engine);
        (expected, bytes, descriptors, dependency_report, registry)
    };
    let saved_path = temp.path().join("saved.vrtx");
    fs::write(&saved_path, &saved)?;
    eprintln!("Reopening saved artifact in a second clean Studio process");
    {
        let studio = Studio::open(&exe, session, &saved_path, temp.path())?;
        let root = temp.path().join("reopened");
        fs::create_dir(&root)?;
        let mut engine = Engine::new(root)?;
        engine.bridge = Some(Box::new(studio.attach(&verified)?));
        expected.check_live(&mut engine)?;
        let reopened_descriptors = engine
            .bridge
            .as_mut()
            .unwrap()
            .call("describe", json!([]))?;
        ensure!(
            descriptors == reopened_descriptors,
            "Descriptors changed across fresh-process reopen"
        );
        let reopened_registry = engine
            .bridge
            .as_mut()
            .unwrap()
            .call("describe_registry", json!([]))?;
        ensure!(
            registry == reopened_registry,
            "Class registry contracts changed after reopening"
        );
        drop(engine);
    }
    // Report success only after synchronous profile/session cleanup succeeds.
    temp.close()
        .context("Probe passed but temporary profile cleanup failed")?;
    let boundary = super::boundary::approve(
        &verified,
        &expected.native_failures,
        &expected.output_ownership,
        expected.image_reads,
        &registry,
    )?;
    #[cfg(windows)]
    {
        verified.abi = "vortex-native-family-v1".into();
    }
    verified.expected_registry = Some(registry.clone());
    let report = json!({"behavioral_probe_passed":true,"automatic_compatibility_approved":true,
        "known_build_allowlist_used":cfg!(target_os="macos"),
        "file_sha256":verified.file_sha256,"fixture_sha256":crate::native::hash(SEED),
        "saved_sha256":crate::native::hash(&saved),"scripts":expected.scripts.len(),
        "native_classes":expected.instances.len(),"session_cleanup":true,"descriptors":descriptors,
        "static_guards":static_guards,"loaded_guards_on_reopen":verified.bindings.len(),
        "dependency_coverage":dependency_report,
        "registry":registry,
        "native_failures":expected.native_failures,"output_ownership":expected.output_ownership,"image_reads":expected.image_reads,
        "boundary":boundary,"remaining_gates":[],
        "cross_version_tested":false});
    super::cache::publish(&verified, &report)?;
    Ok(report)
}
