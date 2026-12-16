//! The user pi runs as (spec §11.1, R14). In an agent's VM the daemon runs as `controlroom` with
//! ambient `CAP_SETUID` and `CAP_SETGID`, and pi as `agent`: everything that runs as `agent` (pi,
//! the user's terminals) is started through `setpriv`, which switches to its uid, gid and groups
//! and drops every capability, so pi keeps none (and still has its passwordless sudo: the
//! daemon's unit sets no `NoNewPrivileges`). The daemon's ambient `CAP_KILL` lets its supervisors
//! stop what they started as `agent`. What the daemon runs as itself (the models helper) drops them through
//! `setpriv` too. Without `--agent-user` (development and tests) pi runs as the daemon's
//! own user.

use std::path::Path;

use controlroom_credentials::AbsPath;
use controlroom_protocol::ids::RemotePath;

use crate::shell::login_shell;

/// pi's user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentUser {
    /// Its home: the working directories' `~`, and pi's agent dir under it.
    pub home: AbsPath,
    /// Its login shell, which pi starts in.
    pub shell: AbsPath,
    /// Its name.
    pub name: String,
    /// Another user than the daemon's: its uid and gid.
    switch: Option<(u32, u32)>,
}

/// Why the agent's user can't be used.
#[derive(Debug, thiserror::Error)]
pub enum AgentUserError {
    /// No such user in the passwd file.
    #[error("no user {0} in {1}")]
    Unknown(String, String),
    /// Its passwd entry is unusable.
    #[error("the passwd entry of {0} is invalid")]
    Invalid(String),
    /// The daemon's own user has no `$HOME`.
    #[error("set HOME or --agent-user")]
    NoHome,
}

impl AgentUser {
    /// The user `name` of the passwd file at `passwd`.
    pub fn named(passwd: &Path, name: &str) -> Result<Self, AgentUserError> {
        let unknown = || AgentUserError::Unknown(name.to_owned(), passwd.display().to_string());
        let text = std::fs::read_to_string(passwd).map_err(|_| unknown())?;
        let line = text
            .lines()
            .find(|line| line.split(':').next() == Some(name))
            .ok_or_else(unknown)?;
        let fields: Vec<&str> = line.split(':').collect();
        let invalid = || AgentUserError::Invalid(name.to_owned());
        let [_, _, uid, gid, _, home, shell] = fields[..] else {
            return Err(invalid());
        };
        Ok(Self {
            home: AbsPath::new(home).map_err(|_| invalid())?,
            shell: AbsPath::new(shell).map_err(|_| invalid())?,
            name: name.to_owned(),
            switch: Some((
                uid.parse().map_err(|_| invalid())?,
                gid.parse().map_err(|_| invalid())?,
            )),
        })
    }

    /// The daemon's own user: `$HOME`, `$SHELL`.
    pub fn own() -> Result<Self, AgentUserError> {
        let home = std::env::var("HOME")
            .ok()
            .and_then(|h| AbsPath::new(&h).ok())
            .ok_or(AgentUserError::NoHome)?;
        Ok(Self {
            home,
            shell: login_shell(),
            name: std::env::var("USER").unwrap_or_default(),
            switch: None,
        })
    }

    /// `argv` as this user: through `setpriv` when it is another user than the daemon's.
    pub fn command(&self, setpriv: &str, argv: Vec<String>) -> Vec<String> {
        let Some((uid, gid)) = self.switch else {
            return argv;
        };
        let mut wrapped = vec![
            setpriv.to_owned(),
            format!("--reuid={uid}"),
            format!("--regid={gid}"),
            "--init-groups".to_owned(),
            "--inh-caps=-all".to_owned(),
            "--ambient-caps=-all".to_owned(),
            "--".to_owned(),
        ];
        wrapped.extend(argv);
        wrapped
    }

    /// `argv` as the daemon's own user, without the capabilities it holds to switch to this
    /// user: through `setpriv` when it is another user than the daemon's (otherwise the daemon
    /// holds none).
    pub fn own_command(&self, setpriv: &str, argv: Vec<String>) -> Vec<String> {
        if self.switch.is_none() {
            return argv;
        }
        let mut wrapped = vec![
            setpriv.to_owned(),
            "--inh-caps=-all".to_owned(),
            "--ambient-caps=-all".to_owned(),
            "--".to_owned(),
        ];
        wrapped.extend(argv);
        wrapped
    }

    /// pi's agent dir: `~/.pi/agent`.
    pub fn pi_agent_dir(&self) -> AbsPath {
        self.home.join(".pi/agent")
    }

    /// `path` with a leading `~` (`~` or `~/…`) taken as this user's home.
    pub fn expand(&self, path: &RemotePath) -> Option<AbsPath> {
        let path = path.as_str();
        let expanded = match path.strip_prefix('~') {
            Some("") => return Some(self.home.clone()),
            Some(rest) if rest.starts_with('/') => format!("{}{rest}", self.home),
            Some(_) => return None,
            None => path.to_owned(),
        };
        AbsPath::new(&expanded).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_user_runs_through_setpriv_without_capabilities() {
        let t = tempfile::tempdir().unwrap();
        let passwd = t.path().join("passwd");
        std::fs::write(
            &passwd,
            "root:x:0:0::/root:/bin/sh\nagent:x:1000:100::/home/agent:/run/current-system/sw/bin/bash\n",
        )
        .unwrap();
        let agent = AgentUser::named(&passwd, "agent").unwrap();
        assert_eq!(agent.home.as_str(), "/home/agent");
        assert_eq!(agent.pi_agent_dir().as_str(), "/home/agent/.pi/agent");
        assert_eq!(
            agent.command(
                "setpriv",
                vec!["bash".into(), "-lc".into(), "exec pi".into()]
            ),
            [
                "setpriv",
                "--reuid=1000",
                "--regid=100",
                "--init-groups",
                "--inh-caps=-all",
                "--ambient-caps=-all",
                "--",
                "bash",
                "-lc",
                "exec pi"
            ]
        );
        assert_eq!(
            agent.own_command("setpriv", vec!["pi-models".into(), "list".into()]),
            [
                "setpriv",
                "--inh-caps=-all",
                "--ambient-caps=-all",
                "--",
                "pi-models",
                "list"
            ]
        );
        assert!(matches!(
            AgentUser::named(&passwd, "nobody"),
            Err(AgentUserError::Unknown(..))
        ));
        let expand = |p: &str| agent.expand(&RemotePath::new(p)).map(|p| p.to_string());
        assert_eq!(expand("~").as_deref(), Some("/home/agent"));
        assert_eq!(expand("~/work/x").as_deref(), Some("/home/agent/work/x"));
        assert_eq!(expand("/srv/repo").as_deref(), Some("/srv/repo"));
        assert_eq!(expand("~alice/x"), None);
        assert_eq!(expand("relative"), None);
    }
}
