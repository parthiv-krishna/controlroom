//! An in-process fake accounts service on a unix socket: it answers the models API with a
//! fixed Settings › Models state (or what the test sets) and a configuration with one provider
//! per account asked for, and records every call.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use controlroom_protocol::RpcError;
use serde_json::{Value, json};
use tokio::net::UnixListener;

use super::wire::{Hold, Holds, serve};

#[derive(Default)]
struct State {
    calls: Vec<(String, Value)>,
    results: HashMap<String, Value>,
    held: Holds,
}

/// The fake accounts service. Dropping it stops listening.
pub struct FakeAccounts {
    path: PathBuf,
    state: Arc<Mutex<State>>,
    accept: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Drop for FakeAccounts {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

impl FakeAccounts {
    /// Listens on a fresh socket.
    pub async fn start() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("craccounts")
            .tempdir()
            .unwrap();
        let path = dir.path().join("models.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let state: Arc<Mutex<State>> = Arc::default();
        let accept = tokio::spawn({
            let state = state.clone();
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let state = state.clone();
                    serve(stream, move |_, method, params| {
                        let state = state.clone();
                        async move {
                            let result = handle(&state, &method, params);
                            let held = state.lock().unwrap().held.take(&method);
                            if let Some(held) = held {
                                let _ = held.await;
                            }
                            result
                        }
                    });
                }
            }
        });
        Self {
            path,
            state,
            accept,
            _dir: dir,
        }
    }

    /// The socket path, for `ControllerConfig::accounts_socket`.
    pub fn socket(&self) -> &Path {
        &self.path
    }

    /// Every call of `method` received, its params in order.
    pub fn calls(&self, method: &str) -> Vec<Value> {
        self.state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }

    /// Holds the next call of `method`, once recorded and its answer chosen, until the [`Hold`]
    /// is released.
    pub fn hold(&self, method: &str) -> Hold {
        self.state.lock().unwrap().held.hold(method)
    }

    /// Answers every later call of `method` with `result`.
    pub fn answer_with(&self, method: &str, result: Value) {
        self.state
            .lock()
            .unwrap()
            .results
            .insert(method.to_owned(), result);
    }
}

/// A Settings › Models state with one provider, `anthropic`, and no models (the controller
/// puts the agent's in).
pub fn models_state() -> Value {
    json!({
        "providers": [{
            "id": "anthropic", "label": "Anthropic", "source": "none", "takes_key": true,
            "token_prefix": "sk-ant-oat", "can_sign_in": true, "key": null, "signed_in": null,
            "gateway": null, "test": null, "account": null, "account_of": null,
            "can_add_account": true, "usage": null
        }],
        "models": [], "models_error": null, "no_catalog": false,
        "defaults": {"provider": null, "model": null, "thinking": null}
    })
}

fn handle(state: &Mutex<State>, method: &str, params: Value) -> Result<Value, RpcError> {
    let mut st = state.lock().unwrap();
    st.calls.push((method.to_owned(), params.clone()));
    if let Some(result) = st.results.get(method) {
        return Ok(result.clone());
    }
    Ok(match method {
        "models.configuration" => {
            let providers: Vec<Value> = params["accounts"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|account| {
                    let id = account.as_str().unwrap_or_default().to_owned();
                    json!({"id": id, "label": id, "sign_in": false, "api": "openai-completions",
                           "base_url": format!("http://{id}.models.internal/v1"),
                           "models": [{"id": format!("{id}-model")}], "headers": {},
                           "stand_in": "controlroom-placeholder"})
                })
                .collect();
            json!({"providers": providers,
                   "defaults": {"provider": null, "model": null, "thinking": null}})
        }
        "models.accounts" => json!({"accounts": []}),
        "models.login_start"
        | "models.login_input"
        | "models.login_wait"
        | "models.login_cancel" => json!({
            "login_id": "01HZY3K6W8Q9X2V4N7B5C1D3EB", "provider": "anthropic", "seq": 2,
            "step": {"kind": "done", "account": null}
        }),
        _ => models_state(),
    })
}
