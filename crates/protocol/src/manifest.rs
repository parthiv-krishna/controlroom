//! The agent manifest, version 1 (spec §14.2): `/etc/controlroom/agents.json`, written by the
//! host module from the agents' declarations. It is how the controller finds its agents and how
//! the accounts service tells which agent an egress process serves. Unknown fields are ignored;
//! a manifest of another version is refused.

use serde::Deserialize;

use crate::ids::AgentId;

/// The only manifest version this build reads.
pub const MANIFEST_VERSION: u32 = 1;

/// The manifest.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    /// Every declared agent.
    pub agents: Vec<ManifestAgent>,
}

/// One declared agent (the fields this build reads).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ManifestAgent {
    /// The agent's name, its id everywhere.
    pub name: AgentId,
    /// The systemd unit running the agent's VM (`microvm@<name>.service`): what the controller
    /// starts, stops and restarts.
    pub vm_unit: String,
    /// microvm.nix's directory of the agent's VM: its `current` link names the declared
    /// configuration, `booted` the one the running VM booted.
    pub vm_state_dir: String,
    /// The host side of the agent VM's vsock (cloud-hypervisor's hybrid vsock socket).
    pub vsock_socket: String,
    /// The user its egress runs as: the credentials socket names the agent by it.
    pub egress_user: String,
    /// The model accounts the agent may use (`models.accounts`).
    pub accounts: Vec<String>,
}

/// Why a manifest can't be used.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// Not valid JSON of the manifest's shape.
    #[error("invalid agent manifest: {0}")]
    Invalid(#[from] serde_json::Error),
    /// Another version.
    #[error("agent manifest version {0} (this build reads version {MANIFEST_VERSION})")]
    Version(u32),
    /// Two agents with one name.
    #[error("agent {0} is declared twice")]
    Duplicate(AgentId),
}

impl Manifest {
    /// Parses a manifest.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        #[derive(Deserialize)]
        struct Versioned {
            version: u32,
        }
        let Versioned { version } = serde_json::from_str(text)?;
        if version != MANIFEST_VERSION {
            return Err(ManifestError::Version(version));
        }
        let manifest: Self = serde_json::from_str(text)?;
        let mut names = std::collections::HashSet::new();
        if let Some(twice) = manifest.agents.iter().find(|a| !names.insert(&a.name)) {
            return Err(ManifestError::Duplicate(twice.name.clone()));
        }
        Ok(manifest)
    }

    /// The agent whose egress runs as `user`.
    pub fn by_egress_user(&self, user: &str) -> Option<&ManifestAgent> {
        self.agents.iter().find(|a| a.egress_user == user)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALPHA: &str = r#"{"name": "agent-alpha", "memory": 2048,
        "vm_unit": "microvm@agent-alpha.service",
        "vm_state_dir": "/var/lib/microvms/agent-alpha",
        "vsock_socket": "/run/controlroom-agents/agent-alpha/vsock.sock",
        "egress_user": "cr-egress-agent-alpha", "accounts": ["work"],
        "routes": [{"name": "forge", "host": "forge.internal"}]}"#;

    #[test]
    fn version_1_with_unknown_fields() {
        let manifest =
            Manifest::parse(&format!(r#"{{"version": 1, "agents": [{ALPHA}]}}"#)).unwrap();
        let alpha = manifest.by_egress_user("cr-egress-agent-alpha").unwrap();
        assert_eq!(
            (alpha.name.as_str(), &alpha.accounts[..]),
            ("agent-alpha", &["work".to_owned()][..])
        );
        assert_eq!(alpha.vm_unit, "microvm@agent-alpha.service");
        assert!(manifest.by_egress_user("nobody").is_none());
        assert!(matches!(
            Manifest::parse(r#"{"version": 2, "agents": []}"#),
            Err(ManifestError::Version(2))
        ));
        assert!(Manifest::parse(r#"{"version": 1}"#).is_err());
        assert!(matches!(
            Manifest::parse(&format!(
                r#"{{"version": 1, "agents": [{ALPHA}, {ALPHA}]}}"#
            )),
            Err(ManifestError::Duplicate(_))
        ));
    }
}
