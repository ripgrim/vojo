mod compatibility;
#[cfg(unix)]
mod elevate;
mod engine;
mod files;
mod install;
mod kiln;
#[cfg(windows)]
mod launch;
#[cfg(unix)]
#[path = "launch_unix.rs"]
mod launch;
mod native;
mod platform;
mod reconcile;
mod server;
mod sourcemap;
mod update;
mod wizard;
use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::json;
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Subcommand)]
enum Command {
    /// Update Vojo and Kiln together after verifying the release SHA-256.
    Update,
    #[command(hide = true)]
    /// Run native behavior and recovery/reopen checks in owned disposable processes.
    ProbeStudio {
        executable: std::path::PathBuf,
        /// Consent to temporary copies of this Studio session, deleted after the test.
        #[arg(long)]
        session: std::path::PathBuf,
        #[arg(long, hide = true)]
        report: Option<std::path::PathBuf>,
    },
    #[command(hide = true)]
    /// Verify a Studio executable without starting it or attaching to it.
    CheckStudio {
        executable: std::path::PathBuf,
        /// Report instruction-aware discovery only; never authorize attachment.
        #[arg(long)]
        instructions: bool,
    },
    #[command(hide = true)]
    /// Install Vojo and Kiln onto your user PATH. No administrator access required.
    Install,
    /// Same as running vojo with nothing after it: connect Studio and a folder.
    Start {
        /// Local script folder. Omit to choose interactively.
        folder: Option<std::path::PathBuf>,
        #[arg(long)]
        pid: Option<u32>,
        /// Apply non-conflicting changes without prompting. Requires folder and --pid.
        #[arg(long)]
        yes: bool,
    },
    #[command(hide = true)]
    /// Connect Claude Code to Vojo (Vojo offers this on first start).
    Setup {
        #[arg(value_enum)]
        client: wizard::Client,
        #[arg(long)]
        root: Option<std::path::PathBuf>,
    },
    #[command(hide = true)]
    Processes,
    #[command(hide = true)]
    /// Start the persistent local server. Add --background to detach from the terminal.
    Serve {
        #[arg(long, default_value = ".")]
        root: std::path::PathBuf,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long)]
        background: bool,
        #[arg(long, hide = true, conflicts_with = "background")]
        server_child: bool,
    },
    /// Show the running server's connection and synchronization state.
    Status {
        #[arg(long)]
        root: Option<std::path::PathBuf>,
    },
    /// Stop the server and detach from Studio.
    Stop {
        #[arg(long)]
        root: Option<std::path::PathBuf>,
    },
    #[command(hide = true)]
    /// Stdio MCP adapter for an already-running local server.
    Mcp {
        #[arg(long)]
        root: Option<std::path::PathBuf>,
    },
    #[command(hide = true)]
    /// Invoke a named MCP tool. Arguments are a JSON object.
    Call {
        tool: String,
        #[arg(long, default_value = "{}")]
        args: String,
        #[arg(long, default_value = ".")]
        root: std::path::PathBuf,
    },
}
fn main() -> Result<()> {
    // Before the runtime starts threads: a root Vojo works as its person.
    #[cfg(unix)]
    elevate::adopt_user()?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run())
}
async fn run() -> Result<()> {
    match Cli::parse().command {
        Some(Command::Update) => update::run().await?,
        Some(Command::ProbeStudio {
            executable,
            session,
            report,
        }) => {
            let result = compatibility::probe::run(&executable, &session);
            if let Some(path) = report {
                let response = match &result {
                    Ok(value) => json!({"result":value}),
                    Err(error) => json!({"error":format!("{error:#}")}),
                };
                let file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)?;
                serde_json::to_writer(&file, &response)?;
                file.sync_all()?;
            } else if let Ok(value) = &result {
                println!("{value}");
            }
            result?;
        }
        Some(Command::CheckStudio {
            executable,
            instructions,
        }) => {
            println!(
                "{}",
                if instructions {
                    compatibility::inspect_instructions(&executable)?
                } else {
                    compatibility::verify(&executable)?.summary()
                }
            )
        }
        Some(Command::Install) => install::install()?,
        None => wizard::start(None, None, false).await?,
        Some(Command::Start { folder, pid, yes }) => wizard::start(folder, pid, yes).await?,
        Some(Command::Setup { client, root }) => wizard::setup(client, root)?,
        Some(Command::Processes) => println!("{}", native::processes()),
        Some(Command::Serve {
            root,
            pid,
            background,
            server_child,
        }) => {
            let root = files::root(&root)?;
            if background {
                let ep = server::background(&root, pid).await?;
                println!(
                    "{}",
                    json!({"pid":ep.pid,"url":format!("http://127.0.0.1:{}/mcp",ep.port),"root":root})
                );
            } else {
                let _log = if server_child {
                    let dir = server::state_dir(&root)?;
                    std::fs::create_dir_all(&dir)?;
                    let file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(dir.join("server.log"))?;
                    launch::redirect_stderr(&file)?;
                    Some(file)
                } else {
                    None
                };
                let result = server::serve(root, pid).await;
                #[cfg(windows)]
                if let (Some(log), Err(error)) = (&_log, &result) {
                    // Rust reports main's error after the redirected handle is dropped.
                    launch::log_failure(log, error);
                }
                result?;
            }
        }
        Some(Command::Status { root }) => {
            let root = wizard::default_root(root)?;
            let status =
                server::remote(&server::endpoint(&root)?, "sync_status", json!({})).await?;
            if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
                println!("{}", wizard::describe_status(&root, &status));
            } else {
                println!("{status}");
            }
        }
        Some(Command::Stop { root }) => server::stop(&wizard::default_root(root)?).await?,
        Some(Command::Mcp { root }) => server::stdio(&wizard::default_root(root)?).await?,
        Some(Command::Call { tool, args, root }) => println!(
            "{}",
            server::remote(
                &server::endpoint(&files::root(&root)?)?,
                &tool,
                serde_json::from_str(&args)?
            )
            .await?
        ),
    }
    Ok(())
}
