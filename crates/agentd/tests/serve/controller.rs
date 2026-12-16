//! A fake controller for the end-to-end tests: it says hello in the controller role, so the
//! single-controller rule applies to it.

use std::path::Path;

use serde_json::json;

use crate::harness::{Client, hello_params};

/// The controller's id (a reconnect replaces its old connection).
pub const CONTROLLER: &str = "01HZY3K4M5N6P7Q8R9S0T1V2W3";

/// The fake controller's connection.
pub struct FakeController {
    client: Client,
}

impl FakeController {
    /// Connects to the agent daemon at `socket` as the controller.
    pub fn connect(socket: &Path) -> Self {
        let client = Client::connect(socket);
        client.call(
            "hello",
            hello_params(json!({"kind": "controller", "controller_id": CONTROLLER})),
        );
        FakeController { client }
    }

    /// Waits until the agent daemon closes this controller's connection.
    pub fn wait_closed(&self) {
        self.client.wait_closed();
    }
}

impl Drop for FakeController {
    fn drop(&mut self) {
        self.client.shutdown();
    }
}
