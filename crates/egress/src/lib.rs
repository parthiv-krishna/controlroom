//! One agent's egress proxy (spec §11.2): the agent VM's only way out.
//!
//! It listens on the Unix socket where cloud-hypervisor delivers the guest's vsock connections
//! to host port 3128, so the listener itself identifies the agent. Each request is one of:
//!
//! - **a route**: plain HTTP to a virtual host, forwarded to its upstream (HTTP or HTTPS). A
//!   [file route](routes) has its credential in a secret file; an [account route](accounts)
//!   (`<account>.models.internal`) gets its route and token from the accounts service. On a
//!   credentialed route the proxy replaces whatever credential the guest sent, and only
//!   requests matching the route's `METHOD /path-glob` rules (on the normalized path) go out.
//!   A credential that can't be produced is a 503 marked `x-controlroom-credential-problem`.
//! - **CONNECT `host:port`**: a TCP tunnel (TLS passes through uninspected) when the
//!   [policy] allows the destination and it resolves outside the denied networks and this
//!   host's own addresses ([networks]). A CONNECT to
//!   a route's host on port 80 is served by the proxy itself, as routes, one level deep.
//! - **anything else** (cleartext to a host that isn't a route) is refused.
//!
//! Every request, allowed or not, ends as one line in the agent's [request log](log). The
//! [limits] cap connections and tunnels and end idle or overlong ones.

pub mod accounts;
pub mod config;
mod limits;
pub mod log;
pub mod networks;
pub mod policy;
mod proxy;
pub mod routes;

pub use proxy::{CREDENTIAL_PROBLEM_HEADER, Egress};
