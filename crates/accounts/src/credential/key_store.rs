//! The key store: API keys and pasted tokens added in Settings › Models.
//!
//! One JSON object, provider (account) id → key, in a 0600 file only the accounts service's user
//! reads (its state dir is 0700 too). No API returns a key: the egress gets it through the
//! credentials socket, injected on the account's route.

use std::collections::BTreeMap;

use controlroom_credentials::fsutil::write_private;
use controlroom_credentials::{AbsPath, PathIoError};
use serde::{Deserialize, Serialize};

use super::{CredentialError, Secret};

/// The keys of a key store file. `Debug` doesn't print them.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KeyStore(BTreeMap<String, String>);

impl std::fmt::Debug for KeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

impl KeyStore {
    /// Reads `path`; a missing file is an empty store.
    pub fn load(path: &AbsPath) -> Result<Self, CredentialError> {
        let bytes = match std::fs::read(path.as_path()) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(CredentialError::Config {
                    path: path.to_string(),
                    problem: e.to_string(),
                });
            }
        };
        // Do not echo parse errors: they can quote a key.
        serde_json::from_slice(&bytes).map_err(|_| CredentialError::Config {
            path: path.to_string(),
            problem: "not a JSON object of strings".to_owned(),
        })
    }

    /// Writes the store to `path` (mode 0600, atomically).
    pub fn save(&self, path: &AbsPath) -> Result<(), PathIoError> {
        let bytes = serde_json::to_vec_pretty(&self.0).expect("a string map serializes");
        write_private(path, &bytes)
    }

    /// Whether `provider` has a key.
    pub fn contains(&self, provider: &str) -> bool {
        self.0.contains_key(provider)
    }

    /// `provider`'s key.
    pub fn get(&self, provider: &str) -> Option<Secret> {
        self.0.get(provider).map(|key| Secret(key.clone()))
    }

    /// Adds or replaces `provider`'s key.
    pub fn insert(&mut self, provider: &str, key: &str) {
        self.0.insert(provider.to_owned(), key.to_owned());
    }

    /// Removes `provider`'s key; whether there was one.
    pub fn remove(&mut self, provider: &str) -> bool {
        self.0.remove(provider).is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn round_trip_private_and_redacted() {
        let t = tempfile::tempdir().unwrap();
        let path = AbsPath::from_path(&t.path().join("keys.json")).unwrap();
        assert_eq!(KeyStore::load(&path).unwrap(), KeyStore::default());
        let mut store = KeyStore::default();
        store.insert("anthropic", "sk-test-secret");
        store.save(&path).unwrap();
        let mode = std::fs::metadata(path.as_path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let loaded = KeyStore::load(&path).unwrap();
        assert_eq!(loaded.get("anthropic").unwrap().expose(), "sk-test-secret");
        assert!(!format!("{loaded:?}").contains("sk-test"));
        assert!(loaded.contains("anthropic") && !loaded.contains("openai"));

        std::fs::write(path.as_path(), "{\"anthropic\": 4").unwrap();
        let err = KeyStore::load(&path).unwrap_err().to_string();
        assert!(!err.contains("anthropic"), "{err}");
    }
}
