//! pi's agent dir in an agent's VM (spec §11.1; R9, R11, R20): what every pi of the agent runs
//! with (`PI_CODING_AGENT_DIR`).
//!
//! It is made of two parts:
//!
//! - the agent's own pi configuration from its Nix file ([`PiBase`], `/etc/controlroom/pi`):
//!   settings, `AGENTS.md`, skills;
//! - its model accounts from the controller (`models.configure`): one pi provider per account,
//!   whose base URL is the account's route on the egress, with a stand-in credential
//!   ([`crate::stand_ins`]), and the defaults of new sessions.
//!
//! [`pi_files`] builds the generated files ([`PiFiles`]) without touching the disk, so the agent
//! daemon can compare their [`PiFiles::hash`] with the last one and recycle agents only when it
//! changed; [`PiFiles::write`] writes them, keeping what pi keeps there (its sessions).

use std::fs;
use std::io;
use std::os::unix::fs::symlink;

use controlroom_protocol::agentd::ModelsConfigureParams;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::fsutil::{PathIoError, at, create_private_dir, write_atomic};
use crate::paths::AbsPath;
use crate::stand_ins::{FAR_FUTURE_MS, PLACEHOLDER};

/// Why the agent dir can't be built or written.
#[derive(Debug, thiserror::Error)]
pub enum PiConfigError {
    /// Filesystem error.
    #[error(transparent)]
    Io(#[from] PathIoError),
    /// The agent's `settings.json` is not a JSON object.
    #[error("{0}: expected a JSON object")]
    NotAnObject(String),
}

/// The agent's own pi configuration (its Nix file's `pi.*`, under `/etc/controlroom/pi`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PiBase {
    /// pi's settings.
    pub settings: Map<String, Value>,
    /// pi's global `AGENTS.md`.
    pub agents_md: Option<String>,
    /// A directory of skills, linked as the agent dir's `skills`.
    pub skills: Option<AbsPath>,
}

impl PiBase {
    /// Reads `dir` (`settings.json`, `AGENTS.md`, `skills/`); what is missing is empty.
    pub fn load(dir: &AbsPath) -> Result<Self, PiConfigError> {
        let read = |name: &str| match fs::read_to_string(dir.join(name).as_path()) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => at(dir.join(name).as_path(), Err(e)),
        };
        let settings = match read("settings.json")? {
            None => Map::new(),
            Some(text) => match serde_json::from_str(&text) {
                Ok(Value::Object(map)) => map,
                _ => {
                    return Err(PiConfigError::NotAnObject(
                        dir.join("settings.json").to_string(),
                    ));
                }
            },
        };
        let skills = dir.join("skills");
        Ok(Self {
            settings,
            agents_md: read("AGENTS.md")?,
            skills: skills.as_path().is_dir().then_some(skills),
        })
    }
}

/// The generated agent dir: pi's `settings.json`, `models.json` and `auth.json`, its
/// `AGENTS.md` and the skills link.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PiFiles {
    /// `settings.json`.
    pub settings: Map<String, Value>,
    /// `models.json`.
    pub models: Map<String, Value>,
    /// `auth.json`: stand-ins only.
    pub auth: Map<String, Value>,
    /// `AGENTS.md`.
    pub agents_md: Option<String>,
    /// Where `skills` links to.
    pub skills: Option<AbsPath>,
}

/// The agent dir for `base` and the agent's `accounts`. The settings are the agent's, with
/// `"transport": "sse"` (routes forward plain HTTP requests, so pi's WebSocket attempt would
/// only fail first) and the defaults of new sessions over the agent's own.
pub fn pi_files(base: &PiBase, accounts: &ModelsConfigureParams) -> PiFiles {
    let mut settings = base.settings.clone();
    settings.insert("transport".into(), json!("sse"));
    let defaults = &accounts.defaults;
    for (key, value) in [
        ("defaultProvider", &defaults.provider),
        ("defaultModel", &defaults.model),
        ("defaultThinkingLevel", &defaults.thinking),
    ] {
        if let Some(value) = value {
            settings.insert(key.into(), json!(value));
        }
    }
    let mut providers = Map::new();
    let mut auth = Map::new();
    for provider in &accounts.providers {
        // A provider pi doesn't know (an API or models of its own) is defined here.
        let pi_knows = provider.api.is_none() && provider.models.is_empty();
        let mut entry = Map::new();
        entry.insert("baseUrl".into(), json!(provider.base_url));
        if !pi_knows {
            entry.insert("name".into(), json!(provider.label));
        }
        if let Some(api) = &provider.api {
            entry.insert("api".into(), json!(api));
        }
        if !provider.models.is_empty() {
            entry.insert("models".into(), json!(provider.models));
        }
        if !provider.headers.is_empty() {
            entry.insert("headers".into(), json!(provider.headers));
        }
        providers.insert(provider.id.clone(), Value::Object(entry));
        // pi takes some of its own providers' sign-ins (ChatGPT's) only as OAuth credentials;
        // this one never expires, so pi never refreshes it.
        let credential = if provider.sign_in && pi_knows {
            json!({"type": "oauth", "access": provider.stand_in, "refresh": PLACEHOLDER,
                   "expires": FAR_FUTURE_MS})
        } else {
            json!({"type": "api_key", "key": provider.stand_in})
        };
        auth.insert(provider.id.clone(), credential);
    }
    let mut models = Map::new();
    models.insert("providers".into(), Value::Object(providers));
    PiFiles {
        settings,
        models,
        auth,
        agents_md: base.agents_md.clone(),
        skills: base.skills.clone(),
    }
}

impl PiFiles {
    /// A digest of the files: equal digests, the same agent dir.
    pub fn hash(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("the agent dir serializes");
        Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Writes the files into `dir` (created 0700 if missing), replacing the generated ones and
    /// keeping everything else (pi's sessions).
    pub fn write(&self, dir: &AbsPath) -> Result<(), PiConfigError> {
        create_private_dir(dir.as_path())?;
        for (name, map) in [
            ("settings.json", &self.settings),
            ("models.json", &self.models),
            ("auth.json", &self.auth),
        ] {
            let mut bytes = serde_json::to_vec_pretty(map).expect("a JSON map serializes");
            bytes.push(b'\n');
            write_atomic(dir.join(name).as_path(), &bytes, 0o600)?;
        }
        let agents_md = dir.join("AGENTS.md");
        match &self.agents_md {
            Some(text) => write_atomic(agents_md.as_path(), text.as_bytes(), 0o600)?,
            None => remove(&agents_md)?,
        }
        let link = dir.join("skills");
        let linked = fs::symlink_metadata(link.as_path()).is_ok_and(|m| m.file_type().is_symlink());
        if linked {
            remove(&link)?;
        }
        if let Some(skills) = &self.skills {
            at(link.as_path(), symlink(skills.as_path(), link.as_path()))?;
        }
        Ok(())
    }
}

/// Removes `path` if it exists.
fn remove(path: &AbsPath) -> Result<(), PathIoError> {
    match fs::remove_file(path.as_path()) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => at(path.as_path(), Err(e)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use controlroom_protocol::accounts::ModelDefaults;
    use controlroom_protocol::agentd::ConfiguredProvider;

    use super::*;

    fn accounts() -> ModelsConfigureParams {
        ModelsConfigureParams {
            providers: vec![
                ConfiguredProvider {
                    id: "anthropic".into(),
                    label: "Anthropic".into(),
                    sign_in: true,
                    api: None,
                    base_url: "http://anthropic.models.internal".into(),
                    models: vec![],
                    headers: BTreeMap::new(),
                    stand_in: "sk-ant-oat01-controlroom-placeholder".into(),
                },
                ConfiguredProvider {
                    id: "gw".into(),
                    label: "gw".into(),
                    sign_in: false,
                    api: Some("openai-completions".into()),
                    base_url: "http://gw.models.internal/v1".into(),
                    models: vec![json!({"id": "m1"})],
                    headers: BTreeMap::from([(
                        "x-api-key".to_owned(),
                        "controlroom-placeholder".to_owned(),
                    )]),
                    stand_in: "controlroom-placeholder".into(),
                },
            ],
            defaults: ModelDefaults {
                provider: Some("gw".into()),
                model: Some("m1".into()),
                thinking: None,
            },
        }
    }

    #[test]
    fn providers_point_at_their_routes_with_stand_ins() {
        let base = PiBase {
            settings:
                json!({"defaultProvider": "other", "quietStartup": true, "transport": "websocket"})
                    .as_object()
                    .unwrap()
                    .clone(),
            agents_md: Some("Work in ~/work.".into()),
            skills: None,
        };
        let files = pi_files(&base, &accounts());
        assert_eq!(
            Value::Object(files.settings.clone()),
            json!({"defaultProvider": "gw", "defaultModel": "m1", "quietStartup": true, "transport": "sse"})
        );
        assert_eq!(
            Value::Object(files.models.clone()),
            json!({"providers": {
                "anthropic": {"baseUrl": "http://anthropic.models.internal"},
                "gw": {"baseUrl": "http://gw.models.internal/v1", "name": "gw", "api": "openai-completions",
                       "models": [{"id": "m1"}], "headers": {"x-api-key": "controlroom-placeholder"}}
            }})
        );
        assert_eq!(
            Value::Object(files.auth.clone()),
            json!({
                "anthropic": {"type": "oauth", "access": "sk-ant-oat01-controlroom-placeholder",
                              "refresh": PLACEHOLDER, "expires": FAR_FUTURE_MS},
                "gw": {"type": "api_key", "key": "controlroom-placeholder"}
            })
        );
        assert_eq!(files.hash(), pi_files(&base, &accounts()).hash());
        assert_ne!(files.hash(), pi_files(&base, &Default::default()).hash());
    }

    #[test]
    fn writing_keeps_pis_sessions_and_follows_the_base() {
        let t = tempfile::tempdir().unwrap();
        let root = AbsPath::from_path(t.path()).unwrap();
        let etc = root.join("etc");
        fs::create_dir_all(etc.join("skills/review").as_path()).unwrap();
        fs::write(
            etc.join("settings.json").as_path(),
            r#"{"quietStartup": true}"#,
        )
        .unwrap();
        fs::write(etc.join("AGENTS.md").as_path(), "Be brief.").unwrap();
        let base = PiBase::load(&etc).unwrap();
        assert_eq!(base.agents_md.as_deref(), Some("Be brief."));
        assert_eq!(base.skills, Some(etc.join("skills")));

        let dir = root.join("home/.pi/agent");
        pi_files(&base, &accounts()).write(&dir).unwrap();
        fs::create_dir_all(dir.join("sessions/x").as_path()).unwrap();
        let read = |name: &str| fs::read_to_string(dir.join(name).as_path()).unwrap();
        assert!(read("models.json").contains("gw.models.internal"));
        assert_eq!(read("AGENTS.md"), "Be brief.");
        assert!(dir.join("skills/review").as_path().is_dir());

        // Without accounts, AGENTS.md or skills: they go; pi's sessions stay.
        pi_files(&PiBase::default(), &Default::default())
            .write(&dir)
            .unwrap();
        assert!(!read("models.json").contains("gw"));
        assert!(!dir.join("AGENTS.md").as_path().exists());
        assert!(fs::symlink_metadata(dir.join("skills").as_path()).is_err());
        assert!(dir.join("sessions/x").as_path().is_dir());
        assert!(PiBase::load(&root.join("missing")).unwrap() == PiBase::default());
    }
}
