//! Upgrades (spec §11.1, §12). A host switch never restarts a running agent VM (microvm.nix's
//! `restartIfChanged = false`); it only points the VM's `current` link at the new configuration,
//! while `booted` keeps naming the one the VM booted (microvm.nix's links in the VM's state
//! directory, readable by everyone). When they differ, the agent's configuration changed, and the
//! controller restarts the agent at a safe point: no session busy, nothing queued. A guest whose
//! agent daemon can't serve this controller (another protocol major) is restarted at once when a
//! changed configuration is waiting; it is left `failed` otherwise, since a restart would boot
//! the same guest.

use std::path::{Path, PathBuf};

use controlroom_protocol::session::{SessionState, SessionSummary};

/// An agent VM's configuration links.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ConfigLinks {
    /// The declared configuration.
    pub current: Option<PathBuf>,
    /// The configuration the running VM booted; absent while it is stopped.
    pub booted: Option<PathBuf>,
}

impl ConfigLinks {
    /// Reads the links in microvm.nix's state directory of the agent's VM.
    pub(crate) async fn read(vm_state_dir: &Path) -> Self {
        let link = |name: &str| {
            let path = vm_state_dir.join(name);
            async move { tokio::fs::read_link(path).await.ok() }
        };
        Self {
            current: link("current").await,
            booted: link("booted").await,
        }
    }

    /// The running VM booted another configuration than the declared one.
    pub(crate) fn changed(&self) -> bool {
        matches!((&self.current, &self.booted), (Some(c), Some(b)) if c != b)
    }
}

/// Whether nothing would be cut off by restarting an agent whose sessions are `sessions`: none
/// is starting, working or waiting on a blocking request, and none has anything queued.
pub(crate) fn safe_point<'a>(mut sessions: impl Iterator<Item = &'a SessionSummary>) -> bool {
    sessions.all(|s| {
        !matches!(
            s.state,
            SessionState::Starting
                | SessionState::Working
                | SessionState::AwaitingPermission
                | SessionState::AwaitingInput
        ) && s.queue.len == 0
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention::tests::summary;

    #[tokio::test]
    async fn a_configuration_changes_when_current_and_booted_differ() {
        let dir = tempfile::tempdir().unwrap();
        let links = ConfigLinks::read(dir.path()).await;
        assert_eq!(links, ConfigLinks::default());
        assert!(!links.changed(), "no VM");
        std::os::unix::fs::symlink("/nix/store/one", dir.path().join("current")).unwrap();
        assert!(!ConfigLinks::read(dir.path()).await.changed(), "stopped");
        std::os::unix::fs::symlink("/nix/store/one", dir.path().join("booted")).unwrap();
        assert!(
            !ConfigLinks::read(dir.path()).await.changed(),
            "booted what is declared"
        );
        std::fs::remove_file(dir.path().join("current")).unwrap();
        std::os::unix::fs::symlink("/nix/store/two", dir.path().join("current")).unwrap();
        assert!(ConfigLinks::read(dir.path()).await.changed());
    }

    #[test]
    fn a_safe_point_has_no_busy_session_and_nothing_queued() {
        let idle = summary();
        let mut working = summary();
        working.state = SessionState::Working;
        let mut queued = summary();
        queued.queue.len = 1;
        let mut asking = summary();
        asking.state = SessionState::AwaitingPermission;
        assert!(safe_point([&idle].into_iter()));
        assert!(safe_point(std::iter::empty()));
        for busy in [&working, &queued, &asking] {
            assert!(!safe_point([&idle, busy].into_iter()));
        }
    }
}
