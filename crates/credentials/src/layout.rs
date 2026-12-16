//! The per-session directory layout owned by the agent daemon (spec §11.4).
//!
//! ```text
//! <state>/sessions/<id>/agent/            PI_CODING_AGENT_DIR
//! <state>/sessions/<id>/home/             HOME
//! <state>/sessions/<id>/tmp/              TMPDIR
//! <state>/sessions/<id>/credentials.json  credential manifest (for the token broker)
//! ```

use crate::names::SessionId;
use crate::paths::AbsPath;

/// Paths of one session's directory tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLayout {
    id: SessionId,
    root: AbsPath,
}

impl SessionLayout {
    /// The layout of session `id` under the daemon state directory `state_dir`.
    pub fn new(state_dir: &AbsPath, id: &SessionId) -> Self {
        Self {
            id: id.clone(),
            root: state_dir.join("sessions").join(id.as_str()),
        }
    }

    /// The session id.
    pub fn id(&self) -> &SessionId {
        &self.id
    }

    /// `sessions/<id>`.
    pub fn root(&self) -> &AbsPath {
        &self.root
    }

    /// `PI_CODING_AGENT_DIR`.
    pub fn agent(&self) -> AbsPath {
        self.root.join("agent")
    }

    /// The agent's `HOME`.
    pub fn home(&self) -> AbsPath {
        self.root.join("home")
    }

    /// The agent's `TMPDIR`.
    pub fn tmp(&self) -> AbsPath {
        self.root.join("tmp")
    }

    /// The credential manifest read by `controlroom-agentd credential`.
    pub fn credential_manifest(&self) -> AbsPath {
        self.root.join("credentials.json")
    }

    /// The agent's own directories.
    pub fn agent_dirs(&self) -> [AbsPath; 3] {
        [self.agent(), self.home(), self.tmp()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_paths() {
        let id = SessionId::new("01HZY3K4M5N6P7Q8R9S0T1V2W3").unwrap();
        let l = SessionLayout::new(
            &AbsPath::new("/home/alice/.local/share/controlroom").unwrap(),
            &id,
        );
        assert_eq!(
            l.agent().as_str(),
            "/home/alice/.local/share/controlroom/sessions/01HZY3K4M5N6P7Q8R9S0T1V2W3/agent"
        );
        assert_eq!(
            l.credential_manifest().file_name(),
            Some("credentials.json")
        );
        assert!(l.root().contains(&l.tmp()));
    }
}
