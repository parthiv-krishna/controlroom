//! The whole topology of one test: the controller (in process, UI API), the real agent daemon
//! behind a stand-in hybrid vsock socket, and the real accounts service, with a manifest
//! declaring the agent `agent-alpha` and its accounts.

use std::path::Path;
use std::time::Duration;

use controlroom_controller::test_support::UiDriver;
use controlroom_controller::{AuthPolicy, Backoff, Controller, ControllerConfig, Identity, Tuning};
use controlroom_protocol::ui::AuthMode;
use serde_json::json;

use crate::accounts::Accounts;
use crate::agentd::Agentd;
use crate::vsock::HybridVsock;

/// The test agent.
pub const AGENT: &str = "agent-alpha";

/// The accounts the test agent declares.
pub const ACCOUNTS: &[&str] = &["anthropic"];

/// The controller, the agent daemon, the accounts service and one browser tab.
pub struct World {
    /// A UI connection with the state feed mirrored.
    pub ui: UiDriver,
    /// The controller, in process.
    pub controller: Controller,
    /// The agent daemon.
    pub agentd: Agentd,
    /// The accounts service.
    pub accounts: Accounts,
    _vsock: HybridVsock,
    store: tempfile::TempDir,
}

/// Fast reconnects for tests.
fn tuning() -> Tuning {
    Tuning {
        backoff: Backoff {
            initial: Duration::from_millis(100),
            max: Duration::from_millis(300),
        },
        ..Tuning::default()
    }
}

impl World {
    /// Starts the agent daemon, the accounts service and the controller, and connects a
    /// browser tab.
    pub async fn start() -> Self {
        let mut agentd = Agentd::new();
        agentd.start().await;
        let store = tempfile::tempdir().unwrap();
        let vsock = HybridVsock::start(&store.path().join("vsock.sock"), agentd.socket());
        let manifest = store.path().join("agents.json");
        let agents = json!({"version": 1, "agents": [{
            "name": AGENT, "vsock_socket": vsock.path(),
            "vm_unit": format!("microvm@{AGENT}.service"), "vm_state_dir": store.path(),
            "egress_user": "cr-egress-agent-alpha", "accounts": ACCOUNTS,
            "egress_log": store.path().join("egress.jsonl"), "memory": 2048, "vcpus": 2,
            "routes": [], "egress_allow": []
        }]});
        std::fs::write(&manifest, agents.to_string()).unwrap();
        let accounts = Accounts::start(&manifest).await;
        let controller = start_controller(store.path(), &accounts);
        let ui = open_ui(&controller).await;
        let mut world = Self {
            ui,
            controller,
            agentd,
            accounts,
            _vsock: vsock,
            store,
        };
        world.wait_agentd().await;
        world
    }

    /// Waits until the controller reaches the agent daemon.
    pub async fn wait_agentd(&mut self) {
        self.ui
            .wait("the agent runs", |m| m.agent_state(AGENT) == "running")
            .await;
    }

    /// Restarts the controller on the same store (a web restart): every connection closes,
    /// then the new controller reconnects to the agent daemon and the browser tab connects
    /// again.
    pub async fn restart_controller(&mut self) {
        self.controller.shutdown().await;
        let controller = start_controller(self.store.path(), &self.accounts);
        self.ui = open_ui(&controller).await;
        self.controller = controller;
        self.wait_agentd().await;
    }

    /// Restarts the agent daemon (SIGKILL, then a fresh start on the same state); the
    /// controller reconnects to it.
    pub async fn restart_agentd(&mut self) {
        self.agentd.kill();
        self.agentd.start().await;
    }
}

/// A controller on the store in `store` (and its manifest), with the accounts service.
fn start_controller(store: &Path, accounts: &Accounts) -> Controller {
    Controller::start(ControllerConfig {
        store_path: store.join("controller.sqlite"),
        server_version: "0.0.0-e2e".into(),
        auth: AuthPolicy {
            mode: AuthMode::DevToken,
            allowed_subjects: vec![],
            allowed_groups: vec![],
            admin_subjects: vec![],
            admin_groups: vec![],
        },
        push: None,
        agents_manifest: Some(store.join("agents.json")),
        accounts_socket: Some(accounts.socket()),
        systemctl: None,
        tuning: tuning(),
    })
    .unwrap()
}

/// A browser tab on the UI API (device `laptop`), with the state feed mirrored.
async fn open_ui(controller: &Controller) -> UiDriver {
    let principal = controller.resolve(&Identity::DevToken).unwrap();
    let client = controller.open_trusted_client(principal).unwrap();
    let mut ui = UiDriver::new(client);
    ui.hello("laptop", "laptop (Firefox on Linux)").await;
    ui.subscribe_state().await;
    ui
}
