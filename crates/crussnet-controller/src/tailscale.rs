//! LocalAPI client trait and typed Tailscale status types.
//!
//! Phase 1 ships the shell-out implementation (`CliTailscaleClient`) per
//! spec §6.1 option A: runs `tailscale status --json` and parses stdout.
//! The trait exists so the Phase-? direct-socket / tsnet implementation
//! drops in without touching consumers — see spec §13 "trait-first for
//! swappable parts".
//!
//! The struct shapes mirror Tailscale's `ipnstate.Status` and
//! `ipnstate.PeerStatus`, with only the fields Phase 1 actually consumes
//! given explicit Rust names. The rest of the JSON is silently ignored so
//! upstream schema additions don't break us.

// Phase 1 consumes a subset of Status/Peer (display name, OS, online, IPs,
// tags); the remaining mirror fields plus the builder methods on
// CliTailscaleClient are forward-compat for Phases 2-3 (UI footer, launcher
// ticket targeting, non-standard tailscale install paths). Allow is removed
// per-phase as each field finds a consumer.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::future::Future;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use thiserror::Error;
use tokio::process::Command;
use tracing::debug;

#[derive(Debug, Error)]
pub enum TailscaleError {
    #[error(
        "`tailscale` binary not found on PATH — install Tailscale or set bind_addr explicitly"
    )]
    BinaryNotFound,
    #[error("`tailscale status --json` exited with status {status}: {stderr}")]
    CommandFailed { status: i32, stderr: String },
    #[error("`tailscale status --json` timed out after {0:?}")]
    Timeout(Duration),
    #[error("could not parse `tailscale status --json` output: {0}")]
    ParseError(#[from] serde_json::Error),
    #[error("io error invoking tailscale: {0}")]
    Io(#[from] std::io::Error),
}

/// Abstraction over "how to fetch the current tailnet status."
///
/// Phase 1 has one impl ([`CliTailscaleClient`]); future impls will hit the
/// LocalAPI Unix socket or a tsnet-embedded daemon. Generic over the trait
/// in consumers — not yet object-safe by design.
pub trait TailscaleClient: Send + Sync + 'static {
    fn status(&self) -> impl Future<Output = Result<Status, TailscaleError>> + Send;
}

/// Top-level snapshot returned by `tailscale status --json`. Mirrors
/// `ipnstate.Status` in the Tailscale Go source. Fields not consumed in
/// Phase 1 are intentionally absent — `#[serde(default)]` + no
/// `deny_unknown_fields` keeps us forward-compatible.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Status {
    #[serde(rename = "Version", default)]
    pub version: String,
    #[serde(rename = "BackendState", default)]
    pub backend_state: String,
    #[serde(rename = "MagicDNSSuffix", default)]
    pub magic_dns_suffix: String,
    #[serde(rename = "Self", default)]
    pub self_: Option<Peer>,
    #[serde(rename = "Peer", default)]
    pub peers: BTreeMap<String, Peer>,
}

impl Status {
    /// Iterator over `(public_key, peer)` for every non-self peer.
    pub fn iter_peers(&self) -> impl Iterator<Item = (&String, &Peer)> {
        self.peers.iter()
    }

    /// Total count of peers excluding self.
    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }
}

/// A node as Tailscale sees it. Subset of `ipnstate.PeerStatus` —
/// extend as later phases need more fields (e.g. `LastSeen` for an
/// offline-since UI column).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Peer {
    #[serde(rename = "ID", default)]
    pub id: String,
    #[serde(rename = "PublicKey", default)]
    pub public_key: String,
    #[serde(rename = "HostName", default)]
    pub host_name: String,
    #[serde(rename = "DNSName", default)]
    pub dns_name: String,
    #[serde(rename = "OS", default)]
    pub os: String,
    #[serde(rename = "TailscaleIPs", default)]
    pub tailscale_ips: Vec<String>,
    // Tags is `*views.Slice[string]` in Go — JSON null or omitted when the
    // node has no tags, an array otherwise. Normalize via [`Peer::tags`].
    #[serde(rename = "Tags", default)]
    pub tags: Option<Vec<String>>,
    #[serde(rename = "Online", default)]
    pub online: bool,
    #[serde(rename = "ExitNode", default)]
    pub exit_node: bool,
}

impl Peer {
    pub fn tags(&self) -> &[String] {
        self.tags.as_deref().unwrap_or(&[])
    }

    /// Best-effort short display name: HostName if set, else the leading
    /// label of DNSName, else the public key.
    pub fn display_name(&self) -> &str {
        if !self.host_name.is_empty() {
            &self.host_name
        } else if let Some(first) = self.dns_name.split('.').next() {
            if !first.is_empty() {
                first
            } else {
                &self.public_key
            }
        } else {
            &self.public_key
        }
    }
}

/// Shell-out implementation of [`TailscaleClient`]. Per spec §6.1 (v0 plan)
/// this is the path-of-least-resistance: we already trust the host
/// `tailscale` daemon, so reading its CLI output is the cheapest way to
/// get accurate state. A direct-LocalAPI impl replaces this without
/// touching consumers when we're ready.
#[derive(Debug, Clone)]
pub struct CliTailscaleClient {
    binary: String,
    timeout: Duration,
}

impl CliTailscaleClient {
    pub fn new() -> Self {
        Self {
            binary: "tailscale".to_string(),
            timeout: Duration::from_secs(5),
        }
    }

    pub fn with_binary(mut self, binary: impl Into<String>) -> Self {
        self.binary = binary.into();
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl Default for CliTailscaleClient {
    fn default() -> Self {
        Self::new()
    }
}

impl TailscaleClient for CliTailscaleClient {
    async fn status(&self) -> Result<Status, TailscaleError> {
        let binary = self.binary.clone();
        let timeout = self.timeout;
        debug!(%binary, ?timeout, "running `tailscale status --json`");

        let fut = async move {
            let output = Command::new(&binary)
                .args(["status", "--json"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .await
                .map_err(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => TailscaleError::BinaryNotFound,
                    _ => TailscaleError::Io(e),
                })?;
            if !output.status.success() {
                return Err(TailscaleError::CommandFailed {
                    status: output.status.code().unwrap_or(-1),
                    stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
                });
            }
            let status: Status = serde_json::from_slice(&output.stdout)?;
            Ok::<_, TailscaleError>(status)
        };

        match tokio::time::timeout(timeout, fut).await {
            Ok(res) => res,
            Err(_) => Err(TailscaleError::Timeout(timeout)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A representative fixture — fields verified against the
    /// `ipn/ipnstate/ipnstate.go` schema. Validates that PascalCase fields
    /// with Go-style acronyms (`OS`, `DNSName`, `MagicDNSSuffix`,
    /// `TailscaleIPs`) all bind correctly, and that null `Tags` survives.
    const FIXTURE: &str = r#"{
        "Version": "1.78.1",
        "BackendState": "Running",
        "MagicDNSSuffix": "example-tailnet.ts.net",
        "Self": {
            "ID": "self-id",
            "PublicKey": "nodekey:aaaa",
            "HostName": "dacha",
            "DNSName": "dacha.example-tailnet.ts.net.",
            "OS": "linux",
            "TailscaleIPs": ["100.64.0.1"],
            "Tags": ["tag:crussnet-controller"],
            "Online": true,
            "ExitNode": false
        },
        "Peer": {
            "nodekey:bbbb": {
                "ID": "peer-1",
                "PublicKey": "nodekey:bbbb",
                "HostName": "voron-pi",
                "DNSName": "voron-pi.example-tailnet.ts.net.",
                "OS": "linux",
                "TailscaleIPs": ["100.64.0.2"],
                "Tags": null,
                "Online": true,
                "ExitNode": false
            },
            "nodekey:cccc": {
                "ID": "peer-2",
                "PublicKey": "nodekey:cccc",
                "HostName": "win-shop",
                "DNSName": "win-shop.example-tailnet.ts.net.",
                "OS": "windows",
                "TailscaleIPs": ["100.64.0.3", "fd7a:115c:a1e0::3"],
                "Online": false
            }
        }
    }"#;

    #[test]
    fn fixture_parses_into_status() {
        let s: Status = serde_json::from_str(FIXTURE).unwrap();
        assert_eq!(s.version, "1.78.1");
        assert_eq!(s.backend_state, "Running");
        assert_eq!(s.magic_dns_suffix, "example-tailnet.ts.net");
        assert_eq!(s.peer_count(), 2);

        let self_ = s.self_.as_ref().unwrap();
        assert_eq!(self_.host_name, "dacha");
        assert_eq!(self_.os, "linux");
        assert_eq!(self_.tailscale_ips, vec!["100.64.0.1"]);
        assert_eq!(self_.tags(), &["tag:crussnet-controller".to_string()]);
        assert!(self_.online);

        let voron = &s.peers["nodekey:bbbb"];
        assert_eq!(voron.host_name, "voron-pi");
        assert!(voron.online);
        assert_eq!(
            voron.tags(),
            &[] as &[String],
            "null Tags must normalize to empty slice"
        );

        let win = &s.peers["nodekey:cccc"];
        assert_eq!(win.os, "windows");
        assert!(!win.online);
        assert_eq!(win.tailscale_ips.len(), 2);
        assert_eq!(
            win.tags(),
            &[] as &[String],
            "missing Tags field must normalize to empty slice"
        );
    }

    #[test]
    fn display_name_falls_back_to_dns_label() {
        let p = Peer {
            dns_name: "foo.example.ts.net.".into(),
            ..Default::default()
        };
        assert_eq!(p.display_name(), "foo");

        let q = Peer {
            host_name: "named".into(),
            dns_name: "n.example.ts.net.".into(),
            ..Default::default()
        };
        assert_eq!(q.display_name(), "named");
    }

    #[test]
    fn empty_object_parses() {
        let s: Status = serde_json::from_str("{}").unwrap();
        assert_eq!(s.version, "");
        assert!(s.self_.is_none());
        assert_eq!(s.peer_count(), 0);
    }

    #[test]
    fn unknown_fields_are_tolerated() {
        let json = r#"{"Version": "1.0", "FutureField": {"nested": [1,2,3]}}"#;
        let s: Status = serde_json::from_str(json).unwrap();
        assert_eq!(s.version, "1.0");
    }
}
