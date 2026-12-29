mod config;
mod runner;
mod server;
mod store;

use crate::config::RelayConfig;
use crate::runner::RunnerManager;
use crate::server::{build_router, AppState};
use crate::store::TaskStore;
use anyhow::Result;
use clap::Parser;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Debug, Parser)]
#[command(
    name = "a2a-relay-daemon",
    version,
    about = "Always-on A2A worker daemon for a2a-relay"
)]
struct Args {
    /// Address and port to listen on (use 0.0.0.0:8787 for LAN / Tailscale)
    #[arg(long, env = "A2A_RELAY_BIND", default_value = "0.0.0.0:8787")]
    bind: SocketAddr,

    /// Public base URL advertised in /.well-known/agent.json (defaults to http://<bind>)
    #[arg(long, env = "A2A_RELAY_PUBLIC_URL")]
    public_url: Option<String>,

    /// Path to runners.toml configuration file
    #[arg(
        long,
        env = "A2A_RELAY_CONFIG",
        default_value = "config/runners.example.toml"
    )]
    config: PathBuf,

    /// Directory for persisted tasks and execution logs
    #[arg(long, env = "A2A_RELAY_DATA_DIR", default_value = "data")]
    data_dir: PathBuf,

    /// Bearer token required on /a2a and /tasks/:id/logs (highly recommended over LAN/Tailscale)
    #[arg(long, env = "A2A_RELAY_TOKEN")]
    token: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "relay_daemon=info,tower_http=info".into()),
        )
        .init();

    let args = Args::parse();
    let cfg = RelayConfig::load(&args.config)?;
    let store = Arc::new(TaskStore::open(&args.data_dir)?);
    let runner_mgr = Arc::new(RunnerManager::new());

    let public_url = args
        .public_url
        .unwrap_or_else(|| format!("http://{}", args.bind));

    if args.token.as_deref().unwrap_or("").is_empty() {
        tracing::warn!(
            "running WITHOUT --token / A2A_RELAY_TOKEN; set a Bearer token before exposing over LAN or Tailscale"
        );
    }

    tracing::info!(
        "starting a2a-relay-daemon agent='{}' bind={} default_runner='{}' enabled_runners={:?}",
        cfg.agent.name,
        args.bind,
        cfg.agent.default_runner,
        cfg.enabled_runner_names()
    );

    let state = Arc::new(AppState {
        config: RwLock::new(cfg),
        config_path: args.config,
        public_url,
        auth_token: args.token,
        store,
        runner_mgr,
    });

    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(args.bind).await?;
    tracing::info!("listening on http://{}", args.bind);

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("received Ctrl-C, shutting down a2a-relay-daemon");
}
