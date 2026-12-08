//! Agents never need a manual restart (spec §6.6). A running agent keeps what its launch gave
//! it: its sandbox proxy's TLS CA (which expires), its credential routes and its profile's model
//! policy. So the runtime replaces it with a fresh one (a resumed relaunch, as `session.restart`
//! does) whenever it is *stale*:
//!
//! - **too old**: older than its launch's `max_age_ms` label (the proxy CA's lifetime less a
//!   margin; agents launched without the label get the runtime's default, for older agent
//!   daemons' launches);
//! - **credentials changed**: a provider's credentials or routes (Settings › Models) or its
//!   profile's model policy changed after it started (see `credentials`);
//! - **unreachable**: its model requests failed at the connection level (below).
//!
//! **Recycling** is silent (a debug log, no timeline item) and happens at a safe point: by the
//! reconcile loop right before a prompt, a queue item or a waking injection would start a run on
//! a stale agent, so a wake that lands past the threshold goes to a fresh agent; and, for an
//! agent that is too old or unreachable, by the tick, under idle-stop's conditions (ready, not
//! busy, nothing queued, injected or blocking, no live work, resumable). Changed credentials
//! wait for the next run: every agent would otherwise relaunch at each change.
//!
//! **Self-healing** is the safety net for causes nothing else catches. When a run fails at the
//! connection level after pi's own retries (nothing reached the provider, so retrying is safe),
//! the agent is marked unreachable, the prompt that started the run (a queue item or an
//! injection: every trigger kind, the user's own prompts included) is put back in front, and a
//! one-line notice says so; the reconcile loop then restarts the agent before re-delivering it.
//! At most one automatic restart per session in [`HEAL_INTERVAL_MS`], and only for an agent at
//! least [`HEAL_MIN_AGE_MS`] old (a quarter of its maximum age, if that is shorter: test agents
//! live seconds): otherwise (a fresh agent failing the same way) nothing is retried and the
//! summary carries one problem, `model_unreachable`, with the proxy's last warning, until a run
//! completes or the user restarts the agent.

use std::collections::BTreeMap;

use controlroom_drivers::{LineTag, MODEL_OPTION, THINKING_OPTION};
use controlroom_protocol::Seq;
use controlroom_protocol::agentd::ModelDefaults;
use controlroom_protocol::ids::{ItemId, OpId, QueueId, SessionId, UnixMillis};
use controlroom_protocol::session::{ModelUnreachable, OptionControl, RunOutcome, StartedBy};
use controlroom_protocol::timeline::{ItemBody, NoticeLevel};
use serde::{Deserialize, Serialize};

use crate::core::{Core, Task};
use crate::model::{Injection, QueueEntry, tag_key};
use crate::session::Session;

/// The spawn-spec label with the agent's maximum age in milliseconds.
pub const MAX_AGE_LABEL: &str = "max_age_ms";
/// At most one automatic restart per session in this long.
pub(crate) const HEAL_INTERVAL_MS: i64 = 30 * 60 * 1000;
/// Only an agent at least this old (or a quarter of its maximum age) is restarted automatically:
/// a younger one failing is a fresh agent failing the same way.
pub(crate) const HEAL_MIN_AGE_MS: i64 = 5 * 60 * 1000;

/// What pi (and the HTTP clients under it) report when a request never reached the provider.
const CONNECTION_ERRORS: [&str; 7] = [
    "connection error",
    "fetch failed",
    "econnrefused",
    "econnreset",
    "enotfound",
    "socket hang up",
    "network error",
];

/// Whether an error text says the request never reached the provider.
pub(crate) fn is_connection_error(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    CONNECTION_ERRORS.iter().any(|e| text.contains(e))
}

/// The maximum age a launch recorded in its labels.
pub(crate) fn max_age_label(labels: &BTreeMap<String, String>) -> Option<i64> {
    labels.get(MAX_AGE_LABEL)?.parse().ok()
}

/// A prompt the agent took, as it was delivered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "item", rename_all = "snake_case")]
pub(crate) enum Prompt {
    /// A queue item (a direct prompt, a queued one, a schedule's).
    Queue(QueueEntry),
    /// An injection (a wake, an answer, a continuation, ...).
    Injection(Injection),
}

/// A session's self-healing state, persisted (see the module docs).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Heal {
    /// The prompts the agent took since the last run settled, oldest first (at most
    /// [`PROMPTS_KEPT`]): the one that started the run is sent again if it fails.
    pub prompts: Vec<Prompt>,
    /// The tag (`model::tag_key`) of the line that started the active run.
    pub run_cause: Option<String>,
    /// When the agent was last restarted automatically.
    pub restarted_at: Option<UnixMillis>,
    /// The agent process (its `meta` seq) whose model requests don't get through: replaced
    /// before its next run.
    pub unreachable_meta: Option<Seq>,
    /// The problem the summary shows.
    pub problem: Option<ModelUnreachable>,
}

impl Heal {
    /// The agent took a prompt (it starts a run, or steers into one).
    pub(crate) fn accepted(&mut self, prompt: Prompt) {
        self.prompts.push(prompt);
        let excess = self.prompts.len().saturating_sub(PROMPTS_KEPT);
        self.prompts.drain(..excess);
    }

    /// A run started, by the line tagged `cause` (if the runtime wrote it).
    pub(crate) fn run_started(&mut self, cause: Option<&LineTag>) {
        self.run_cause = cause.map(tag_key);
    }

    /// The prompt that started the run that settles now; forgets the others.
    fn take_run_prompt(&mut self) -> Option<Prompt> {
        let prompts = std::mem::take(&mut self.prompts);
        let cause = self.run_cause.take()?;
        prompts.into_iter().find(|p| tag_key(&p.tag()) == cause)
    }
}

impl Prompt {
    fn tag(&self) -> LineTag {
        match self {
            Prompt::Queue(entry) => entry.tag(),
            Prompt::Injection(injection) => injection.tag(),
        }
    }
}

/// Prompts kept per session for [`Heal::prompts`] (a run's own and the steers into it).
const PROMPTS_KEPT: usize = 8;

/// Why an agent must be replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stale {
    /// Its proxy CA is about to expire.
    Age,
    /// Its credential routes or model policy changed after it started.
    Credentials,
    /// Its model requests don't get through.
    Unreachable,
}

impl Core {
    /// Why the session's running agent must be replaced, if it must.
    pub(crate) fn stale(&self, id: SessionId) -> Option<Stale> {
        let session = self.sessions.get(&id)?;
        let process = &session.derived.process;
        if !process.live {
            return None;
        }
        let started_at = process.started_at?;
        if process.meta_seq.is_some() && session.data.heal.unreachable_meta == process.meta_seq {
            return Some(Stale::Unreachable);
        }
        let max_age = process.max_age_ms.or(self.default_max_age_ms);
        if max_age.is_some_and(|age| self.clock.now().0 - started_at.0 >= age) {
            return Some(Stale::Age);
        }
        if self
            .credentials
            .changed_after(session.data.profile_id, started_at)
        {
            return Some(Stale::Credentials);
        }
        None
    }

    /// The tick's recycling: an agent about to outlive its proxy CA, or one whose model is
    /// unreachable, is replaced at idle-stop's safe point. (Changed credentials wait for the
    /// agent's next run: replacing every idle agent at each change would only cost launches.)
    pub(crate) fn recycle_if_due(&mut self, id: SessionId) {
        let Some(why) = self.stale(id).filter(|why| *why != Stale::Credentials) else {
            return;
        };
        let session = &self.sessions[&id];
        let safe = session.writable()
            && !session.live.stopping
            && !session.live.relaunch
            && session.view().ready
            && !session.busy()
            && session.data.queue.is_empty()
            && session.data.injections.is_empty()
            && session.pending_requests().iter().all(|r| !r.blocking)
            && session.pending_agent_requests().is_empty()
            && session.live_work() == Default::default()
            && session.resumable();
        if safe {
            self.replace(id, why);
        }
    }

    /// The reconcile loop's check before a run starts: a stale agent is replaced first, and
    /// what was due waits for the new one. Returns whether it is being replaced.
    pub(crate) fn replace_before_run(&mut self, id: SessionId) -> bool {
        let session = &self.sessions[&id];
        if session.busy()
            || !run_due(session)
            || !session.resumable()
            || !session.pending_agent_requests().is_empty()
        {
            return false;
        }
        match self.stale(id) {
            Some(why) => {
                self.replace(id, why);
                true
            }
            None => false,
        }
    }

    fn replace(&mut self, id: SessionId, why: Stale) {
        tracing::debug!("session {id}: replacing the agent ({why:?})");
        let kept = current_options(&self.sessions[&id]);
        if let Ok(session) = self.session_mut(id) {
            session.live.keep_options = Some(kept);
        }
        if let Err(e) = self.restart_agent(id, StartedBy::Resume) {
            tracing::warn!("session {id}: replacing the agent: {e}");
        }
    }

    /// Reacts to a settled run (inside its record's reactions): ends the problem after a
    /// completed run; after a connection-level failure, heals or shows the problem. Returns
    /// whether the agent is being healed (the run's failure is then not the session's).
    pub(crate) fn heal_after_run(
        &mut self,
        id: SessionId,
        seq: Seq,
        at: UnixMillis,
        outcome: RunOutcome,
        error: Option<&str>,
    ) -> bool {
        let Some(session) = self.sessions.get_mut(&id) else {
            return false;
        };
        let prompt = session.data.heal.take_run_prompt();
        let error = match (outcome, error) {
            (RunOutcome::Completed, _) => {
                session.data.heal.problem = None;
                return false;
            }
            (RunOutcome::Failed, Some(error)) if is_connection_error(error) => error.to_owned(),
            _ => return false,
        };
        let process = &session.derived.process;
        let min_age = process
            .max_age_ms
            .or(self.default_max_age_ms)
            .map_or(HEAL_MIN_AGE_MS, |max| HEAL_MIN_AGE_MS.min(max / 4));
        let old_enough = process
            .started_at
            .is_some_and(|start| at.0 - start.0 >= min_age);
        let recent = session
            .data
            .heal
            .restarted_at
            .is_some_and(|last| at.0 - last.0 < HEAL_INTERVAL_MS);
        let meta = process.meta_seq;
        if !old_enough || recent || !session.resumable() || session.data.closed() {
            session.data.heal.problem = Some(ModelUnreachable {
                error,
                proxy_log: None,
                at,
            });
            self.task(Task::ProxyLog(id, None));
            return false;
        }
        tracing::info!("session {id}: the model was unreachable; restarting the agent");
        let data = &mut session.data;
        data.heal.restarted_at = Some(at);
        data.heal.unreachable_meta = meta;
        data.heal.problem = None;
        data.last_outcome = None;
        data.last_error = None;
        let resent = prompt.is_some();
        match prompt {
            Some(Prompt::Queue(entry)) => {
                let front = data.front();
                data.queue.insert(front, redelivery(entry));
            }
            Some(Prompt::Injection(injection)) => {
                let front = data.injections.iter().position(|i| i.delivery.is_none());
                let front = front.unwrap_or(data.injections.len());
                data.injections.insert(front, reinjection(injection));
            }
            None => {}
        }
        let item = ItemId::new(format!("heal-{}", at.0));
        let detail = detail(&error, resent, None);
        if let Err(e) = self.put_item_at(id, item.clone(), notice(detail), seq, at) {
            tracing::warn!("session {id}: the restart notice: {e}");
        }
        self.task(Task::ProxyLog(id, Some((item, error, resent))));
        true
    }

    /// The proxy's last warning, read after a connection failure: it goes into the open
    /// problem and the restart notice's detail.
    pub(crate) fn proxy_log_read(
        &mut self,
        id: SessionId,
        notice_item: Option<(ItemId, String, bool)>,
        line: Option<String>,
    ) -> Result<(), controlroom_protocol::RpcError> {
        let Some(line) = line else {
            return Ok(());
        };
        if !self.sessions.contains_key(&id) {
            return Ok(());
        }
        if let Some(problem) = &mut self.session_mut(id)?.data.heal.problem {
            problem.proxy_log = Some(line.clone());
        }
        if let Some((item, error, resent)) = notice_item {
            self.put_item(id, item, notice(detail(&error, resent, Some(&line))))?;
        }
        Ok(())
    }

    /// `session.restart`: the user takes over, so the problem ends.
    pub(crate) fn heal_reset(
        &mut self,
        id: SessionId,
    ) -> Result<(), controlroom_protocol::RpcError> {
        self.session_mut(id)?.data.heal.problem = None;
        Ok(())
    }
}

/// The agent's model and thinking level now, as launch defaults.
fn current_options(session: &Session) -> ModelDefaults {
    let value = |id: &str| {
        session
            .view()
            .options
            .iter()
            .find(|o| o.id == id)
            .and_then(|o| match &o.control {
                OptionControl::Select { value, .. } => Some(value.clone()),
                _ => None,
            })
    };
    let model = value(MODEL_OPTION);
    let (provider, model) = match model.as_deref().and_then(|m| m.split_once('/')) {
        Some((provider, model)) => (Some(provider.to_owned()), Some(model.to_owned())),
        None => (None, None),
    };
    ModelDefaults {
        provider,
        model,
        thinking: value(THINKING_OPTION),
    }
}

/// Whether something waits that would start a run now: the queue's head (when it may go) or a
/// waking injection.
fn run_due(session: &Session) -> bool {
    let data = &session.data;
    let queue = data
        .waiting()
        .next()
        .is_some_and(|(_, head)| head.send_now || (data.auto_send && !data.queue_paused));
    let steer = session.view().capabilities.steer;
    let inject = data
        .injections
        .iter()
        .any(|i| i.delivery.is_none() && (i.wake || i.no_steer || !steer));
    queue || inject
}

/// A queue item sent again: first, past a paused queue, under new tags.
fn redelivery(entry: QueueEntry) -> QueueEntry {
    QueueEntry {
        id: QueueId::generate(),
        op_id: OpId::generate(),
        send_now: true,
        interrupt: false,
        no_steer: false,
        delivery: None,
        ..entry
    }
}

/// An injection sent again, under a new tag.
fn reinjection(injection: Injection) -> Injection {
    Injection {
        id: ulid::Ulid::generate().to_string(),
        attempts: 0,
        no_steer: false,
        delivery: None,
        ..injection
    }
}

fn notice(detail: String) -> ItemBody {
    ItemBody::Notice {
        level: NoticeLevel::Info,
        text: "Agent restarted: the model was unreachable".into(),
        pinned: false,
        dismissed: None,
        detail: Some(detail),
    }
}

fn detail(error: &str, resent: bool, proxy_log: Option<&str>) -> String {
    let mut detail = format!("The run failed after the agent's own retries: {error}");
    if resent {
        detail.push_str("\nIts prompt is sent again to the restarted agent.");
    }
    if let Some(line) = proxy_log {
        detail.push_str("\nSandbox proxy: ");
        detail.push_str(line);
    }
    detail
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_errors_are_told_apart_from_provider_errors() {
        assert!(is_connection_error("Connection error."));
        assert!(is_connection_error("TypeError: fetch failed"));
        assert!(is_connection_error("connect ECONNREFUSED 127.0.0.1:443"));
        assert!(!is_connection_error("401 invalid x-api-key"));
        assert!(!is_connection_error("503 service unavailable"));
    }

    #[test]
    fn the_max_age_label_is_read_when_valid() {
        let labels = |v: &str| BTreeMap::from([(MAX_AGE_LABEL.to_owned(), v.to_owned())]);
        assert_eq!(max_age_label(&labels("60000")), Some(60_000));
        assert_eq!(max_age_label(&labels("soon")), None);
        assert_eq!(max_age_label(&BTreeMap::new()), None);
    }
}
