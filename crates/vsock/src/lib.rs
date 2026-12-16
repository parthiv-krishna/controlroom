//! vsock plumbing of controlroom's agent VMs (spec §11.1, §11.2).
//!
//! An agent VM has no NIC: its only links are vsock streams. cloud-hypervisor maps the guest's
//! vsock device to a Unix socket on the host (hybrid vsock), so the host side is plain Unix
//! sockets and file permissions:
//!
//! - host → guest: connect to the VM's socket and do the [`hybrid`] handshake for a guest port
//!   (the guest agent daemon listens on [`AGENTD_PORT`]);
//! - guest → host: a guest connection to [`HOST_CID`], port `P`, reaches whatever listens on the
//!   Unix socket `<socket>_P`: the agent's egress proxy on [`EGRESS_PORT`], which the guest
//!   reaches through the [`bridge`] (`controlroom-vmbridge`);
//! - the guest's service notifications on [`notify::NOTIFY_PORT`] (microvm.nix's), of which the
//!   [`notify`] filter (`controlroom-vmnotify`) passes on only `READY=1`.

pub mod bridge;
pub mod hybrid;
pub mod notify;

/// The guest agent daemon's port.
pub const AGENTD_PORT: u32 = 1024;

/// The agent's egress proxy, as the guest reaches it (host CID 2, port 3128): cloud-hypervisor
/// delivers it to the Unix socket `<vsock socket>_3128`.
pub const EGRESS_PORT: u32 = 3128;

/// The host's CID, as seen from the guest.
pub const HOST_CID: u32 = 2;
