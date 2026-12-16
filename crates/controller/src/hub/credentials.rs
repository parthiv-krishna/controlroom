//! Credential problems per (agent, account) (spec R13). An account's credential is the same for
//! every session of an agent, so when one session's run fails because the egress couldn't
//! produce it, the agent's other sessions on that account will fail the same way: they show the
//! problem too, before their next run.
//!
//! **Source: the sessions.** A session's `credential_problem` is what its pi got from the
//! egress (the marked 503, spec §11.2), so it covers keys, gateways and sign-ins alike, and it
//! arrives on the agent's own link, which names the agent. (The accounts service's sign-in
//! health covers only sign-in refreshes, and the egress log would have to be tailed across
//! rotations.) A guest can only make its own sessions show a problem.
//!
//! The problem of (agent, account) is the latest one a session of the agent reported for one of
//! the accounts the agent declares (others are the session's own only, so a guest can't grow
//! the map); it ends when a session of the agent on that account completes a run.

use std::collections::HashMap;

use controlroom_protocol::ids::AgentId;
use controlroom_protocol::session::{CredentialProblem, OptionControl, RunOutcome, SessionSummary};

/// The session option holding the model, `<account>/<model>` (the drivers' `MODEL_OPTION`).
const MODEL_OPTION: &str = "model";

/// The account (pi's provider id) of the session's model.
fn account(session: &SessionSummary) -> Option<&str> {
    session
        .options
        .iter()
        .find(|o| o.id == MODEL_OPTION)
        .and_then(|o| match &o.control {
            OptionControl::Select { value, .. } => Some(
                value
                    .split_once('/')
                    .map_or(value.as_str(), |(account, _)| account),
            ),
            _ => None,
        })
}

/// The current problems, by (agent, account).
#[derive(Debug, Default)]
pub(crate) struct CredentialProblems {
    problems: HashMap<(AgentId, String), CredentialProblem>,
}

impl CredentialProblems {
    /// Learns from a session's new summary (`previous` is the last one, if any) of `agent`,
    /// which declares `accounts`. Returns the account whose problem started, changed or ended.
    pub(crate) fn observe(
        &mut self,
        agent: &AgentId,
        accounts: &[String],
        previous: Option<&SessionSummary>,
        current: &SessionSummary,
    ) -> Option<String> {
        if let Some(problem) = &current.credential_problem {
            if !accounts.contains(&problem.provider) {
                return None;
            }
            let key = (agent.clone(), problem.provider.clone());
            let newer = self
                .problems
                .get(&key)
                .is_none_or(|known| known.at < problem.at);
            if newer {
                self.problems.insert(key, problem.clone());
                return Some(problem.provider.clone());
            }
            return None;
        }
        let completed = previous.is_some_and(|p| current.last_turn_end_seq > p.last_turn_end_seq)
            && current.last_outcome == Some(RunOutcome::Completed);
        let account = account(current).filter(|_| completed)?;
        self.problems
            .remove(&(agent.clone(), account.to_owned()))
            .map(|_| account.to_owned())
    }

    /// What `session` of `agent` shows: its own problem, else its agent's on its model's
    /// account.
    pub(crate) fn shown(
        &self,
        agent: &AgentId,
        session: &SessionSummary,
    ) -> Option<CredentialProblem> {
        session.credential_problem.clone().or_else(|| {
            let account = account(session)?;
            self.problems
                .get(&(agent.clone(), account.to_owned()))
                .cloned()
        })
    }

    /// Whether `session` is on `account`.
    pub(crate) fn on_account(session: &SessionSummary, account: &str) -> bool {
        self::account(session) == Some(account)
    }

    /// Forgets an agent that is no longer declared.
    pub(crate) fn forget(&mut self, agent: &AgentId) {
        self.problems.retain(|(a, _), _| a != agent);
    }
}

#[cfg(test)]
mod tests {
    use controlroom_protocol::Seq;
    use controlroom_protocol::UnixMillis;
    use controlroom_protocol::session::{OptionChoice, SessionOption};

    use super::*;
    use crate::attention::tests::summary;

    fn on(model: &str) -> SessionSummary {
        let mut s = summary();
        s.options = vec![SessionOption {
            id: "model".into(),
            label: "Model".into(),
            control: OptionControl::Select {
                value: model.into(),
                choices: vec![OptionChoice {
                    value: model.into(),
                    label: model.into(),
                }],
            },
        }];
        s
    }

    fn problem(account: &str, at: i64) -> CredentialProblem {
        CredentialProblem {
            provider: account.into(),
            label: account.into(),
            sign_in: true,
            reason: "refresh failed".into(),
            at: UnixMillis(at),
        }
    }

    #[test]
    fn a_problem_shows_on_the_agents_sessions_on_its_account_until_a_run_completes() {
        let (alpha, beta) = (AgentId::new("agent-alpha"), AgentId::new("agent-beta"));
        let accounts = ["codex".to_owned(), "work".to_owned()];
        let mut p = CredentialProblems::default();
        let mut failing = on("codex/m1");
        failing.credential_problem = Some(problem("codex", 10));
        assert_eq!(
            p.observe(&alpha, &accounts, None, &failing).as_deref(),
            Some("codex")
        );
        assert_eq!(
            p.observe(&alpha, &accounts, None, &failing),
            None,
            "nothing new"
        );

        let other = on("codex/m2");
        let elsewhere = on("work/m1");
        assert_eq!(p.shown(&alpha, &other), Some(problem("codex", 10)));
        assert_eq!(p.shown(&alpha, &elsewhere), None, "another account");
        assert_eq!(p.shown(&beta, &other), None, "another agent");

        // A run completing on the account, on any session of the agent, ends it.
        let mut done = other.clone();
        done.last_turn_end_seq = Seq(5);
        done.last_outcome = Some(RunOutcome::Completed);
        assert_eq!(
            p.observe(&beta, &accounts, Some(&other), &done),
            None,
            "another agent's"
        );
        assert_eq!(p.shown(&alpha, &other), Some(problem("codex", 10)));
        assert_eq!(
            p.observe(&alpha, &accounts, Some(&other), &done).as_deref(),
            Some("codex")
        );
        assert_eq!(p.shown(&alpha, &other), None);
        // A first sight of a session that completed before says nothing.
        p.observe(&alpha, &accounts, None, &failing);
        assert_eq!(p.observe(&alpha, &accounts, None, &done), None);
        assert!(p.shown(&alpha, &other).is_some());
        p.forget(&alpha);
        assert_eq!(p.shown(&alpha, &other), None);
    }

    #[test]
    fn only_the_agents_declared_accounts_are_tracked() {
        let alpha = AgentId::new("agent-alpha");
        let mut p = CredentialProblems::default();
        for n in 0..100 {
            let mut failing = on(&format!("made-up-{n}/m1"));
            failing.credential_problem = Some(problem(&format!("made-up-{n}"), 10));
            assert_eq!(
                p.observe(&alpha, &["codex".to_owned()], None, &failing),
                None
            );
            assert_eq!(
                p.shown(&alpha, &failing),
                failing.credential_problem,
                "its own problem still shows"
            );
        }
        assert!(p.problems.is_empty());
    }
}
