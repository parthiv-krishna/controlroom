//! The agents' VM units through `systemctl`: start, stop and restart (polkit allows the
//! controller's user exactly these verbs on exactly the declared `microvm@<name>` units), and
//! their state (`systemctl show`, which needs no authorization).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use tokio::process::Command;

/// How long one `systemctl` call may take.
const TIMEOUT: Duration = Duration::from_secs(20);

/// A lifecycle action on an agent's VM unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verb {
    Start,
    Stop,
    Restart,
}

impl Verb {
    fn as_str(self) -> &'static str {
        match self {
            Verb::Start => "start",
            Verb::Stop => "stop",
            Verb::Restart => "restart",
        }
    }
}

/// A VM unit's state, as far as the agent's state needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum UnitState {
    /// Not known (no `systemctl`, or it couldn't be asked).
    #[default]
    Unknown,
    /// Stopped.
    Inactive,
    /// Starting, running or stopping.
    Active,
    /// Failed.
    Failed,
}

/// A VM unit as `systemctl show` reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UnitStatus {
    /// Its state.
    pub state: UnitState,
    /// Its current invocation (systemd's `InvocationID`, new each time the unit starts).
    pub invocation: Option<String>,
}

impl UnitStatus {
    /// Whether the unit started since it was `before`: it became active, or it is active in
    /// another invocation (it restarted, which `ActiveState` alone may never show).
    pub(crate) fn started_since(&self, before: &UnitStatus) -> bool {
        self.state == UnitState::Active
            && (before.state != UnitState::Active
                || (self.invocation.is_some() && self.invocation != before.invocation))
    }
}

/// `systemctl` at a path.
#[derive(Debug, Clone)]
pub(crate) struct Systemctl {
    program: PathBuf,
}

impl Systemctl {
    /// The `systemctl` at `program`.
    pub(crate) fn new(program: PathBuf) -> Self {
        Self { program }
    }

    async fn run(&self, args: &[&str]) -> Result<String, String> {
        let mut command = Command::new(&self.program);
        command.args(args).kill_on_drop(true);
        let output = tokio::time::timeout(TIMEOUT, command.output())
            .await
            .map_err(|_| format!("systemctl {} took longer than {TIMEOUT:?}", args.join(" ")))?
            .map_err(|e| format!("running {}: {e}", self.program.display()))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "systemctl {} failed ({}): {}",
                args.join(" "),
                output.status,
                stderr.trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Queues `verb` on `unit` without waiting for it to finish (its progress shows in
    /// [`Self::states`]).
    pub(crate) async fn act(&self, verb: Verb, unit: &str) -> Result<(), String> {
        self.run(&["--no-ask-password", "--no-block", verb.as_str(), "--", unit])
            .await
            .map(drop)
    }

    /// The state of each unit.
    pub(crate) async fn states(
        &self,
        units: &[&str],
    ) -> Result<HashMap<String, UnitStatus>, String> {
        if units.is_empty() {
            return Ok(HashMap::new());
        }
        let mut args = vec!["show", "--property=Id,ActiveState,InvocationID", "--"];
        args.extend_from_slice(units);
        Ok(parse_show(&self.run(&args).await?))
    }
}

/// Parses `systemctl show --property=Id,ActiveState,InvocationID`: one block of `key=value`
/// lines per unit, separated by blank lines.
fn parse_show(text: &str) -> HashMap<String, UnitStatus> {
    text.split("\n\n")
        .filter_map(|block| {
            let mut id = None;
            let mut status = UnitStatus::default();
            for line in block.lines() {
                match line.split_once('=') {
                    Some(("Id", value)) => id = Some(value.to_owned()),
                    Some(("InvocationID", value)) if !value.is_empty() => {
                        status.invocation = Some(value.to_owned());
                    }
                    Some(("ActiveState", value)) => {
                        status.state = match value {
                            "inactive" => UnitState::Inactive,
                            "failed" => UnitState::Failed,
                            "active" | "activating" | "deactivating" | "reloading"
                            | "refreshing" => UnitState::Active,
                            _ => UnitState::Unknown,
                        }
                    }
                    _ => {}
                }
            }
            Some((id?, status))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_output_names_each_units_state_and_invocation() {
        let states = parse_show(
            "Id=microvm@agent-alpha.service\nActiveState=active\nInvocationID=a1\n\n\
             Id=microvm@agent-beta.service\nActiveState=inactive\nInvocationID=\n\n\
             ActiveState=failed\nId=microvm@agent-gamma.service\n",
        );
        let alpha = &states["microvm@agent-alpha.service"];
        assert_eq!(
            (alpha.state, alpha.invocation.as_deref()),
            (UnitState::Active, Some("a1"))
        );
        assert_eq!(
            states["microvm@agent-beta.service"],
            UnitStatus {
                state: UnitState::Inactive,
                invocation: None
            }
        );
        assert_eq!(
            states["microvm@agent-gamma.service"].state,
            UnitState::Failed
        );
    }

    #[test]
    fn a_unit_starts_when_it_becomes_active_or_runs_a_new_invocation() {
        let status = |state, invocation: Option<&str>| UnitStatus {
            state,
            invocation: invocation.map(str::to_owned),
        };
        let running = status(UnitState::Active, Some("a1"));
        assert!(running.started_since(&status(UnitState::Inactive, None)));
        assert!(running.started_since(&UnitStatus::default()), "first seen");
        assert!(!running.started_since(&running), "the same run");
        // A restart: `activating` and `deactivating` are active too, only the invocation tells.
        assert!(status(UnitState::Active, Some("a2")).started_since(&running));
        assert!(!status(UnitState::Inactive, None).started_since(&running));
    }
}
