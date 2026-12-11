use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};

const DATA_VAR: &str = if cfg!(windows) {
    "LOCALAPPDATA"
} else {
    "HOME"
};
#[derive(Clone)]
struct Mock {
    calls: Arc<Mutex<Vec<Value>>>,
    stale: bool,
}
async fn call(State(state): State<Mock>, Json(request): Json<Value>) -> Json<Value> {
    state.calls.lock().unwrap().push(request.clone());
    let value = match request["method"].as_str().unwrap() {
        "sync_status" => json!({"connected":true,"watching":false,"pid":123}),
        "two_way_preview" => {
            json!({"plan_id":"reviewed-plan","actions":[{"kind":"create_local","path":"ReplicatedStorage/Config"}],"conflicts":[{"path":"ServerScriptService/Main","kind":"both_changed"}]})
        }
        "two_way_start" if state.stale => {
            return Json(json!({"error":"Preview is stale; preview again"}));
        }
        "two_way_start" => json!({"watching":true,"errors":[],"conflicts":[{}]}),
        other => panic!("Unexpected mutation: {other}"),
    };
    Json(json!({"result":value}))
}

#[tokio::test]
async fn start_previews_then_watches_and_remembers_folder_without_resolving_conflicts() {
    for stale in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project with spaces");
        std::fs::create_dir(&project).unwrap();
        let root = project.canonicalize().unwrap();
        // Vojo keeps its data in %LOCALAPPDATA% on Windows and under
        // $HOME/Library/Application Support on macOS.
        let home = temp.path().join("appdata");
        let appdata = if cfg!(windows) {
            home.clone()
        } else {
            home.join("Library/Application Support")
        };
        let key = format!(
            "{:x}",
            Sha256::digest(root.to_string_lossy().to_lowercase())
        );
        let state_dir = appdata.join("Vojo").join(key);
        std::fs::create_dir_all(&state_dir).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(
            state_dir.join("server.json"),
            json!({"port":port,"pid":123,"token":"test-only","root":root}).to_string(),
        )
        .unwrap();
        let state = Mock {
            calls: Arc::default(),
            stale,
        };
        let app = Router::new()
            .route("/health", get(|| async { "ok" }))
            .route("/call", post(call))
            .with_state(state.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let cwd = temp.path().to_owned();
        let data = home.clone();
        let output = tokio::task::spawn_blocking(move || {
            Command::new(env!("CARGO_BIN_EXE_vojo"))
                .arg("start")
                .arg(project)
                .args(["--pid", "123", "--yes"])
                .current_dir(cwd)
                .env(DATA_VAR, data)
                .stdin(Stdio::null())
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        assert_eq!(
            output.status.success(),
            !stale,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let calls = state.calls.lock().unwrap().clone();
        assert_eq!(
            calls
                .iter()
                .map(|c| c["method"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "sync_status",
                "sync_status",
                "two_way_preview",
                "two_way_start"
            ]
        );
        assert_eq!(
            calls.last().unwrap()["args"],
            json!({"plan_id":"reviewed-plan","watch":true})
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("conflicts will be left unchanged")
        );
        let preferences = appdata.join("Vojo/projects.json");
        if stale {
            assert!(!preferences.exists());
            assert!(String::from_utf8_lossy(&output.stderr).contains("Preview is stale"));
        } else {
            let remembered: Vec<std::path::PathBuf> =
                serde_json::from_slice(&std::fs::read(preferences).unwrap()).unwrap();
            assert_eq!(remembered, [root]);
            let cwd = temp.path().to_owned();
            let output = tokio::task::spawn_blocking(move || {
                Command::new(env!("CARGO_BIN_EXE_vojo"))
                    .arg("status")
                    .current_dir(cwd)
                    .env(DATA_VAR, home)
                    .output()
                    .unwrap()
            })
            .await
            .unwrap();
            assert!(output.status.success());
            assert!(String::from_utf8_lossy(&output.stdout).contains("connected"));
        }
        server.abort();
    }
}

#[test]
fn unattended_start_requires_explicit_folder_and_pid() {
    for args in [vec![], vec!["start", "--yes"], vec!["start", ".", "--yes"]] {
        let result = Command::new(env!("CARGO_BIN_EXE_vojo"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!result.status.success());
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("requires a folder and --pid")
                || error.contains("Run vojo in a terminal")
        );
    }
}
