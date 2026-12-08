//! The running agents (spec §6.6, §11.2): each session whose supervisor runs, with its agent's
//! age and when its sandbox proxy's CA expires. The CA is created when nono starts and lives as
//! long as the session's profile says (`network.tls_intercept.ca_validity`; nono's default for
//! profiles from before it was set); an agent without credential routes has none.

use std::time::Duration;

use controlroom_sandbox::proxy::{NONO_DEFAULT_CA_VALIDITY, parse_validity};
use controlroom_transcript::ProcessKind;
use serde_json::Value;

use crate::dirs::Dirs;

/// One running agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningAgent {
    /// The session id.
    pub session: String,
    /// How long its agent has run.
    pub age: Duration,
    /// Its proxy CA's lifetime; `None` without credential routes (no interception).
    pub ca_validity: Option<Duration>,
}

impl RunningAgent {
    /// One line for `doctor --human`, with whether it needs attention (the CA has expired or
    /// expires within a day: the agent daemon should have replaced it).
    pub fn describe(&self) -> (bool, String) {
        let age = format!("{} up {}", self.session, human(self.age));
        let Some(validity) = self.ca_validity else {
            return (false, format!("{age}, no proxy CA"));
        };
        match validity.checked_sub(self.age) {
            Some(left) => (
                left < Duration::from_secs(24 * 3600),
                format!("{age}, proxy CA expires in {}", human(left)),
            ),
            None => (
                true,
                format!("{age}, proxy CA EXPIRED {} ago", human(self.age - validity)),
            ),
        }
    }
}

/// The agents whose supervisors run now (`now_ms`: unix ms), by session id.
pub fn running_agents(dirs: &Dirs, now_ms: u64) -> Vec<RunningAgent> {
    let sessions = dirs.state().join("sessions");
    let mut agents: Vec<RunningAgent> = std::fs::read_dir(sessions.as_path())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            let info = controlroom_supervisor::read_info(&dir)?;
            let alive = std::path::Path::new(&format!("/proc/{}", info.child_pid)).exists();
            if info.kind != ProcessKind::Agent || !alive {
                return None;
            }
            let profile = std::fs::read_to_string(dir.join("profile.json")).ok();
            Some(RunningAgent {
                session: entry.file_name().to_string_lossy().into_owned(),
                age: Duration::from_millis(now_ms.saturating_sub(info.started_at)),
                ca_validity: profile.as_deref().and_then(ca_validity),
            })
        })
        .collect();
    agents.sort_by(|a, b| a.session.cmp(&b.session));
    agents
}

/// The CA lifetime a profile gives its routes.
fn ca_validity(profile: &str) -> Option<Duration> {
    let profile: Value = serde_json::from_str(profile).ok()?;
    let network = profile.get("network")?;
    let routes = network.get("custom_credentials")?.as_object()?;
    if routes.is_empty() {
        return None;
    }
    match network.pointer("/tls_intercept/ca_validity") {
        Some(value) => parse_validity(value.as_str()?),
        None => Some(NONO_DEFAULT_CA_VALIDITY),
    }
}

/// `3d 4h`, `5h 12m`, `42s`: the two largest units.
fn human(d: Duration) -> String {
    let secs = d.as_secs();
    let (days, hours, minutes) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60);
    match (days, hours, minutes) {
        (0, 0, 0) => format!("{secs}s"),
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Duration = Duration::from_secs(86_400);

    #[test]
    fn the_ca_lifetime_comes_from_the_profile() {
        let routes = r#""custom_credentials": {"cr_x": {}}"#;
        let with =
            format!(r#"{{"network": {{{routes}, "tls_intercept": {{"ca_validity": "30d"}}}}}}"#);
        assert_eq!(ca_validity(&with), Some(30 * DAY));
        let old = format!(r#"{{"network": {{{routes}}}}}"#);
        assert_eq!(ca_validity(&old), Some(DAY));
        assert_eq!(ca_validity(r#"{"network": {"block": true}}"#), None);
    }

    #[test]
    fn expiry_is_described_and_flagged() {
        let agent = |age, validity| RunningAgent {
            session: "S".into(),
            age,
            ca_validity: validity,
        };
        assert_eq!(
            agent(DAY + Duration::from_secs(7200), Some(30 * DAY)).describe(),
            (false, "S up 1d 2h, proxy CA expires in 28d 22h".into())
        );
        assert_eq!(
            agent(Duration::from_secs(20 * 3600), Some(DAY)).describe(),
            (true, "S up 20h 0m, proxy CA expires in 4h 0m".into())
        );
        assert_eq!(
            agent(DAY + Duration::from_secs(60), Some(DAY)).describe(),
            (true, "S up 1d 0h, proxy CA EXPIRED 1m ago".into())
        );
        assert_eq!(
            agent(Duration::from_secs(42), None).describe(),
            (false, "S up 42s, no proxy CA".into())
        );
    }
}
