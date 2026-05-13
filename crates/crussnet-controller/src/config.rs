//! Configuration loading and bind-address policy.
//!
//! CrussNet refuses to bind to anything outside Tailscale's CGNAT range
//! (100.64.0.0/10). See CRUSSNET_SPEC.md §13.

// Phase 0 reads `server` and `logging.level`; `tls`, `discovery`, `sessions`,
// and `launcher` are parsed-but-unread until the phases that wire them up
// (1–3). The module-level allow gets removed phase by phase as each field
// finds a consumer.
#![allow(dead_code)]

use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;

const DEFAULT_PORT: u16 = 8443;
const DEFAULT_REFRESH_INTERVAL_SECS: u64 = 30;
const DEFAULT_IDLE_TIMEOUT_MINS: u64 = 60;
const DEFAULT_TICKET_TTL_SECS: u64 = 30;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub tls: TlsConfig,
    #[serde(default)]
    pub discovery: DiscoveryConfig,
    #[serde(default)]
    pub sessions: SessionsConfig,
    #[serde(default)]
    pub launcher: LauncherConfig,
    #[serde(default)]
    pub logging: LoggingConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default = "default_bind_addr")]
    pub bind_addr: String,
    #[serde(default = "default_port")]
    pub port: u16,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: default_bind_addr(),
            port: default_port(),
        }
    }
}

fn default_bind_addr() -> String {
    "auto".to_string()
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsConfig {
    #[serde(default)]
    pub mode: TlsMode,
    #[serde(default)]
    pub manual_cert_path: String,
    #[serde(default)]
    pub manual_key_path: String,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum TlsMode {
    #[default]
    Tailscale,
    SelfSigned,
    Manual,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryConfig {
    #[serde(default = "default_refresh_interval_secs")]
    pub refresh_interval_secs: u64,
    #[serde(default)]
    pub include_tags: Vec<String>,
    #[serde(default = "default_exclude_tags")]
    pub exclude_tags: Vec<String>,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            refresh_interval_secs: default_refresh_interval_secs(),
            include_tags: vec![],
            exclude_tags: default_exclude_tags(),
        }
    }
}

fn default_refresh_interval_secs() -> u64 {
    DEFAULT_REFRESH_INTERVAL_SECS
}

fn default_exclude_tags() -> Vec<String> {
    vec!["tag:crussnet-controller".to_string()]
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionsConfig {
    #[serde(default)]
    pub default_ssh_user: String,
    #[serde(default)]
    pub default_rdp_user: String,
    #[serde(default = "default_idle_timeout_mins")]
    pub idle_timeout_mins: u64,
}

impl Default for SessionsConfig {
    fn default() -> Self {
        Self {
            default_ssh_user: String::new(),
            default_rdp_user: String::new(),
            idle_timeout_mins: default_idle_timeout_mins(),
        }
    }
}

fn default_idle_timeout_mins() -> u64 {
    DEFAULT_IDLE_TIMEOUT_MINS
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LauncherConfig {
    #[serde(default = "default_ticket_ttl_secs")]
    pub ticket_ttl_secs: u64,
    #[serde(default)]
    pub ticket_signing_key_path: String,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            ticket_ttl_secs: default_ticket_ttl_secs(),
            ticket_signing_key_path: String::new(),
        }
    }
}

fn default_ticket_ttl_secs() -> u64 {
    DEFAULT_TICKET_TTL_SECS
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoggingConfig {
    #[serde(default = "default_log_level")]
    pub level: String,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: default_log_level(),
        }
    }
}

fn default_log_level() -> String {
    "info".to_string()
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read config at {}", path.display()))?;
        let cfg: Self = toml::from_str(&text)
            .with_context(|| format!("failed to parse config at {}", path.display()))?;
        Ok(cfg)
    }

    pub fn defaults() -> Self {
        Self {
            server: ServerConfig::default(),
            tls: TlsConfig::default(),
            discovery: DiscoveryConfig::default(),
            sessions: SessionsConfig::default(),
            launcher: LauncherConfig::default(),
            logging: LoggingConfig::default(),
        }
    }

    /// Resolve `server.bind_addr` to a concrete IP, enforcing the CGNAT-only
    /// invariant before returning. `"auto"` triggers interface discovery;
    /// anything else must parse as an IP inside 100.64.0.0/10.
    pub fn resolve_bind_addr(&self) -> Result<IpAddr> {
        let raw = self.server.bind_addr.trim();
        if raw.eq_ignore_ascii_case("auto") {
            return discover_tailscale_addr().ok_or_else(|| {
                anyhow!(
                    "bind_addr = \"auto\" but no interface address in 100.64.0.0/10 was found. \
                     Is Tailscale running on this host? Set bind_addr explicitly to override."
                )
            });
        }
        let parsed: IpAddr = raw
            .parse()
            .with_context(|| format!("invalid bind_addr {raw:?}"))?;
        ensure_tailnet_addr(parsed)?;
        Ok(parsed)
    }
}

/// True if `addr` is in Tailscale's CGNAT range (100.64.0.0/10).
pub fn is_cgnat(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            octets[0] == 100 && (octets[1] & 0b1100_0000) == 0b0100_0000
        }
        // Tailscale IPv6 uses fd7a:115c:a1e0::/48. MVP gates IPv4 only; revisit
        // once tsnet IPv6 listening is on the table.
        IpAddr::V6(_) => false,
    }
}

fn ensure_tailnet_addr(addr: IpAddr) -> Result<()> {
    if !is_cgnat(addr) {
        bail!(
            "refusing to bind {addr}: not in Tailscale CGNAT range 100.64.0.0/10. \
             CrussNet binds only to its tailnet IP — see CRUSSNET_SPEC.md §13."
        );
    }
    Ok(())
}

fn discover_tailscale_addr() -> Option<IpAddr> {
    let ifaces = if_addrs::get_if_addrs().ok()?;
    ifaces
        .into_iter()
        .map(|i| i.addr.ip())
        .find(|ip| !is_loopback_v4(*ip) && is_cgnat(*ip))
}

fn is_loopback_v4(addr: IpAddr) -> bool {
    matches!(addr, IpAddr::V4(v) if v == Ipv4Addr::new(127, 0, 0, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cgnat_accepts_tailscale_range() {
        assert!(is_cgnat("100.64.0.0".parse().unwrap()));
        assert!(is_cgnat("100.64.0.1".parse().unwrap()));
        assert!(is_cgnat("100.100.100.100".parse().unwrap()));
        assert!(is_cgnat("100.127.255.255".parse().unwrap()));
    }

    #[test]
    fn cgnat_rejects_other_addrs() {
        assert!(!is_cgnat("100.63.255.255".parse().unwrap()));
        assert!(!is_cgnat("100.128.0.0".parse().unwrap()));
        assert!(!is_cgnat("10.0.0.1".parse().unwrap()));
        assert!(!is_cgnat("0.0.0.0".parse().unwrap()));
        assert!(!is_cgnat("127.0.0.1".parse().unwrap()));
        assert!(!is_cgnat("192.168.1.1".parse().unwrap()));
        assert!(!is_cgnat("1.1.1.1".parse().unwrap()));
        assert!(!is_cgnat("::1".parse().unwrap()));
        assert!(!is_cgnat("fd7a:115c:a1e0::1".parse().unwrap()));
    }

    #[test]
    fn ensure_tailnet_rejects_anyaddr() {
        let err = ensure_tailnet_addr("0.0.0.0".parse().unwrap()).unwrap_err();
        assert!(err.to_string().contains("CGNAT"));
    }

    #[test]
    fn resolve_explicit_cgnat_accepted() {
        let cfg = Config {
            server: ServerConfig {
                bind_addr: "100.64.5.5".into(),
                port: 8443,
            },
            ..Config::defaults()
        };
        assert_eq!(
            cfg.resolve_bind_addr().unwrap(),
            "100.64.5.5".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn resolve_explicit_anyaddr_refused() {
        let cfg = Config {
            server: ServerConfig {
                bind_addr: "0.0.0.0".into(),
                port: 8443,
            },
            ..Config::defaults()
        };
        let err = cfg.resolve_bind_addr().unwrap_err();
        assert!(err.to_string().contains("CGNAT"));
    }

    #[test]
    fn defaults_are_sensible() {
        let c = Config::defaults();
        assert_eq!(c.server.bind_addr, "auto");
        assert_eq!(c.server.port, 8443);
        assert_eq!(c.tls.mode, TlsMode::Tailscale);
        assert!(c
            .discovery
            .exclude_tags
            .iter()
            .any(|t| t == "tag:crussnet-controller"));
    }

    #[test]
    fn full_example_config_parses() {
        let text = r#"
[server]
bind_addr = "100.100.100.100"
port = 8443

[tls]
mode = "tailscale"

[discovery]
refresh_interval_secs = 60
include_tags = ["tag:server"]
exclude_tags = ["tag:crussnet-controller"]

[sessions]
default_ssh_user = "charles"
default_rdp_user = "charles"
idle_timeout_mins = 30

[launcher]
ticket_ttl_secs = 30
ticket_signing_key_path = "/etc/crussnet/ticket.key"

[logging]
level = "debug"
"#;
        let cfg: Config = toml::from_str(text).unwrap();
        assert_eq!(cfg.server.bind_addr, "100.100.100.100");
        assert_eq!(cfg.discovery.refresh_interval_secs, 60);
        assert_eq!(cfg.sessions.default_ssh_user, "charles");
        assert_eq!(cfg.logging.level, "debug");
    }
}
