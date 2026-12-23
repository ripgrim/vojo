use crate::{engine::Engine, files, native};
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
#[derive(Clone, Serialize, Deserialize)]
pub struct Endpoint {
    pub port: u16,
    pub token: String,
    pub pid: u32,
    pub root: PathBuf,
}
pub fn state_dir(root: &Path) -> Result<PathBuf> {
    Ok(crate::platform::local_data()?
        .join("Vojo")
        .join(native::hash(root.to_string_lossy().to_lowercase())))
}
pub fn endpoint(root: &Path) -> Result<Endpoint> {
    let ep: Endpoint = serde_json::from_slice(&fs::read(state_dir(root)?.join("server.json"))?)?;
    // The state key folds case, which can join distinct roots on a
    // case-sensitive volume; never route a command to another root's server.
    ensure!(
        same_root(&ep.root, root),
        "The running server belongs to {}, not this folder",
        ep.root.display()
    );
    Ok(ep)
}
#[cfg(unix)]
fn same_root(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}
#[cfg(windows)]
fn same_root(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}
pub async fn background(root: &Path, pid: Option<u32>) -> Result<Endpoint> {
    let dir = state_dir(root)?;
    fs::create_dir_all(&dir)?;
    let log = dir.join("server.log");
    let start = fs::metadata(&log).map_or(0, |meta| meta.len());
    let child = crate::launch::spawn(root, pid)?;
    for _ in 0..600 {
        if let Some(status) = child.exit_code()? {
            #[cfg(windows)]
            if let Some(detail) = crate::launch::failure_detail(&log, start, child.pid) {
                anyhow::bail!("Server exited ({status}): {detail}\nLog: {}", log.display());
            }
            // Surface the server's own last error instead of only a log path.
            #[cfg(unix)]
            if let Some(reason) = fs::read(&log).ok().and_then(|bytes| {
                let text = String::from_utf8_lossy(bytes.get(start as usize..)?).into_owned();
                // main's error is "Error: <message>" followed by its causes.
                let lines: Vec<&str> = text.lines().map(str::trim).collect();
                lines
                    .iter()
                    .rposition(|l| l.starts_with("Error: "))
                    .map(|i| lines[i].trim_start_matches("Error: ").to_owned())
                    .or_else(|| {
                        lines
                            .iter()
                            .rev()
                            .find(|l| !l.is_empty())
                            .map(|l| (*l).to_owned())
                    })
            }) {
                anyhow::bail!("{reason}");
            }
            anyhow::bail!("Server exited ({status}); inspect {}", log.display());
        }
        if let Ok(ep) = endpoint(root)
            && ep.pid == child.pid
        {
            return Ok(ep);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    anyhow::bail!("Server is still starting; check vojo status and server.log")
}
/// The version a running server reports, if it answers.
pub async fn version(ep: &Endpoint) -> Option<String> {
    let v: Value = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?
        .get(format!("http://127.0.0.1:{}/health", ep.port))
        .bearer_auth(&ep.token)
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    v["version"].as_str().map(str::to_owned)
}
pub async fn running(root: &Path) -> Option<Endpoint> {
    let ep = endpoint(root).ok()?;
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?
        .get(format!("http://127.0.0.1:{}/health", ep.port))
        .bearer_auth(&ep.token)
        .send()
        .await
        .ok()?;
    response.status().is_success().then_some(ep)
}
#[cfg(unix)]
pub(crate) fn private_dir(path: &Path) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    fs::create_dir_all(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() },
        "Server credential directory is not owned by the current user"
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|_| anyhow::anyhow!("Cannot restrict server credential directory"))?;
    Ok(())
}
#[cfg(windows)]
pub(crate) fn private_dir(path: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    fs::create_dir_all(path)?;
    let user = std::process::Command::new("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .creation_flags(0x08000000)
        .output()?;
    ensure!(
        user.status.success(),
        "Cannot determine current Windows user"
    );
    let text = String::from_utf8(user.stdout)?;
    let sid = text
        .trim()
        .split(',')
        .next_back()
        .unwrap_or("")
        .trim_matches('"');
    ensure!(sid.starts_with("S-1-"), "Cannot determine user SID");
    let result = std::process::Command::new("icacls.exe")
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &format!("*{sid}:(OI)(CI)F")])
        .creation_flags(0x08000000)
        .output()?;
    ensure!(
        result.status.success(),
        "Cannot restrict server credential directory"
    );
    Ok(())
}
fn exclusive(path: &Path) -> Result<File> {
    Ok(crate::platform::open_exclusive(
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true),
        path,
    )?)
}
struct Work {
    method: String,
    args: Value,
    reply: oneshot::Sender<std::result::Result<Value, String>>,
}
#[derive(Clone)]
struct Actor(mpsc::SyncSender<Work>);
impl Actor {
    async fn call(&self, method: &str, args: Value) -> Result<Value> {
        if method == "studio_connect" {
            let current = self.request("sync_status", json!({})).await?;
            ensure!(
                current["connected"] != true,
                "Disconnect the current Studio connection first"
            );
            let pid = args["pid"]
                .as_u64()
                .filter(|v| *v > 0 && *v <= u32::MAX as u64)
                .ok_or_else(|| anyhow::anyhow!("pid must be a positive u32"))?
                as u32;
            crate::compatibility::cache::ensure_for_pid(pid).await?;
        }
        self.request(method, args).await
    }
    async fn request(&self, method: &str, args: Value) -> Result<Value> {
        let (tx, rx) = oneshot::channel();
        self.0
            .try_send(Work {
                method: method.into(),
                args,
                reply: tx,
            })
            .map_err(|e| anyhow::anyhow!("Server queue unavailable: {e}"))?;
        // No automatic retry: a timed-out mutation may already have completed.
        tokio::time::timeout(Duration::from_secs(180), rx)
            .await
            .map_err(|_| {
                anyhow::anyhow!("Operation still running; inspect status before retrying")
            })??
            .map_err(anyhow::Error::msg)
    }
}
fn worker(
    root: PathBuf,
    pid: Option<u32>,
) -> (
    Actor,
    std::thread::JoinHandle<()>,
    oneshot::Receiver<std::result::Result<(), String>>,
) {
    let (tx, rx) = mpsc::sync_channel::<Work>(64);
    let (ready_tx, ready_rx) = oneshot::channel();
    let handle = std::thread::spawn(move || {
        let init = Engine::new(root.clone());
        let mut engine = match init {
            Ok(v) => v,
            Err(e) => {
                let _ = ready_tx.send(Err(e.to_string()));
                return;
            }
        };
        let mut pid_lock = None;
        let connect = |engine: &mut Engine, pid: u32| -> Result<File> {
            ensure!(
                engine.bridge.is_none(),
                "Disconnect the current Studio connection first"
            );
            let dir = crate::platform::local_data()?.join("Vojo");
            fs::create_dir_all(&dir)?;
            let lock = exclusive(&dir.join(format!("studio-{pid}.lock")))
                .map_err(|_| anyhow::anyhow!("Another Vojo server owns this Studio process"))?;
            engine.bridge = Some(Box::new(native::Bridge::attach(pid)?));
            engine.pid = Some(pid);
            engine.event("info", "Connected");
            Ok(lock)
        };
        if let Some(pid) = pid {
            match connect(&mut engine, pid) {
                Ok(l) => pid_lock = Some(l),
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            }
        }
        let _ = ready_tx.send(Ok(()));
        let mut tick = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_millis(300)) {
                Ok(work) => {
                    if work.method == "__shutdown" {
                        let _ = work.reply.send(Ok(json!({"stopped":true})));
                        break;
                    }
                    if work.reply.is_closed() {
                        continue;
                    }
                    let result = if work.method == "studio_connect" {
                        (|| -> Result<Value> {
                            let pid = work.args["pid"]
                                .as_u64()
                                .filter(|n| *n > 0 && *n <= u32::MAX as u64)
                                .ok_or_else(|| anyhow::anyhow!("pid must be a positive u32"))?
                                as u32;
                            pid_lock = Some(connect(&mut engine, pid)?);
                            engine.dispatch("sync_status", json!({}))
                        })()
                    } else {
                        engine.dispatch(&work.method, work.args)
                    };
                    if work.method == "studio_disconnect" {
                        pid_lock = None;
                    }
                    let _ = work.reply.send(result.map_err(|e| e.to_string()));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if tick.elapsed() >= Duration::from_millis(300) {
                engine.tick();
                tick = Instant::now();
            }
        }
        engine.watching = false;
        drop(engine);
        drop(pid_lock);
    });
    (Actor(tx), handle, ready_rx)
}
pub fn tools() -> Vec<Tool> {
    let mut result = Vec::new();
    let definitions = [
        (
            "studio_processes",
            "List Studio processes without attaching.",
            "",
            "",
        ),
        (
            "studio_connect",
            "Discover bindings and verify compatibility in disposable projects before attaching to an explicit PID. First connection can take several minutes; temporary Studio session copies are deleted after verification.",
            "pid:integer",
            "pid",
        ),
        (
            "studio_disconnect",
            "Stop watching and detach. Studio stays open.",
            "",
            "",
        ),
        (
            "sync_status",
            "Connection, watcher, conflicts, and Output delivery status.",
            "",
            "",
        ),
        (
            "studio_list_scripts",
            "List scripts, including unopened scripts, across the four services.",
            "",
            "",
        ),
        (
            "studio_read_script",
            "Read source and SHA-256 for a guarded edit.",
            "script_id:string",
            "script_id",
        ),
        (
            "studio_write_script",
            "Write reviewed source with backup, compare-and-swap, and readback.",
            "script_id:string,expected_sha256:string,source:string",
            "script_id,expected_sha256,source",
        ),
        (
            "studio_create_script",
            "Create a script under a canonical service path, including missing folders.",
            "path:string,class_name:string,source:string",
            "path,class_name,source",
        ),
        (
            "studio_instance_schema",
            "Supported part/GUI classes, properties, value types, and limits.",
            "",
            "",
        ),
        (
            "studio_list_instances",
            "List instance IDs, paths, classes, and parent IDs.",
            "",
            "",
        ),
        (
            "studio_read_properties",
            "Read selected properties and a review token bound to values and identity.",
            "instance_id:string,properties:array",
            "instance_id,properties",
        ),
        (
            "studio_set_properties",
            "Set previously read properties with the exact review token. Inspect complete/partial results.",
            "instance_id:string,properties:object,expected_sha256:string",
            "instance_id,properties,expected_sha256",
        ),
        (
            "studio_create_instance",
            "Create a supported part or GUI under an explicit parent. Inspect complete/partial results.",
            "parent_id:string,class_name:string,name:string,properties:object",
            "parent_id,class_name,name",
        ),
        (
            "studio_reparent_instance",
            "Move a reviewed instance using its review token, with cycle and script-container guards.",
            "instance_id:string,parent_id:string,expected_sha256:string",
            "instance_id,parent_id,expected_sha256",
        ),
        (
            "two_way_preview",
            "Preview local and Studio changes without writing either source. Returns a plan ID.",
            "",
            "",
        ),
        (
            "two_way_start",
            "Apply an unchanged preview and optionally watch both sides. Missing scripts are created; conflicts block their paths.",
            "plan_id:string,watch:boolean",
            "plan_id",
        ),
        (
            "two_way_stop",
            "Stop watching. Retain baseline, backups and conflict artifacts.",
            "",
            "",
        ),
        (
            "two_way_conflicts",
            "Read current conflicts and base/local/Studio sources. Optionally select one path.",
            "path:string",
            "",
        ),
        (
            "two_way_resolve",
            "Resolve a reviewed conflict with local, studio, or merged source. Missing sides are restored, never deleted.",
            "path:string,conflict_id:string,choice:string,source:string",
            "path,conflict_id,choice",
        ),
        (
            "sync_undo",
            "Restore the previous bridge source if Studio has not changed. Stop watching first; local file remains unchanged.",
            "script_id:string",
            "script_id",
        ),
    ];
    for (name, description, fields, required) in definitions {
        let mut props = serde_json::Map::new();
        for f in fields.split(',').filter(|s| !s.is_empty()) {
            let (k, t) = f.split_once(':').unwrap();
            let mut spec = json!({"type":t});
            if t == "array" {
                spec["items"] = json!({"type":"string"});
                spec["maxItems"] = json!(64);
                spec["minItems"] = json!(1);
                spec["uniqueItems"] = json!(true);
            }
            props.insert(k.into(), spec);
        }
        let tool = json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":props,"required":required.split(',').filter(|s|!s.is_empty()).collect::<Vec<_>>(),"additionalProperties":false}});
        result.push(serde_json::from_value(tool).expect("static tool schema"));
    }
    result
}
#[derive(Clone)]
enum Backend {
    Local(Actor),
    Remote(PathBuf),
}
#[derive(Clone)]
struct Mcp(Backend);
impl Mcp {
    async fn call(&self, method: &str, args: Value) -> Result<Value> {
        match &self.0 {
            Backend::Local(a) => a.call(method, args).await,
            Backend::Remote(root) => remote(&endpoint(root)?, method, args).await,
        }
    }
}
impl ServerHandler for Mcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(Implementation::new("vojo",env!("CARGO_PKG_VERSION"))).with_instructions("Vojo controls one explicit Vortex Studio process and project root. Windows x64. Native bindings are discovered automatically. New builds are verified in disposable Studio projects using temporary local session copies, deleted after testing. Approval is cached per build and verifier; unverified contracts are refused. First connection can take several minutes. Preview two-way sync before starting. Read before guarded writes; inspect conflicts and partial results. Deletions never propagate automatically. Object edits are direct Studio edits, not file sync. Save/export in Studio; native edits reset Studio undo history. Backups and guarded source undo are available. Reconnect after changing projects. No execution or cloud publishing tools.")
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools()))
    }
    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools().into_iter().find(|t| t.name == name)
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        Ok(match self
            .call(&request.name, json!(request.arguments.unwrap_or_default()))
            .await
        {
            Ok(v) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e.to_string())]),
        }
        .into())
    }
}
#[derive(Clone)]
struct HttpState {
    actor: Actor,
    token: String,
    authority: String,
    stop: tokio_util::sync::CancellationToken,
}
async fn auth(State(s): State<HttpState>, req: Request, next: Next) -> Response {
    if req.headers().get("host").and_then(|v| v.to_str().ok()) != Some(&s.authority)
        || req.headers().contains_key("origin")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        != Some(&format!("Bearer {}", s.token))
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(req).await
}
async fn call_route(State(s): State<HttpState>, Json(a): Json<Value>) -> Json<Value> {
    let result = match a["method"].as_str() {
        Some(method) if tools().iter().any(|t| t.name == method) => {
            s.actor.call(method, a["args"].clone()).await
        }
        _ => Err(anyhow::anyhow!("Unknown tool")),
    };
    Json(match result {
        Ok(v) => json!({"result":v}),
        Err(e) => json!({"error":e.to_string()}),
    })
}
pub async fn serve(root: PathBuf, pid: Option<u32>) -> Result<()> {
    let dir = state_dir(&root)?;
    private_dir(&dir)?;
    let _lock = exclusive(&dir.join("server.lock"))
        .map_err(|_| anyhow::anyhow!("Vojo is already running for this root"))?;
    let (legacy, _pins) = files::pin(&root, ".vortex-sync/two-way.lock", true)?;
    let _root_lock = exclusive(&legacy)
        .map_err(|_| anyhow::anyhow!("Another sync process owns this project root"))?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let ep = Endpoint {
        port,
        token: token.clone(),
        pid: std::process::id(),
        root: root.clone(),
    };
    if let Some(pid) = pid {
        crate::compatibility::cache::ensure_for_pid(pid).await?;
    }
    let (actor, thread, ready) = worker(root, pid);
    ready.await?.map_err(anyhow::Error::msg)?;
    let stop = tokio_util::sync::CancellationToken::new();
    let mut config = rmcp::transport::streamable_http_server::StreamableHttpServerConfig::default();
    config.cancellation_token = stop.child_token();
    let local = actor.clone();
    let mcp = rmcp::transport::streamable_http_server::StreamableHttpService::new(
        move || Ok(Mcp(Backend::Local(local.clone()))),
        Arc::new(
            rmcp::transport::streamable_http_server::session::local::LocalSessionManager::default(),
        ),
        config,
    );
    let state = HttpState {
        actor: actor.clone(),
        token,
        authority: format!("127.0.0.1:{port}"),
        stop: stop.clone(),
    };
    let app = Router::new()
        .nest_service("/mcp", mcp)
        .route("/call", post(call_route))
        .route(
            "/health",
            get(|| async { Json(json!({"name":"vojo","version":env!("CARGO_PKG_VERSION")})) }),
        )
        .route(
            "/stop",
            post(|State(s): State<HttpState>| async move {
                s.stop.cancel();
                Json(json!({"stopping":true}))
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(4 * files::MAX_SOURCE))
        .layer(middleware::from_fn_with_state(state.clone(), auth))
        .with_state(state);
    files::json_write(&dir, "server.json", &json!(ep))?;
    eprintln!("Vojo listening at http://127.0.0.1:{port}/mcp");
    let cancel = stop.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        cancel.cancel();
    });
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(stop.cancelled_owned())
        .await;
    let _ = actor.call("__shutdown", json!({})).await;
    let _ = thread.join();
    let _ = fs::remove_file(dir.join("server.json"));
    result?;
    Ok(())
}
pub async fn remote(ep: &Endpoint, method: &str, args: Value) -> Result<Value> {
    let v: Value = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(if method == "studio_connect" {
            370
        } else {
            190
        }))
        .build()?
        .post(format!("http://127.0.0.1:{}/call", ep.port))
        .bearer_auth(&ep.token)
        .json(&json!({"method":method,"args":args}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if let Some(error) = v["error"].as_str() {
        anyhow::bail!(error.to_owned());
    }
    Ok(v["result"].clone())
}
pub async fn stdio(root: &Path) -> Result<()> {
    endpoint(root)?;
    let server = Mcp(Backend::Remote(root.to_path_buf()))
        .serve(rmcp::transport::stdio())
        .await?;
    server.waiting().await?;
    Ok(())
}
pub async fn stop(root: &Path) -> Result<()> {
    let ep = endpoint(root)?;
    reqwest::Client::builder()
        .no_proxy()
        .build()?
        .post(format!("http://127.0.0.1:{}/stop", ep.port))
        .bearer_auth(ep.token)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}
