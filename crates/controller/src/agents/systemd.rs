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
    ) -> Result<HashMap<String, UnitState>, String> {
        if units.is_empty() {
            return Ok(HashMap::new());
        }
        let mut args = vec!["show", "--property=Id,ActiveState", "--"];
        args.extend_from_slice(units);
        Ok(parse_show(&self.run(&args).await?))
    }
}

/// Parses `systemctl show --property=Id,ActiveState`: one block of `key=value` lines per unit,
/// separated by blank lines.
fn parse_show(text: &str) -> HashMap<String, UnitState> {
    text.split("\n\n")
        .filter_map(|block| {
            let mut id = None;
            let mut state = UnitState::Unknown;
            for line in block.lines() {
                match line.split_once('=') {
                    Some(("Id", value)) => id = Some(value.to_owned()),
                    Some(("ActiveState", value)) => {
                        state = match value {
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
            Some((id?, state))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_output_names_each_units_state() {
        let states = parse_show(
            "Id=microvm@agent-alpha.service\nActiveState=active\n\n\
             Id=microvm@agent-beta.service\nActiveState=inactive\n\n\
             ActiveState=failed\nId=microvm@agent-gamma.service\n",
        );
        assert_eq!(states["microvm@agent-alpha.service"], UnitState::Active);
        assert_eq!(states["microvm@agent-beta.service"], UnitState::Inactive);
        assert_eq!(states["microvm@agent-gamma.service"], UnitState::Failed);
    }
}
