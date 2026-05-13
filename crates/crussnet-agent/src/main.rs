// crussnet-agent: native target-side agent.
//
// Scaffold only in MVP — implementation begins in v1 once the controller's
// shell-out protocol adapters (RDP/VNC/SSH) are stable and the agent's
// transport story is settled. See CRUSSNET_SPEC.md §11.

fn main() {
    eprintln!("crussnet-agent is not implemented in MVP; see CRUSSNET_SPEC.md §11.");
    std::process::exit(64);
}
