mod engine;
mod files;
mod launch;
mod native;
mod reconcile;
mod server;
use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::json;
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Processes,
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
        #[arg(long, default_value = ".")]
        root: std::path::PathBuf,
    },
    /// Stop the server and detach from Studio.
    Stop {
        #[arg(long, default_value = ".")]
        root: std::path::PathBuf,
    },
    /// Stdio MCP adapter for an already-running local server.
    Mcp {
        #[arg(long, default_value = ".")]
        root: std::path::PathBuf,
    },
    /// Invoke a named MCP tool. Arguments are a JSON object.
    Call {
        tool: String,
        #[arg(long, default_value = "{}")]
        args: String,
        #[arg(long, default_value = ".")]
        root: std::path::PathBuf,
    },
}
#[tokio::main]
async fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Processes => println!("{}", native::processes()),
        Command::Serve {
            root,
            pid,
            background,
            server_child,
        } => {
            let root = files::root(&root)?;
            if background {
                let dir = server::state_dir(&root)?;
                std::fs::create_dir_all(&dir)?;
                let child = launch::spawn(&root, pid)?;
                for _ in 0..120 {
                    if let Some(status) = child.exit_code()? {
                        anyhow::bail!(
                            "Server exited ({status}); inspect {}",
                            dir.join("server.log").display()
                        );
                    }
                    if let Ok(ep) = server::endpoint(&root)
                        && ep.pid == child.pid
                    {
                        println!(
                            "{}",
                            serde_json::json!({"pid":ep.pid,"url":format!("http://127.0.0.1:{}/mcp",ep.port),"root":root})
                        );
                        return Ok(());
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                anyhow::bail!("Server is still starting; check vojo status and server.log");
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
                server::serve(root, pid).await?;
            }
        }
        Command::Status { root } => println!(
            "{}",
            server::remote(
                &server::endpoint(&files::root(&root)?)?,
                "sync_status",
                json!({})
            )
            .await?
        ),
        Command::Stop { root } => server::stop(&files::root(&root)?).await?,
        Command::Mcp { root } => server::stdio(&files::root(&root)?).await?,
        Command::Call { tool, args, root } => println!(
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
