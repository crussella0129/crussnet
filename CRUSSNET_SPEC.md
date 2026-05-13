# CrussNet

**Tailnet-native remote access controller. Discovery, authorization, and session orchestration for machines you already own — no relay servers, no public exposure, no paid web console.**

---

## 1. Problem Statement

Existing self-hosted remote desktop tools (RustDesk, MeshCentral, Apache Guacamole) all solve four problems simultaneously:

1. **Transport** — getting packets between machines across NAT/firewalls
2. **Identity** — knowing who is allowed to connect to what
3. **Discovery** — knowing which machines exist and are reachable
4. **Session orchestration** — actually launching, brokering, and rendering remote sessions

When the deployment target is a **Tailscale tailnet** (or self-hosted Headscale), problems 1–3 are already solved by the mesh itself. Building a full remote-desktop stack on top of that is redundant work and an attack-surface expansion.

CrussNet exists to solve **only problem 4**, leveraging Tailscale primitives for everything else. The result is a smaller codebase, a tighter security model, and a deployment story that fits inside an existing tailnet without exposing anything new to the public internet.

---

## 2. Goals & Non-Goals

### Goals (MVP)

- Discover all reachable nodes in the user's tailnet, with OS, hostname, online status, and tags
- Launch remote desktop / shell sessions to discovered nodes using existing protocols (RDP, VNC, SSH) without manual IP entry
- Provide a web UI accessible only from inside the tailnet
- Run as a single binary on Linux (primary target: Debian on ZimaBoard 2 / LogOS DaCha)
- Use `tsnet` so the controller is itself a tailnet node with its own identity, not piggybacking on the host daemon
- Enforce authorization via tailnet ACLs, not via a separate user database

### Goals (v1)

- Native Rust agent (`crussnet-agent`) installable on Linux/Windows/macOS targets for tighter integration than xrdp/VNC bolt-ons
- Session recording (write to local disk, optional)
- Wake-on-LAN for offline tailnet peers that support it
- File transfer between controller-side browser and target

### Non-Goals (explicit)

- **No public internet exposure.** CrussNet binds only to its Tailscale interface. If you want it on the open web, you're using the wrong tool.
- **No multi-tenancy.** One tailnet, one operator-or-small-team. SaaS-style account systems are out of scope forever.
- **No NAT traversal logic.** Tailscale handles it. If Tailscale can't reach the node, neither can CrussNet.
- **No identity provider integration.** Tailscale's SSO is the identity layer. CrussNet inherits whoever Tailscale says you are.
- **No mobile-first UX.** Desktop web UI is the target. Mobile may work; it is not a design constraint.
- **No support for non-Tailscale deployments in v1.** Nebula support is interesting but explicitly deferred — see §11.

---

## 3. Architectural Overview

```
┌─────────────────────────────────────────────────────────────────┐
│                         User's Tailnet                          │
│                                                                 │
│   ┌──────────────┐         ┌──────────────────┐                 │
│   │ Operator's   │         │  CrussNet        │                 │
│   │ Browser      │ ──────► │  Controller      │                 │
│   │ (laptop)     │  HTTPS  │  (tsnet node)    │                 │
│   └──────────────┘         └────────┬─────────┘                 │
│                                     │                           │
│                            queries LocalAPI                     │
│                            for peer list                        │
│                                     │                           │
│                                     ▼                           │
│                            ┌────────────────┐                   │
│                            │ Tailscale      │                   │
│                            │ daemon         │                   │
│                            │ (on host)      │                   │
│                            └────────────────┘                   │
│                                                                 │
│   Target nodes (already in tailnet):                            │
│   ┌──────────┐  ┌──────────┐  ┌──────────┐  ┌──────────┐        │
│   │ xrdp:3389│  │ vnc:5900 │  │ sshd:22  │  │crussnet- │        │
│   │ Linux box│  │ Voron Pi │  │ LogOS    │  │ agent    │        │
│   └──────────┘  └──────────┘  └──────────┘  └──────────┘        │
│                                                                 │
└─────────────────────────────────────────────────────────────────┘
```

The controller is a single Rust binary that:

1. Joins the tailnet as its own node via embedded Tailscale (`libtailscale` / FFI to `tsnet`, or shells out — see §6.1)
2. Exposes a web UI bound exclusively to its tailnet IP
3. Queries the local Tailscale daemon's LocalAPI (`http://100.100.100.100/api/v0/...`) to enumerate peers
4. Brokers sessions to those peers using protocol adapters (RDP, VNC, SSH, native agent)

There is no external state store in MVP. Configuration is a single TOML file. Session history is in-memory (lost on restart). v1 adds optional SQLite for session logs.

---

## 4. Technology Choices

| Concern | Choice | Rationale |
|---|---|---|
| Language | Rust | Operator preference; aligns with Rustmote/Crusst/Carbide stack; single static binary deploy |
| Async runtime | Tokio | De facto standard, required by most networking crates |
| Web framework | Axum | Tokio-native, type-safe routing, integrates cleanly with `hyper` |
| UI rendering | HTMX + Askama templates | Server-rendered. No SPA tax. No npm. Operator dislikes JS toolchains and HTMX is genuinely well-suited to this kind of dashboard. |
| Tailscale integration | `tsnet` via Go FFI, OR shell out to `tailscale` CLI for v0 | See §6.1 |
| RDP protocol adapter | Shell out to `xfreerdp` (FreeRDP 3.x) initially | Reimplementing RDP in Rust is a multi-year project. `ironrdp` exists but is incomplete. |
| VNC protocol adapter | Shell out to a VNC viewer initially; consider `vnc-rs` for v1 | Same reasoning as RDP |
| SSH | `russh` crate (pure-Rust SSH) | Mature, well-maintained, no shell-out needed |
| In-browser rendering | Embedded Guacamole-style proxy via `guacd` (Apache Guacamole's daemon), OR launch protocol-native clients on operator's machine via `crussnet://` URL handler | See §6.3 — this is the most architecturally significant decision |
| Config | TOML via `serde` + `toml` | Standard Rust idiom |
| Logging | `tracing` + `tracing-subscriber` | Standard Rust idiom |
| Build | Cargo, single workspace | Standard Rust idiom |

---

## 5. Repository Layout

```
crussnet/
├── Cargo.toml                  # workspace root
├── README.md
├── CRUSSNET_SPEC.md            # this document
├── LICENSE                     # AGPL-3.0 (matches RustDesk's licensing posture)
├── crates/
│   ├── crussnet-controller/    # main binary
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── main.rs
│   │       ├── config.rs       # TOML loader
│   │       ├── tailscale.rs    # LocalAPI client
│   │       ├── discovery.rs    # peer enumeration + caching
│   │       ├── sessions/       # protocol adapters
│   │       │   ├── mod.rs
│   │       │   ├── rdp.rs
│   │       │   ├── vnc.rs
│   │       │   ├── ssh.rs
│   │       │   └── agent.rs    # v1: native crussnet-agent protocol
│   │       ├── web/            # axum routes + askama templates
│   │       │   ├── mod.rs
│   │       │   ├── routes.rs
│   │       │   └── templates/
│   │       └── auth.rs         # tailnet identity → CrussNet authz
│   ├── crussnet-agent/         # v1: native target-side agent
│   │   └── ...                 # deferred, scaffold only in MVP
│   └── crussnet-proto/         # shared types between controller and agent
│       └── ...                 # deferred, scaffold only in MVP
├── deploy/
│   ├── systemd/
│   │   └── crussnet.service
│   ├── docker/
│   │   └── Dockerfile
│   └── examples/
│       └── config.example.toml
└── docs/
    ├── INSTALL.md
    ├── ACL_GUIDE.md            # how to scope CrussNet via Tailscale ACLs
    └── ARCHITECTURE.md
```

---

## 6. Key Design Decisions

### 6.1. How does the controller join the tailnet?

Three options, ranked by my preference:

**Option A (v0): Shell out to `tailscale` CLI on the host.**
The controller assumes Tailscale is installed and authenticated on the host machine. It uses the host's tailnet identity. Simple. Ships fast. Loses the "controller has its own ACL-able identity" property.

**Option B (v1): Embed `tsnet` via Go FFI.**
Tailscale ships `tsnet` as a Go library. We compile a thin Go shim into a C-callable shared lib and FFI into Rust. The controller appears as its own node, taggable in ACLs (e.g., `tag:crussnet-controller`). More work, much cleaner security model.

**Option C: Rewrite `tsnet` in Rust.**
Not happening. The WireGuard userspace in Rust exists (`boringtun`), but the Tailscale coordination protocol does not have a Rust client. Out of scope.

**Decision:** Start with A, plan migration to B. Code the LocalAPI client behind a trait so the switch is mechanical.

### 6.2. How does authorization work?

CrussNet does **not** have a user database. Instead:

1. The controller knows its own tailnet identity (its node name and tags)
2. When an HTTP request arrives, the controller asks LocalAPI: *"who is the peer at this source IP?"* This returns the connecting user's tailnet identity (email, node name, tags)
3. Whether that user can launch a session to a given target is determined by **whether their node can reach the target's port on the tailnet** — i.e., by Tailscale ACLs, not by CrussNet config
4. CrussNet's job is to *attempt* the connection; if the ACL blocks it, the connection fails and CrussNet surfaces the error

This is the central design insight: **CrussNet does not enforce policy. Tailscale does.** CrussNet only enforces *its own UI* (e.g., don't show targets the user can't reach), which is a UX optimization, not a security boundary.

### 6.3. How are remote desktop sessions rendered in the browser?

This is the hardest design call. Two real options:

**Option A: Embed Apache Guacamole's `guacd` daemon as a sidecar.**
`guacd` speaks RDP/VNC/SSH on one side and the Guacamole protocol (custom, designed for browser playback) on the other. We'd serve `guacamole-common-js` in the browser, proxy WebSocket traffic through our Axum server to `guacd`. **Pro:** real in-browser remote desktop. **Con:** adds a Java-free but C-heavy dependency, adds a `guacd` sidecar to the deploy story, adds the historical CVE surface area of Guacamole (CVE-2024-35164 was nasty).

**Option B: Register a `crussnet://` URL scheme handler on operator machines.**
The web UI shows the node list; clicking "Connect" hands a signed, short-TTL ticket to a native helper app on the operator's machine, which then launches `xfreerdp` / `vncviewer` / `ssh` with the right Tailscale IP. **Pro:** dramatically simpler controller, native protocol clients are faster than browser-rendered RDP, no Java/Guacamole footprint. **Con:** operators need to install a small helper. Not "log in from any browser."

**Decision:** Option B for MVP. Build the helper as a tiny second Rust binary (`crussnet-launcher`). This matches the actual use case (operator has a fixed laptop, not "any browser anywhere") and avoids dragging in Guacamole. Option A becomes an opt-in v1 feature for the "borrowed laptop" use case.

### 6.4. Where does CrussNet run?

Single-instance, single-binary, on a tailnet-resident Linux machine. Primary deployment target is the ZimaBoard 2 (LogOS DaCha) acting as the tailnet's services node. Anywhere with Tailscale + a recent glibc works; static `musl` build is also fine.

No HA, no clustering. If the controller is down, operators fall back to direct `ssh tailnet-ip` / `xfreerdp /v:tailnet-ip` — which they should be able to do anyway, because Tailscale.

---

## 7. Configuration

Single TOML file, default location `/etc/crussnet/config.toml`. Example:

```toml
[server]
# Bind address — defaults to the host's Tailscale IPv4
# Explicitly omit "0.0.0.0"; the binary refuses to start with a non-tailnet bind
bind_addr = "auto"  # or "100.x.y.z"
port = 8443

[tls]
# Tailscale issues HTTPS certs for tailnet domains via MagicDNS + LetsEncrypt
# See: https://tailscale.com/kb/1153/enabling-https
mode = "tailscale"  # tailscale | self-signed | manual
manual_cert_path = ""
manual_key_path = ""

[discovery]
# How often to refresh the peer list from LocalAPI
refresh_interval_secs = 30
# Tags to filter peers by; empty = show all reachable peers
include_tags = []
exclude_tags = ["tag:crussnet-controller"]  # don't show self

[sessions]
# Default username for SSH/RDP if not specified per-peer
default_ssh_user = "charles"
default_rdp_user = "charles"
# Session timeout
idle_timeout_mins = 60

[launcher]
# How operator-side launchers authenticate to the controller
# In MVP, signed tickets with short TTL
ticket_ttl_secs = 30
ticket_signing_key_path = "/etc/crussnet/ticket.key"

[logging]
level = "info"  # trace | debug | info | warn | error
```

---

## 8. Tailscale ACL Companion

CrussNet ships an example ACL fragment (`docs/ACL_GUIDE.md`) that shows how to scope the controller properly:

```jsonc
{
  "tagOwners": {
    "tag:crussnet-controller": ["autogroup:admin"],
    "tag:crussnet-target":     ["autogroup:admin"],
    "tag:crussnet-operator":   ["autogroup:admin"]
  },
  "acls": [
    // Operators can hit the controller's web UI
    {
      "action": "accept",
      "src":    ["tag:crussnet-operator"],
      "dst":    ["tag:crussnet-controller:8443"]
    },
    // Controller can reach target machines on standard remote-access ports
    // (Controller mostly only needs this for health checks; actual sessions
    //  go operator → target directly via crussnet-launcher)
    {
      "action": "accept",
      "src":    ["tag:crussnet-controller"],
      "dst":    ["tag:crussnet-target:22,3389,5900"]
    },
    // Operators can reach targets directly (launcher path)
    {
      "action": "accept",
      "src":    ["tag:crussnet-operator"],
      "dst":    ["tag:crussnet-target:22,3389,5900"]
    }
  ]
}
```

This is the security model: ACLs gate everything. CrussNet shows you what you can reach. It does not let you reach things you couldn't already reach directly.

---

## 9. MVP Implementation Plan

Sequenced for evening-sized chunks. Each phase ends with something demonstrable.

### Phase 0: Scaffolding (1 evening)
- `cargo new --bin crussnet-controller` inside a workspace
- Add Axum, Tokio, Serde, Tracing
- "Hello, tailnet" route at `/` returning the controller's own hostname
- systemd unit + example config
- Refuse to start if bind address is not in 100.64.0.0/10 (CGNAT range Tailscale uses)

**Demo:** `curl http://100.x.y.z:8443/` returns "Hello from CrussNet on dacha"

### Phase 1: LocalAPI client (1–2 evenings)
- Module `tailscale.rs` that hits `http://100.100.100.100/api/v0/status` (or the Unix socket on Linux)
- Parse the response into typed Rust structs (`Peer`, `Self`, `Tags`, etc.)
- Cache results, refresh on interval per config
- CLI subcommand `crussnet-controller peers` that dumps the discovered list

**Demo:** `crussnet-controller peers` prints a table of all tailnet nodes with OS, online status, tags.

### Phase 2: Web UI skeleton (2 evenings)
- Askama templates: layout, peer list page, peer detail page
- HTMX for live-refresh of the peer list (polling every 30s)
- Authorization via LocalAPI "who is the peer at this source IP" lookup
- 403 if the requester isn't a tailnet member; show their email/tag if they are

**Demo:** Browse to `https://dacha:8443`, see all your tailnet machines listed with status.

### Phase 3: Session launching via launcher (2–3 evenings)
- Build `crussnet-launcher` as a separate tiny Rust binary
- Register `crussnet://` URL scheme on the operator's machine (xdg-mime on Linux, registry on Windows)
- Controller mints signed tickets: `crussnet://session?target=node-name&proto=ssh&ticket=...`
- Launcher validates ticket signature, resolves `node-name` → tailnet IP via local Tailscale, execs the right client
- Initial protocols: SSH (calls `ssh`), RDP (calls `xfreerdp`), VNC (calls system VNC viewer)

**Demo:** Click a peer in the web UI → native client opens, connects through tailnet, you're in.

### Phase 4: Polish for v0.1 release (1–2 evenings)
- Better error surfaces in UI (peer offline, protocol not available, ACL blocked)
- README with screenshots
- Docker image
- Tagged release on GitHub

**Total: ~7–10 evening sessions for a usable v0.1.**

---

## 10. Testing Strategy

- **Unit tests:** LocalAPI response parsing, ticket signing/validation, config loading. Standard `#[cfg(test)]`.
- **Integration tests:** Spin up a fake LocalAPI server with `wiremock`, assert controller's peer-list behavior matches.
- **Manual end-to-end:** Documented test matrix in `docs/TESTING.md` covering: SSH to Linux peer, RDP to Windows peer, VNC to a Pi, ACL-blocked target shows correct error.
- **No browser-automation tests in MVP.** Cypress/Playwright adds toolchain weight that's not worth it for a dashboard this small. Revisit at v1.

---

## 11. Future Work (explicitly out of MVP scope)

- **Native `crussnet-agent`:** Replace shell-outs with a Rust agent on targets. Screen capture (`scap` crate or platform APIs), input injection (`enigo` crate), file transfer. This is where the project becomes architecturally distinct from "Guacamole-but-tailnet."
- **Headscale-first deployment guide.** Once the operator is comfortable, document running the entire stack on self-hosted Headscale + CrussNet on DaCha, no Tailscale Inc. dependency.
- **Nebula support.** Nebula has a different identity model (certificates rather than coordination-server tags) but the architectural pattern (mesh handles transport+identity, CrussNet handles UI+sessions) transfers. Would likely become a `crussnet-mesh` trait with `tailscale` and `nebula` implementations.
- **Session recording.** Asciinema for SSH is trivial. RDP/VNC recording is harder; punt to v1.
- **Wake-on-LAN.** Send magic packet to a peer's last-known MAC if it's offline. Requires the controller to be on the target's L2 segment OR a relay on each segment.
- **Mobile UI pass.** Tailscale runs on iOS/Android; eventually CrussNet's web UI should be usable from a phone for "I'm out and need to check on a print job" scenarios.
- **Plugin protocol adapters.** Let users add new protocols (Spice, NoMachine, Moonlight for game streaming, etc.) via a defined trait.

---

## 12. License

**AGPL-3.0.** Matches RustDesk's posture: free for self-hosters, prevents proprietary SaaS forks. CrussNet will never be a SaaS, so the AGPL "must publish modifications if you serve it over a network" clause is the right teeth for keeping derivative works honest.

---

## 13. For Claude Code: Working Style Notes

- **Iterate in small, testable slices.** Don't try to scaffold all phases at once. Phase 0 first; demo it; then Phase 1.
- **Trait-first for swappable parts.** `TailscaleClient`, `SessionLauncher`, `Authorizer` should all be traits with concrete impls. Makes future tsnet migration and Nebula support tractable.
- **Refuse insecure defaults.** Binary panics on startup if asked to bind 0.0.0.0. No "convenience" flag to override this in MVP. We can add `--i-know-what-im-doing` later if there's a real reason.
- **No npm. No webpack. No node_modules.** HTMX is served from `static/` as a vendored file. Askama compiles templates at build time. The entire frontend is a `.css` file, a vendored `htmx.min.js`, and Rust-rendered HTML.
- **Logging via `tracing`, not `println!`.** Structured spans around every session launch, every LocalAPI call.
- **Clippy clean, `cargo fmt` clean, on every commit.** CI should fail on warnings.
- **One PR per phase.** Easier to review, easier to revert.

---

## 14. Open Questions for Operator

These need decisions before Phase 2 starts; flagging now:

1. **Tailscale HTTPS:** Are you willing to enable MagicDNS + HTTPS certs on your tailnet, or do you want CrussNet to ship its own self-signed cert + cert-pinning in the launcher? (Tailscale-issued certs are dramatically simpler.)
2. **`crussnet-launcher` install method:** `cargo install`? A `.deb`? A script that drops a binary in `~/.local/bin` and registers the URL handler? Pick one to start.
3. **Repo home:** New repo at `github.com/crussella0129/crussnet`, or a subdirectory in an existing monorepo?
4. **Branding:** Logo / favicon. Punt to later, but flag now so it doesn't get forgotten.

---

*End of spec.*
