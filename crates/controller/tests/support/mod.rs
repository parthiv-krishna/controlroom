//! Shared setup for the controller's integration tests.

#![allow(dead_code)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use controlroom_controller::test_support::UiDriver;
use controlroom_controller::{
    AuthPolicy, Backoff, Controller, ControllerConfig, Identity, PushConfig, PushOutcome,
    PushSender, Tuning,
};
use controlroom_protocol::ui::AuthMode;
use futures::future::BoxFuture;
use serde_json::{Value, json};

/// A controller and its scratch directory.
pub struct Setup {
    pub controller: Controller,
    pub dir: tempfile::TempDir,
}

pub fn tuning() -> Tuning {
    Tuning {
        backoff: Backoff {
            initial: Duration::from_millis(100),
            max: Duration::from_millis(500),
        },
        ..Tuning::default()
    }
}

pub fn config(store_path: &Path, push: Option<PushConfig>) -> ControllerConfig {
    ControllerConfig {
        store_path: store_path.to_owned(),
        server_version: "0.0.0-test".into(),
        auth: AuthPolicy {
            mode: AuthMode::DevToken,
            allowed_subjects: vec![],
            allowed_groups: vec![],
            admin_subjects: vec![],
            admin_groups: vec![],
        },
        push,
        agents_manifest: None,
        systemctl: None,
        accounts_socket: None,
        tuning: tuning(),
    }
}

/// A controller on a fresh store.
pub fn controller(push: Option<PushConfig>) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let controller =
        Controller::start(config(&dir.path().join("controller.sqlite"), push)).unwrap();
    Setup { controller, dir }
}

/// A controller on a fresh store, linked to the agent daemon whose manifest is `manifest`.
pub fn controller_with_agentd(manifest: &Path) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(&dir.path().join("controller.sqlite"), None);
    config.agents_manifest = Some(manifest.to_owned());
    let controller = Controller::start(config).unwrap();
    Setup { controller, dir }
}

/// A UI connection for the dev user, handshaken as `device`, with the state feed mirrored.
pub async fn ui(controller: &Controller, device: &str) -> UiDriver {
    let principal = controller.resolve(&Identity::DevToken).unwrap();
    let mut ui = UiDriver::new(controller.open_trusted_client(principal).unwrap());
    ui.hello(device, &format!("{device} (Firefox on Linux)"))
        .await;
    ui.subscribe_state().await;
    ui
}

/// Records every push.
#[derive(Default)]
pub struct RecordingPush {
    pub sent: Mutex<Vec<(String, Value)>>,
}

impl PushSender for RecordingPush {
    fn send<'a>(
        &'a self,
        sub: &'a controlroom_controller::store::PushSubscriptionRow,
        payload: &'a [u8],
        _urgent: bool,
    ) -> BoxFuture<'a, PushOutcome> {
        let payload: Value = serde_json::from_slice(payload).unwrap();
        self.sent
            .lock()
            .unwrap()
            .push((sub.device_id.to_string(), payload));
        Box::pin(async { PushOutcome::Delivered })
    }
}

impl RecordingPush {
    pub fn config(self: &Arc<Self>) -> PushConfig {
        PushConfig {
            vapid_public_key: "BTest".into(),
            sender: self.clone(),
        }
    }

    pub fn sent(&self) -> Vec<(String, Value)> {
        self.sent.lock().unwrap().clone()
    }
}

/// A push subscription JSON as a browser would send it.
pub fn browser_subscription(n: u32) -> Value {
    json!({"endpoint": format!("https://push.example.com/send/{n}"),
           "keys": {"p256dh": "BPubKey", "auth": "AuthSecret"}})
}
