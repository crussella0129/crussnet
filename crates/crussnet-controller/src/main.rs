//! CrussNet controller entry point.
//!
//! Phase 1: clap-driven subcommand dispatch. The default (no subcommand
//! or `serve`) runs the Phase 0 daemon plus a background tailnet
//! discovery refresher. `peers` is a one-shot CLI that fetches the
//! current peer list, prints a table, and exits — useful for verifying
//! tailnet visibility without standing up the HTTP listener.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::{routing::get, Router};
use clap::{Parser, Subcommand};
use tracing::{info, warn};

mod config;
mod discovery;
mod tailscale;

use crate::tailscale::{CliTailscaleClient, Peer, Status, TailscaleClient};

const DEFAULT_CONFIG_PATH: &str = "/etc/crussnet/config.toml";

#[derive(Parser, Debug)]
#[command(
    name = "crussnet-controller",
    version,
    about = "Tailnet-native remote access controller — see CRUSSNET_SPEC.md"
)]
struct Cli {
    /// Path to the TOML config file. Falls back to $CRUSSNET_CONFIG and
    /// then /etc/crussnet/config.toml.
    #[arg(long, short = 'c', env = "CRUSSNET_CONFIG")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Run the controller daemon (default).
    Serve,
    /// Print discovered tailnet peers and exit.
    Peers,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let (cfg, source) = load_config(cli.config.as_deref())?;
    init_tracing(&cfg.logging.level);

    match cli.command.unwrap_or(Cmd::Serve) {
        Cmd::Serve => run_server(cfg, source).await,
        Cmd::Peers => run_peers().await,
    }
}

// ---------- subcommand: serve ----------

async fn run_server(cfg: config::Config, source: ConfigSource) -> Result<()> {
    if matches!(source, ConfigSource::BuiltIn) {
        warn_no_config();
    }
    info!(?source, "config loaded");

    let bind_ip = cfg
        .resolve_bind_addr()
        .context("failed to resolve bind address")?;
    let addr = SocketAddr::new(bind_ip, cfg.server.port);

    let discovery = spawn_discovery(&cfg);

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

    // Drop the discovery handle so its task gets cancelled on shutdown.
    drop(discovery);
    info!("CrussNet controller shut down cleanly");
    Ok(())
}

fn spawn_discovery(cfg: &config::Config) -> (discovery::Discovery, tokio::task::JoinHandle<()>) {
    let interval = Duration::from_secs(cfg.discovery.refresh_interval_secs.max(1));
    let client = CliTailscaleClient::new();
    info!(?interval, "starting tailnet discovery refresher");
    discovery::Discovery::start(client, interval)
}

// ---------- subcommand: peers ----------

async fn run_peers() -> Result<()> {
    let client = CliTailscaleClient::new();
    let status = client
        .status()
        .await
        .context("failed to fetch tailnet status")?;
    print_peers_table(&status);
    Ok(())
}

fn print_peers_table(status: &Status) {
    let mut rows: Vec<[String; 5]> = Vec::new();
    rows.push(["", "HOST", "OS", "TAILSCALE IPs", "TAGS"].map(str::to_string));
    if let Some(self_) = &status.self_ {
        rows.push(row_for(self_, /* is_self */ true));
    }
    for (_pk, peer) in status.iter_peers() {
        rows.push(row_for(peer, false));
    }

    let widths = column_widths(&rows);
    for row in &rows {
        let mut out = String::new();
        for (i, cell) in row.iter().enumerate() {
            if i > 0 {
                out.push_str("  ");
            }
            out.push_str(&pad(cell, widths[i]));
        }
        println!("{}", out.trim_end());
    }
}

fn row_for(peer: &Peer, is_self: bool) -> [String; 5] {
    let mark = if is_self {
        "*"
    } else if peer.online {
        "+"
    } else {
        "-"
    };
    let host = if is_self {
        format!("{} (self)", peer.display_name())
    } else {
        peer.display_name().to_string()
    };
    let ips = if peer.tailscale_ips.is_empty() {
        "-".to_string()
    } else {
        peer.tailscale_ips.join(",")
    };
    let tags = if peer.tags().is_empty() {
        "-".to_string()
    } else {
        peer.tags().join(",")
    };
    [mark.to_string(), host, peer.os.clone(), ips, tags]
}

fn column_widths(rows: &[[String; 5]]) -> [usize; 5] {
    let mut w = [0usize; 5];
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            w[i] = w[i].max(cell.chars().count());
        }
    }
    w
}

fn pad(s: &str, width: usize) -> String {
    let len = s.chars().count();
    if len >= width {
        s.to_string()
    } else {
        let mut out = String::with_capacity(width);
        out.push_str(s);
        for _ in 0..(width - len) {
            out.push(' ');
        }
        out
    }
}

// ---------- config loading ----------

// Fields are surfaced via Debug in the startup log, which the compiler does
// not count as a read; hence the explicit allow.
#[allow(dead_code)]
#[derive(Debug)]
enum ConfigSource {
    Cli(PathBuf),
    Env(PathBuf),
    Default(PathBuf),
    BuiltIn,
}

fn load_config(cli_override: Option<&Path>) -> Result<(config::Config, ConfigSource)> {
    // clap with `env = "CRUSSNET_CONFIG"` collapses CLI flag and env var
    // into a single Option, so we distinguish them by checking which
    // one was set.
    if let Some(path) = cli_override {
        let cfg = config::Config::load(path)?;
        let from_env = std::env::var_os("CRUSSNET_CONFIG").is_some()
            && std::env::args_os().all(|a| a != "--config" && a != "-c");
        let source = if from_env {
            ConfigSource::Env(path.to_path_buf())
        } else {
            ConfigSource::Cli(path.to_path_buf())
        };
        return Ok((cfg, source));
    }
    let default = Path::new(DEFAULT_CONFIG_PATH);
    if default.exists() {
        let cfg = config::Config::load(default)?;
        return Ok((cfg, ConfigSource::Default(default.to_path_buf())));
    }
    // The warning about falling back to built-in defaults is deferred to the
    // caller — the `peers` subcommand silently uses defaults, while `serve`
    // surfaces the warning since the daemon's behavior changes with config.
    Ok((config::Config::defaults(), ConfigSource::BuiltIn))
}

fn warn_no_config() {
    eprintln!(
        "warning: no config file found (checked --config, $CRUSSNET_CONFIG, and {}). \
         Using built-in defaults.",
        DEFAULT_CONFIG_PATH
    );
}

fn init_tracing(level: &str) {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level));
    let _ = fmt().with_env_filter(filter).try_init();
}

// ---------- HTTP handlers ----------

async fn root() -> String {
    let host = gethostname::gethostname().to_string_lossy().into_owned();
    format!("Hello from CrussNet on {host}\n")
}

async fn healthz() -> &'static str {
    "ok\n"
}

// ---------- shutdown ----------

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tailscale::Peer;

    fn fixture_peer(name: &str, os: &str, online: bool, tags: Option<Vec<String>>) -> Peer {
        Peer {
            host_name: name.to_string(),
            dns_name: format!("{name}.example-tailnet.ts.net."),
            os: os.to_string(),
            tailscale_ips: vec!["100.64.0.1".into()],
            tags,
            online,
            ..Default::default()
        }
    }

    #[test]
    fn row_layout_includes_self_marker_and_offline_marker() {
        let self_ = fixture_peer(
            "dacha",
            "linux",
            true,
            Some(vec!["tag:crussnet-controller".into()]),
        );
        let row = row_for(&self_, true);
        assert_eq!(row[0], "*");
        assert!(row[1].contains("dacha"));
        assert!(row[1].contains("(self)"));

        let offline = fixture_peer("win-shop", "windows", false, None);
        let row = row_for(&offline, false);
        assert_eq!(row[0], "-");
        assert_eq!(row[4], "-", "missing tags should render as -");
    }

    #[test]
    fn column_widths_track_widest_cell() {
        let rows = vec![
            [
                "a".into(),
                "bb".into(),
                "c".into(),
                "dddd".into(),
                "e".into(),
            ],
            [
                "aaaa".into(),
                "b".into(),
                "ccc".into(),
                "d".into(),
                "ee".into(),
            ],
        ];
        assert_eq!(column_widths(&rows), [4, 2, 3, 4, 2]);
    }
}
