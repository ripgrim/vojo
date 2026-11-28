mod engine;
mod files;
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
        } => {
            let root = files::root(&root)?;
            if background {
                use std::os::windows::process::CommandExt;
                let dir = server::state_dir(&root)?;
                std::fs::create_dir_all(&dir)?;
                let log = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join("server.log"))?;
                let mut command = std::process::Command::new(std::env::current_exe()?);
                command.arg("serve").arg("--root").arg(&root);
                if let Some(pid) = pid {
                    command.arg("--pid").arg(pid.to_string());
                }
                let mut child = command
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(log)
                    .creation_flags(0x08000000 | 0x00000200)
                    .spawn()?;
                for _ in 0..120 {
                    if let Some(status) = child.try_wait()? {
                        anyhow::bail!(
                            "Server exited ({status}); inspect {}",
                            dir.join("server.log").display()
                        );
                    }
                    if let Ok(ep) = server::endpoint(&root)
                        && ep.pid == child.id()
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
