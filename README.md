# CrussNet

**Tailnet-native remote access controller.** Discovery, authorization, and
session orchestration for machines you already own — no relay servers, no
public exposure, no paid web console.

CrussNet runs inside your Tailscale tailnet (or Headscale) and brokers
remote desktop / shell sessions to peers you can already reach. It does
not provide transport, identity, or NAT traversal — Tailscale does. It
does not enforce policy — Tailscale ACLs do. CrussNet is the UI and
session orchestrator that sits on top.

See [CRUSSNET_SPEC.md](./CRUSSNET_SPEC.md) for the full design document.

---

## Status

**Phase 0 — scaffolding.** The controller compiles, refuses to bind
outside Tailscale's CGNAT range (100.64.0.0/10), and serves a hello
route. LocalAPI discovery, web UI, and session launching land in Phases
1–3. See spec §9.

## Quick start (development)

```sh
cargo build --workspace
CRUSSNET_CONFIG=deploy/examples/config.example.toml cargo run -p crussnet-controller
# In another shell, from a tailnet peer:
curl http://<controller-tailnet-ip>:8443/
# → "Hello from CrussNet on <hostname>"
```

If the controller has no Tailscale interface (e.g., a non-tailnet dev
machine), startup will fail loudly — set `bind_addr` to an explicit
`100.x.y.z` only on a tailnet host. The CGNAT check is not optional;
see spec §13.

## Layout

```
crates/
  crussnet-controller/   # the binary (Phase 0+)
  crussnet-agent/        # native target-side agent (v1, scaffold only)
  crussnet-proto/        # shared types (v1, scaffold only)
deploy/
  systemd/crussnet.service
  docker/Dockerfile
  examples/config.example.toml
docs/
  INSTALL.md
  ACL_GUIDE.md
  ARCHITECTURE.md
```

## License

[AGPL-3.0-only](./LICENSE). Matches RustDesk's posture: free for
self-hosters, prevents proprietary SaaS forks. See spec §12 for why.
