//! End-to-end harness of the controller with the real agent daemon (test-only crate).
//!
//! It wires the real pieces together: the controller (in process, speaking the UI API to one
//! browser tab) and the real `controlroom-agentd` binary connected through its socket. The
//! agent is `controlroom-fake-agent` (pi RPC), whose scripted tool calls use the agent API
//! like `@controlroom/pi` (see [`script`]).
//!
//! - [`world::World`] starts and owns everything; dropping it kills every process it started,
//!   pass or fail.
//! - [`session`] creates, prompts and watches sessions through the UI API.
//!
//! **Binaries.** `controlroom-agentd` and `controlroom-fake-agent` are taken from the target
//! directory (built by `cargo test` of all crates and crane's `cargoTest`; a missing one is
//! built once). After changing one of those crates, build it before running only this crate's
//! tests (`cargo build --bins`).
//!
//! **No sleeps.** Agents wait on gates the tests release; waits poll for a condition with a
//! deadline that only turns a hang into a failure.

#![allow(clippy::unwrap_used, clippy::missing_panics_doc)]

pub mod agentd;
pub mod procs;
pub mod script;
pub mod session;
pub mod world;
