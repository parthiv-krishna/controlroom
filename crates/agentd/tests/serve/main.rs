//! End-to-end scenarios over the real sockets: `controlroom-agentd serve`, real supervisors,
//! `controlroom-fake-agent` speaking pi RPC (driver `pi`) and a fake controller. See
//! [`harness`] and [`controller`].

mod agent;
mod clients;
mod controller;
mod harness;
mod models;
mod queue;
mod recovery;
mod requests;
mod sessions;
mod terminals;
