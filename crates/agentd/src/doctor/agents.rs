//! Agent dependencies: whether each `agents.toml` command resolves through the login shell to a
//! program. A missing program marks that agent unavailable, with the reason.

use std::path::Path;

use controlroom_credentials::AbsPath;
use controlroom_protocol::agentd::{AgentInfo, AgentStatus};

use crate::config::agents::Agents;
use crate::shell::{command_program, resolve_program};

/// Checks every configured agent, in parallel (login shells can be slow).
pub fn check_agents(shell: &AbsPath, agents: &Agents) -> Vec<AgentInfo> {
    std::thread::scope(|scope| {
        let checks: Vec<_> = agents
            .0
            .iter()
            .map(|(name, entry)| {
                scope.spawn(move || {
                    let (status, path, detail) = resolve(shell, &entry.command);
                    AgentInfo {
                        agent: name.clone(),
                        driver: entry.driver,
                        command: entry.command.clone(),
                        status,
                        path: path.map(Into::into),
                        detail,
                    }
                })
            })
            .collect();
        checks
            .into_iter()
            .map(|c| c.join().expect("agent checks don't panic"))
            .collect()
    })
}

fn resolve(shell: &AbsPath, command: &str) -> (AgentStatus, Option<String>, String) {
    let Some(program) = command_program(command) else {
        return (AgentStatus::Missing, None, "empty command".into());
    };
    let path = match resolve_program(shell, program) {
        Ok(Some(path)) => path,
        Ok(None) => {
            return (
                AgentStatus::Missing,
                None,
                format!("`{program}` not found by the login shell ({shell} -lc)"),
            );
        }
        Err(e) => return (AgentStatus::Unknown, None, e.describe(shell.as_str())),
    };
    if !Path::new(&path).is_absolute() {
        return (
            AgentStatus::Missing,
            None,
            format!(
                "`{program}` is a shell alias, function or builtin ({path}); \
                 set `command` in agents.toml to a program"
            ),
        );
    }
    (
        AgentStatus::Ok,
        Some(path.clone()),
        format!("found at {path}"),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;

    use controlroom_protocol::session::DriverKind;

    use super::*;
    use crate::config::agents::AgentEntry;

    fn executable(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn resolves_through_the_login_shell() {
        let t = tempfile::tempdir().unwrap();
        let agent = t.path().join("bin/agent");
        executable(&agent);
        let entry = |command: String| AgentEntry {
            command,
            driver: DriverKind::Pi,
        };
        let agents = Agents(BTreeMap::from([
            (
                "found".to_owned(),
                entry(format!("{} --mode rpc", agent.display())),
            ),
            ("builtin".to_owned(), entry("true".into())),
            (
                "missing".to_owned(),
                entry("controlroom-no-such-agent --mode rpc".into()),
            ),
            ("empty".to_owned(), entry("  ".into())),
        ]));
        let infos = check_agents(&AbsPath::new("/bin/sh").unwrap(), &agents);
        let by_name = |n: &str| infos.iter().find(|i| i.agent == n).unwrap();
        assert_eq!(by_name("found").status, AgentStatus::Ok);
        assert!(by_name("found").path.is_some());
        assert_eq!(by_name("builtin").status, AgentStatus::Missing);
        assert!(
            by_name("builtin")
                .detail
                .contains("alias, function or builtin")
        );
        assert_eq!(by_name("missing").status, AgentStatus::Missing);
        assert!(
            by_name("missing")
                .detail
                .contains("controlroom-no-such-agent")
        );
        assert_eq!(by_name("empty").status, AgentStatus::Missing);
    }
}
