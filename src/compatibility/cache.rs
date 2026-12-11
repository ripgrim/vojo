//! Per-user receipts are valid only for this executable and verifier revision.
//! The long-running disposable process is always outside the native actor.
use super::Verified;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
struct Receipt {
    schema: u32,
    verifier: String,
    artifact: Verified,
    proof: Value,
}
#[cfg(windows)]
const NATIVE_BUILD: &str = include_str!("../../native-build.json");
#[cfg(not(windows))]
const NATIVE_BUILD: &str = include_str!("../../native-build-macos-arm64.json");
pub(super) fn verifier_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let mut digest = Sha256::new();
        for source in [
            env!("CARGO_PKG_VERSION"),
            include_str!("../../Cargo.lock"),
            include_str!("../../Cargo.toml"),
            include_str!("../main.rs"),
            include_str!("../server.rs"),
            include_str!("../launch.rs"),
            NATIVE_BUILD,
            include_str!("../compatibility.rs"),
            include_str!("../native.rs"),
            include_str!("../engine.rs"),
            include_str!("../files.rs"),
            include_str!("../reconcile.rs"),
            include_str!("cache.rs"),
            include_str!("boundary.rs"),
            include_str!("candidates.rs"),
            include_str!("family.rs"),
            include_str!("graph.rs"),
            include_str!("imports.rs"),
            include_str!("instructions.rs"),
            include_str!("owned.rs"),
            include_str!("probe.rs"),
            include_str!("vrtx.rs"),
            include_str!("../../agents/verify-bindings.js"),
            include_str!("../../agents/agent.js"),
            include_str!("../../agents/instance-agent.js"),
            include_str!("../../agents/output-agent.js"),
            include_str!("../../agents/registry-agent.js"),
            include_str!("../../compatibility/instruction-rules.json"),
            include_str!("../../compatibility/reflection-family.json"),
            include_str!("../../compatibility/dependency-graph.json"),
        ] {
            digest.update((source.len() as u64).to_le_bytes());
            digest.update(source.as_bytes());
        }
        digest.update(include_bytes!("../../tests/fixtures/compatibility.vrtx"));
        format!("{:x}", digest.finalize())
    })
}
fn directory() -> Result<PathBuf> {
    Ok(crate::platform::local_data()?.join("Vojo/compatibility"))
}
fn key(hash: &str) -> Result<String> {
    ensure!(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid Studio image identity"
    );
    Ok(format!("{hash}-{}", verifier_id()))
}
pub(super) fn publish(artifact: &Verified, proof: &Value) -> Result<()> {
    ensure!(
        proof["automatic_compatibility_approved"] == true
            && proof["session_cleanup"] == true
            && proof["behavioral_probe_passed"] == true
            && proof["known_build_allowlist_used"] == false
            && proof["file_sha256"] == artifact.file_sha256
            && proof["boundary"]["approved"] == true,
        "Incomplete compatibility proof cannot be cached"
    );
    ensure!(
        artifact.expected_registry.as_ref() == Some(&proof["registry"]),
        "Registry receipt mismatch"
    );
    let root = directory()?;
    crate::server::private_dir(&root)?;
    crate::files::json_write(
        &root,
        &format!("{}.json", key(&artifact.file_sha256)?),
        &json!({"schema":1,"verifier":verifier_id(),"artifact":artifact,"proof":proof}),
    )
}
pub(super) fn load(hash: &str) -> Result<Verified> {
    let path = directory()?.join(format!("{}.json", key(hash)?));
    let file = File::open(path).context(
        "Studio has no current compatibility receipt; connect to run disposable verification",
    )?;
    ensure!(
        file.metadata()?.len() <= 32 * 1024 * 1024,
        "Compatibility receipt exceeds limit"
    );
    let mut bytes = Vec::new();
    file.take(32 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 32 * 1024 * 1024,
        "Compatibility receipt exceeds limit"
    );
    let receipt: Receipt = serde_json::from_slice(&bytes)?;
    validate_receipt(receipt, hash)
}
fn validate_receipt(receipt: Receipt, hash: &str) -> Result<Verified> {
    ensure!(
        receipt.schema == 1
            && receipt.verifier == verifier_id()
            && receipt.artifact.file_sha256 == hash
            && receipt.proof["file_sha256"] == hash
            && receipt.proof["session_cleanup"] == true
            && receipt.proof["behavioral_probe_passed"] == true
            && receipt.proof["automatic_compatibility_approved"] == true,
        "Compatibility receipt is stale or incomplete"
    );
    ensure!(
        receipt.proof["known_build_allowlist_used"] == false
            && receipt.proof["boundary"]["approved"] == true
            && receipt.proof["boundary"]["scope"] == "vojo_native_abi_boundary",
        "Compatibility receipt has no boundary approval"
    );
    ensure!(
        receipt.artifact.expected_registry.as_ref() == Some(&receipt.proof["registry"]),
        "Missing verified class registry"
    );
    super::boundary::approve(
        &receipt.artifact,
        &receipt.proof["native_failures"],
        &receipt.proof["output_ownership"],
        receipt.proof["image_reads"].as_u64().unwrap_or(0) as usize,
        &receipt.proof["registry"],
    )?;
    Ok(receipt.artifact)
}

/// Studio's own login session, which disposable verification copies.
#[cfg(windows)]
fn studio_session() -> Result<PathBuf> {
    Ok(crate::platform::local_data()?.join("VortexStudio/session.json"))
}
#[cfg(not(windows))]
fn studio_session() -> Result<PathBuf> {
    Err(crate::platform::unsupported(
        "Disposable Studio verification",
    ))
}
pub(crate) async fn ensure_for_pid(pid: u32) -> Result<()> {
    // No macOS build is verified yet: refuse before inspecting the process.
    if cfg!(not(windows)) {
        anyhow::bail!("Attaching to Studio (PID {pid}) is not yet supported on macOS");
    }
    let before = crate::native::identity(pid)?;
    let path = before.0.clone();
    let hash =
        tokio::task::spawn_blocking(move || super::read_image(&path).map(crate::native::hash))
            .await??;
    if load(&hash).is_ok() {
        return Ok(());
    }
    let root = directory()?;
    crate::server::private_dir(&root)?;
    let lock_path = root.join(format!("{}.lock", key(&hash)?));
    let deadline = Instant::now() + Duration::from_secs(360);
    let _lock = loop {
        match crate::platform::open_exclusive(
            OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true),
            &lock_path,
        ) {
            Ok(file) => break file,
            Err(error) if crate::platform::contended(&error) => {
                if load(&hash).is_ok() {
                    return Ok(());
                }
                ensure!(
                    Instant::now() < deadline,
                    "Another compatibility verification is still running"
                );
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(error) => return Err(error.into()),
        }
    };
    if load(&hash).is_ok() {
        return Ok(());
    }
    let session = studio_session()?;
    ensure!(
        session.is_file(),
        "Open Studio from the Vortex website first; disposable verification needs its local session"
    );
    eprintln!(
        "Verifying Studio in disposable projects. Temporary session copies are removed after testing."
    );
    let report_dir = tempfile::Builder::new()
        .prefix("verification-")
        .tempdir_in(&root)?;
    let report_path = report_dir.path().join("report.json");
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("probe-studio")
        .arg(&before.0)
        .arg("--session")
        .arg(session)
        .arg("--report")
        .arg(&report_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Atomic job assignment also covers forced server termination, where
    // kill_on_drop and other Rust destructors cannot run.
    let child = super::owned::Child::spawn(&command)?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        ensure!(
            Instant::now() < deadline,
            "Disposable compatibility verification timed out"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let file =
        File::open(&report_path).context("Verifier exited without a report; connection refused")?;
    ensure!(
        file.metadata()?.len() <= 8 * 1024 * 1024,
        "Verifier response exceeds limit"
    );
    let mut bytes = Vec::new();
    file.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 8 * 1024 * 1024,
        "Verifier response exceeds limit"
    );
    let response: Value = serde_json::from_slice(&bytes).context("Invalid verifier response")?;
    ensure!(
        status == 0,
        "Studio compatibility verification failed; connection refused: {}",
        response["error"]
            .as_str()
            .unwrap_or("unknown verifier error")
    );
    ensure!(
        crate::native::identity(pid)? == before,
        "Selected Studio process changed during verification"
    );
    let proof = &response["result"];
    ensure!(
        proof["automatic_compatibility_approved"] == true && proof["file_sha256"] == hash,
        "Verifier did not approve this Studio build"
    );
    load(&hash)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_names_cannot_escape_and_verifier_identity_is_stable() {
        for hash in ["", "../receipt", &"g".repeat(64)] {
            assert!(key(hash).is_err());
        }
        assert_eq!(verifier_id().len(), 64);
        assert_eq!(verifier_id(), verifier_id());
        assert!(key(&"a".repeat(64)).unwrap().starts_with(&"a".repeat(64)));
    }
    #[test]
    fn old_verifiers_and_partial_proofs_cannot_be_loaded() {
        let hash = "a".repeat(64);
        let make = || Receipt {
            schema: 1,
            verifier: verifier_id().into(),
            artifact: Verified {
                abi: String::new(),
                file_sha256: hash.clone(),
                contract_sha256: String::new(),
                bindings: Default::default(),
                locators: Default::default(),
                expected_registry: None,
            },
            proof: json!({"file_sha256":hash,"session_cleanup":true,"behavioral_probe_passed":true,"automatic_compatibility_approved":true}),
        };
        let mut old = make();
        old.verifier = "previous verifier".into();
        assert!(validate_receipt(old, &hash).is_err());
        let mut incomplete = make();
        incomplete.proof["session_cleanup"] = json!(false);
        assert!(validate_receipt(incomplete, &hash).is_err());
        assert!(validate_receipt(make(), &hash).is_err());
        assert!(validate_receipt(make(), &"b".repeat(64)).is_err());
    }
}
