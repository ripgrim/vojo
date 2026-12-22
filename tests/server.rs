use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    time::Duration,
};
/// Start without a console window on Windows; a no-op elsewhere.
fn vojo() -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(env!("CARGO_BIN_EXE_vojo"));
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
    command
}
fn local_data() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
            .join("Library/Application Support")
    }
}
struct ChildGuard(Child);
#[cfg(windows)]
#[test]
fn detached_start_reports_the_child_error() {
    let dir = tempfile::tempdir().unwrap();
    let output = vojo()
        .args(["serve", "--background", "--pid", "4294967295", "--root"])
        .arg(dir.path())
        .env("LOCALAPPDATA", dir.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("Studio PID no longer exists"), "{error}");
    assert!(error.contains("server.log"), "{error}");
}
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[tokio::test]
async fn transports_authentication_and_shared_lifetime() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let key = format!(
        "{:x}",
        Sha256::digest(root.to_string_lossy().to_lowercase().as_bytes())
    );
    let state = local_data().join("Vojo").join(key);
    let mut child = ChildGuard(
        vojo()
            .args(["serve", "--root"])
            .arg(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut ep = Value::Null;
    for _ in 0..100 {
        if let Ok(bytes) = std::fs::read(state.join("server.json")) {
            ep = serde_json::from_slice(&bytes).unwrap();
            break;
        }
        assert!(child.0.try_wait().unwrap().is_none(), "Server exited early");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ep.is_object(), "Server did not become ready");
    let url = format!("http://127.0.0.1:{}", ep["port"]);
    let token = ep["token"].as_str().unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        http.get(format!("{url}/health"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.get(format!("{url}/health"))
            .bearer_auth(token)
            .header("Origin", "http://evil.example")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        http.get(format!("{url}/health"))
            .bearer_auth(token)
            .header("Host", "evil.example")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let response=http.post(format!("{url}/mcp")).bearer_auth(token).header("Accept","application/json, text/event-stream").json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"vojo-test","version":"1"}}})).send().await.unwrap();
    assert!(
        response.status().is_success(),
        "HTTP MCP initialize {}",
        response.status()
    );
    assert!(response.text().await.unwrap().contains("vojo"));
    let mut adapter = vojo()
        .args(["mcp", "--root"])
        .arg(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = adapter.stdin.take().unwrap();
    let mut output = BufReader::new(adapter.stdout.take().unwrap());
    writeln!(input,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"stdio-test","version":"1"}}})).unwrap();
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    let init: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "vojo");
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}})
    )
    .unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    let list: Value = serde_json::from_str(&line).unwrap();
    assert!(
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "two_way_resolve")
    );
    writeln!(input,"{}",json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"sync_status","arguments":{}}})).unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    let status: Value = serde_json::from_str(&line).unwrap();
    assert_ne!(status["result"]["isError"], true);
    drop(input);
    let _ = adapter.kill();
    adapter.wait().unwrap();
    assert!(
        http.get(format!("{url}/health"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status()
            .is_success(),
        "Closing MCP must leave server running"
    );
    let second = vojo()
        .args(["serve", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        !second.status.success(),
        "A second server must not own the same root"
    );
    http.post(format!("{url}/stop"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    for _ in 0..50 {
        if child.0.try_wait().unwrap().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        child.0.try_wait().unwrap().is_some(),
        "Graceful stop did not finish"
    );
    assert!(!state.join("server.json").exists());
}
