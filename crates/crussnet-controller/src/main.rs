//! CrussNet controller entry point.
//!
//! Phase 0: load config, validate that the bind address is a tailnet
//! (CGNAT) IP, serve a hello route and a healthz endpoint. Subsequent
//! phases layer LocalAPI discovery, the web UI, and session brokering on
//! top of this. See CRUSSNET_SPEC.md §9.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use axum::{routing::get, Router};
use tracing::{info, warn};

mod config;

const DEFAULT_CONFIG_PATH: &str = "/etc/crussnet/config.toml";

#[tokio::main]
async fn main() -> Result<()> {
    let (cfg, source) = load_config()?;
    init_tracing(&cfg.logging.level);
    info!(?source, "config loaded");

    let bind_ip = cfg
        .resolve_bind_addr()
        .context("failed to resolve bind address")?;
    let addr = SocketAddr::new(bind_ip, cfg.server.port);

    let app = Router::new()
        .route("/", get(root))
        .route("/healthz", get(healthz));

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind {addr}"))?;
    info!(%addr, "CrussNet controller listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("server error")?;

    info!("CrussNet controller shut down cleanly");
    Ok(())
}

// Fields are surfaced via Debug in the startup log, which the compiler does
// not count as a read; hence the explicit allow.
#[allow(dead_code)]
#[derive(Debug)]
enum ConfigSource {
    Env(PathBuf),
    Default(PathBuf),
    BuiltIn,
}

fn load_config() -> Result<(config::Config, ConfigSource)> {
    if let Ok(path) = std::env::var("CRUSSNET_CONFIG") {
        let path = PathBuf::from(path);
        let cfg = config::Config::load(&path)?;
        return Ok((cfg, ConfigSource::Env(path)));
    }
    let default = Path::new(DEFAULT_CONFIG_PATH);
    if default.exists() {
        let cfg = config::Config::load(default)?;
        return Ok((cfg, ConfigSource::Default(default.to_path_buf())));
    }
    // Built-in defaults are deliberately permissive about which fields are
    // populated — but bind-address validation still runs, so we cannot
    // accidentally listen on 0.0.0.0 just because the config file is missing.
    warn_no_config();
    Ok((config::Config::defaults(), ConfigSource::BuiltIn))
}

fn warn_no_config() {
    eprintln!(
        "warning: no config file found (checked $CRUSSNET_CONFIG and {}). \
         Using built-in defaults.",
        DEFAULT_CONFIG_PATH
    );
}

fn init_tracing(level: &str) {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level));
    let _ = fmt().with_env_filter(filter).try_init();
}

async fn root() -> String {
    let host = gethostname::gethostname().to_string_lossy().into_owned();
    format!("Hello from CrussNet on {host}\n")
}

async fn healthz() -> &'static str {
    "ok\n"
}

async fn shutdown_signal() {
    use tokio::signal;
    let ctrl_c = async {
        if signal::ctrl_c().await.is_err() {
            warn!("ctrl-c handler installation failed");
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(e) => warn!(error = %e, "SIGTERM handler installation failed"),
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => info!("received Ctrl-C, shutting down"),
        _ = terminate => info!("received SIGTERM, shutting down"),
    }
}
