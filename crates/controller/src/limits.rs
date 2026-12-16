//! What one agent may cost the controller (spec §3.1: the guest is untrusted). Everything an
//! agent's daemon sends is a tenant's input, so:
//!
//! - **sizes**: a session summary is cut to fixed bounds before the controller keeps it
//!   ([`BoundedSummary`]): every string it carries, its collections, and its serialized size;
//!   an agent has at most [`crate::Tuning::max_sessions_per_agent`] sessions; the agent's catalog
//!   of models ([`bound_catalog`]), its terminals ([`bound_terminals`]) and its daemon's version
//!   ([`VERSION`]) are bounded too;
//! - **rates**: each agent's sessions feed and Web Push go through a token bucket of their own
//!   ([`Bucket`], [`crate::Tuning::feed_rate`], [`crate::Tuning::push_rate`]), so one agent can't
//!   flood the phone or keep the hub busy, and the others stay unaffected.

use std::time::Duration;

use controlroom_protocol::agentd::{ModelsCatalog, TERMINAL_NAME_MAX, Terminal};
use controlroom_protocol::session::{
    OpenNotice, OptionControl, Request, RequestBody, Response, SessionOption, SessionSummary,
};
use serde::Serialize;
use tokio::time::Instant;

/// Ids (of requests, their options, questions and answers, notices, session options and
/// models), in bytes. An entry with a longer id is dropped: a cut id would no longer name the
/// guest's.
const ID: usize = 128;
/// Names, titles, labels and option values.
const SHORT: usize = 200;
/// Errors, details, paths, notice and question texts.
const LONG: usize = 4000;
/// Each side of a request's diff.
const DIFF: usize = 8 * 1024;
/// Pending requests in a summary.
const REQUESTS: usize = 20;
/// Open notices in a summary.
const NOTICES: usize = 20;
/// Session options (model, thinking level, ...).
const OPTIONS: usize = 16;
/// Choices of one session option (a model picker lists every model).
const CHOICES: usize = 500;
/// A request's answer options, questions, a question's choices, and an answer's parts.
const ITEMS: usize = 16;
/// A summary, serialized: beyond it requests, then notices, then options are dropped from the
/// end; a summary still larger is refused.
pub(crate) const SUMMARY_BYTES: usize = 64 * 1024;
/// An agent daemon's version, as its `hello` names it.
pub(crate) const VERSION: usize = 64;
/// Models in an agent's catalog, and in Settings › Models merged over the agents.
pub(crate) const MODELS: usize = 500;
/// Terminals in an agent's list.
pub(crate) const TERMINALS: usize = 64;

/// Cuts `s` to at most `max` characters.
pub(crate) fn cut(s: &mut String, max: usize) {
    if let Some((end, _)) = s.char_indices().nth(max) {
        s.truncate(end);
    }
}

fn cut_opt(s: &mut Option<String>, max: usize) {
    if let Some(s) = s {
        cut(s, max);
    }
}

fn id_ok(id: &str) -> bool {
    id.len() <= ID
}

/// Bounds a request; `false` if it must be dropped (an id is too long).
fn bound_request(r: &mut Request) -> bool {
    r.options.truncate(ITEMS);
    r.questions.truncate(ITEMS);
    let ids_ok = id_ok(r.id.as_str())
        && r.options.iter().all(|o| id_ok(&o.id))
        && r.questions.iter().all(|q| id_ok(&q.id));
    if !ids_ok {
        return false;
    }
    cut(&mut r.title, SHORT);
    cut_opt(&mut r.detail, LONG);
    match &mut r.body {
        Some(RequestBody::Diff { path, old, new }) => {
            cut(&mut path.0, LONG);
            cut(old, DIFF);
            cut(new, DIFF);
        }
        Some(RequestBody::Contact { peer, reason }) => {
            cut(&mut peer.name, SHORT);
            cut_opt(reason, LONG);
        }
        Some(RequestBody::Unknown) | None => {}
    }
    for option in &mut r.options {
        cut(&mut option.label, SHORT);
    }
    for question in &mut r.questions {
        cut(&mut question.text, LONG);
        question.options.truncate(ITEMS);
        for option in &mut question.options {
            cut(&mut option.label, SHORT);
            cut_opt(&mut option.description, LONG);
        }
    }
    let Some(answer) = &mut r.answer else {
        return true;
    };
    cut(&mut answer.label, SHORT);
    if let Some(by) = &mut answer.by {
        if !id_ok(by.device_id.as_str()) {
            return false;
        }
        cut(&mut by.label, SHORT);
    }
    match &mut answer.response {
        Response::Choice { option_id, reason } => {
            cut_opt(reason, LONG);
            id_ok(option_id)
        }
        Response::Answers { answers } => {
            answers.truncate(ITEMS);
            for answer in answers.iter_mut() {
                answer.selected.truncate(ITEMS);
                for selected in &mut answer.selected {
                    cut(selected, SHORT);
                }
                cut_opt(&mut answer.text, LONG);
            }
            answers.iter().all(|a| id_ok(&a.question_id))
        }
        Response::Dismiss | Response::Unknown => true,
    }
}

/// Bounds a notice; `false` if it must be dropped.
fn bound_notice(n: &mut OpenNotice) -> bool {
    cut(&mut n.text, LONG);
    id_ok(n.item_id.as_str())
}

/// Bounds a session option; `false` if it must be dropped.
fn bound_option(o: &mut SessionOption) -> bool {
    cut(&mut o.label, SHORT);
    match &mut o.control {
        OptionControl::Select { value, choices } => {
            cut(value, SHORT);
            choices.truncate(CHOICES);
            for choice in choices {
                cut(&mut choice.value, SHORT);
                cut(&mut choice.label, SHORT);
            }
        }
        OptionControl::Model { value } => cut(value, SHORT),
        OptionControl::Bool { .. } | OptionControl::Unknown => {}
    }
    id_ok(&o.id)
}

/// The length of `value` serialized as JSON.
fn json_len<T: Serialize>(value: &T) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).map_or(usize::MAX, |()| count.0)
}

/// Drops entries of `list` from the end while `size` (the summary's) is over
/// [`SUMMARY_BYTES`]; returns the size left.
fn shed<T: Serialize>(list: &mut Vec<T>, mut size: usize) -> usize {
    while size > SUMMARY_BYTES
        && let Some(last) = list.pop()
    {
        size = size.saturating_sub(json_len(&last) + 1);
    }
    size
}

/// A session summary from an agent, cut to the bounds above. Everything the controller keeps,
/// shows and stores of a guest's session went through [`BoundedSummary::new`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BoundedSummary(SessionSummary);

impl BoundedSummary {
    /// Cuts `s` to the bounds; `None` if it is still over [`SUMMARY_BYTES`] without its
    /// requests, notices and options.
    pub(crate) fn new(mut s: SessionSummary) -> Option<Self> {
        cut_opt(&mut s.name, SHORT);
        cut_opt(&mut s.title, SHORT);
        cut(&mut s.preview, SHORT);
        cut_opt(&mut s.last_error, LONG);
        s.requests.truncate(REQUESTS);
        s.notices.truncate(NOTICES);
        s.options.truncate(OPTIONS);
        s.requests.retain_mut(bound_request);
        s.notices.retain_mut(bound_notice);
        s.options.retain_mut(bound_option);
        if let Some(problem) = &mut s.model_unreachable {
            cut(&mut problem.error, LONG);
        }
        if let Some(problem) = &mut s.credential_problem {
            cut(&mut problem.provider, SHORT);
            cut(&mut problem.label, SHORT);
            cut(&mut problem.reason, LONG);
        }
        let size = json_len(&s);
        if size > SUMMARY_BYTES {
            let size = shed(&mut s.requests, size);
            let size = shed(&mut s.notices, size);
            shed(&mut s.options, size);
            if json_len(&s) > SUMMARY_BYTES {
                return None;
            }
        }
        Some(Self(s))
    }

    /// The summary.
    pub(crate) fn get(&self) -> &SessionSummary {
        &self.0
    }

    /// The summary, to keep.
    pub(crate) fn into_inner(self) -> SessionSummary {
        self.0
    }
}

/// Cuts an agent's catalog to the bounds: at most [`MODELS`] models (one with a longer id is
/// dropped), short names, a long error.
pub(crate) fn bound_catalog(catalog: &mut ModelsCatalog) {
    catalog.models.truncate(MODELS);
    catalog
        .models
        .retain(|m| id_ok(&m.provider) && id_ok(&m.id));
    for model in &mut catalog.models {
        cut(&mut model.name, SHORT);
    }
    cut_opt(&mut catalog.error, LONG);
}

/// Cuts an agent's terminal list to the bounds: at most [`TERMINALS`] terminals, their names to
/// the protocol's maximum and their directories like other paths.
pub(crate) fn bound_terminals(terminals: &mut Vec<Terminal>) {
    terminals.truncate(TERMINALS);
    for terminal in terminals {
        bound_terminal(terminal);
    }
}

/// Cuts one of an agent's terminals to the bounds.
pub(crate) fn bound_terminal(terminal: &mut Terminal) {
    cut(&mut terminal.name, TERMINAL_NAME_MAX);
    cut(&mut terminal.cwd.0, LONG);
}

/// A rate: `burst` at once, refilled at `per_second`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    /// How many may go at once.
    pub burst: u32,
    /// How many more may go each second.
    pub per_second: f64,
}

/// A token bucket for one agent's traffic of one kind.
#[derive(Debug, Clone)]
pub(crate) struct Bucket {
    rate: Rate,
    tokens: f64,
    at: Instant,
}

impl Bucket {
    /// A full bucket.
    pub(crate) fn new(rate: Rate) -> Self {
        Self {
            rate,
            tokens: f64::from(rate.burst),
            at: Instant::now(),
        }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.at).as_secs_f64();
        self.tokens =
            (self.tokens + elapsed * self.rate.per_second).min(f64::from(self.rate.burst));
        self.at = now;
    }

    /// Takes up to `wanted` tokens; returns how many it got.
    pub(crate) fn take(&mut self, wanted: usize) -> usize {
        self.refill();
        let got = (self.tokens.floor().max(0.0) as usize).min(wanted);
        self.tokens -= got as f64;
        got
    }

    /// How long until the next token.
    pub(crate) fn next_in(&mut self) -> Duration {
        self.refill();
        if self.tokens >= 1.0 || self.rate.per_second <= 0.0 {
            return Duration::ZERO;
        }
        Duration::from_secs_f64((1.0 - self.tokens) / self.rate.per_second)
    }
}

#[cfg(test)]
mod tests {
    use controlroom_protocol::UnixMillis;
    use controlroom_protocol::accounts::ModelChoice;
    use controlroom_protocol::ids::{DaemonId, DeviceId, ItemId, RemotePath, RequestId, SessionId};
    use controlroom_protocol::session::{
        CredentialProblem, DeviceRef, ModelUnreachable, PeerRef, RequestAnswer,
    };
    use controlroom_protocol::timeline::NoticeLevel;

    use super::*;
    use crate::attention::tests::summary;

    fn notice(id: &str, text: &str) -> OpenNotice {
        OpenNotice {
            item_id: ItemId::new(id),
            level: NoticeLevel::Warning,
            text: text.into(),
            created_at: UnixMillis(0),
            origin_child: None,
        }
    }

    fn request(id: &str) -> Request {
        serde_json::from_value(serde_json::json!({
            "id": id, "kind": "permission", "blocking": true, "state": "pending",
            "title": "Run bash?", "detail": null, "body": null,
            "options": [{"id": "allow", "label": "Allow", "style": "allow"}],
            "questions": [], "answer": null, "origin_child": null, "created_at": 0
        }))
        .unwrap()
    }

    fn diff(id: &str, side: &str) -> Request {
        let mut r = request(id);
        r.body = Some(RequestBody::Diff {
            path: RemotePath::new(side),
            old: side.into(),
            new: side.into(),
        });
        r
    }

    #[test]
    fn a_summary_is_cut_to_the_bounds() {
        let s = summary();
        assert_eq!(
            BoundedSummary::new(s.clone()).unwrap().get(),
            &s,
            "left alone"
        );
        let mut s = summary();
        s.title = Some("é".repeat(10_000));
        s.preview = "x".repeat(10_000);
        s.notices = (0..1000).map(|i| notice(&format!("n{i}"), "y")).collect();
        let s = BoundedSummary::new(s).unwrap().into_inner();
        assert_eq!(s.title.as_deref().map(|t| t.chars().count()), Some(SHORT));
        assert_eq!(s.preview.len(), SHORT);
        assert_eq!(s.notices.len(), NOTICES);
        assert_eq!(BoundedSummary::new(s.clone()).unwrap().get(), &s, "stays");
    }

    #[test]
    fn every_guest_string_is_cut_and_long_ids_are_refused() {
        let huge = "z".repeat(1 << 20);
        let mut contact = request("contact");
        contact.body = Some(RequestBody::Contact {
            peer: PeerRef {
                daemon_id: DaemonId::generate(),
                session_id: SessionId::generate(),
                name: huge.clone(),
            },
            reason: Some(huge.clone()),
        });
        let mut answered = request("answered");
        answered.answer = Some(RequestAnswer {
            response: Response::Choice {
                option_id: "allow".into(),
                reason: Some(huge.clone()),
            },
            label: huge.clone(),
            by: Some(DeviceRef {
                device_id: DeviceId::new("laptop"),
                label: huge.clone(),
            }),
            at: UnixMillis(0),
        });
        let mut long_option = request("long-option");
        long_option.options[0].id = huge.clone();
        let mut long_answer = answered.clone();
        long_answer.id = RequestId::new("long-answer");
        if let Some(answer) = &mut long_answer.answer {
            answer.response = Response::Choice {
                option_id: huge.clone(),
                reason: None,
            };
        }
        let mut s = summary();
        s.requests = vec![
            diff("diff", &huge),
            contact,
            answered,
            request(&huge),
            long_option,
            long_answer,
        ];
        s.notices = vec![notice(&huge, "dropped"), notice("kept", &huge)];
        let s = BoundedSummary::new(s).unwrap().into_inner();

        let ids: Vec<&str> = s.requests.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["diff", "contact", "answered"]);
        let Some(RequestBody::Diff { path, old, new }) = &s.requests[0].body else {
            panic!("a diff");
        };
        assert_eq!((path.0.len(), old.len(), new.len()), (LONG, DIFF, DIFF));
        let Some(RequestBody::Contact { peer, reason }) = &s.requests[1].body else {
            panic!("a contact");
        };
        assert_eq!(
            (peer.name.len(), reason.as_ref().map(String::len)),
            (SHORT, Some(LONG))
        );
        let answer = s.requests[2].answer.as_ref().unwrap();
        assert_eq!(answer.label.len(), SHORT);
        assert_eq!(answer.by.as_ref().map(|b| b.label.len()), Some(SHORT));
        let notices: Vec<&str> = s.notices.iter().map(|n| n.item_id.as_str()).collect();
        assert_eq!(notices, ["kept"]);
        assert_eq!(s.notices[0].text.len(), LONG);
        assert!(json_len(&s) <= SUMMARY_BYTES);
    }

    #[test]
    fn a_summary_over_its_size_sheds_requests_or_is_refused() {
        let mut s = summary();
        let side = "d".repeat(DIFF);
        s.requests = (0..REQUESTS)
            .map(|i| diff(&format!("r{i}"), &side))
            .collect();
        s.notices = (0..NOTICES)
            .map(|i| notice(&format!("n{i}"), "short"))
            .collect();
        let bounded = BoundedSummary::new(s).unwrap().into_inner();
        assert!(json_len(&bounded) <= SUMMARY_BYTES);
        assert!(bounded.requests.len() < REQUESTS && !bounded.requests.is_empty());
        assert_eq!(bounded.requests[0].id.as_str(), "r0", "the first ones stay");
        assert_eq!(bounded.notices.len(), NOTICES, "the requests were enough");

        // Control characters serialize to six bytes each: the strings alone are over the size.
        let mut s = summary();
        s.last_error = Some("\u{1}".repeat(LONG));
        s.model_unreachable = Some(ModelUnreachable {
            error: "\u{1}".repeat(LONG),
            at: UnixMillis(0),
        });
        s.credential_problem = Some(CredentialProblem {
            provider: "mock".into(),
            label: "Mock".into(),
            sign_in: false,
            reason: "\u{1}".repeat(LONG),
            at: UnixMillis(0),
        });
        assert!(BoundedSummary::new(s).is_none());
    }

    #[test]
    fn a_catalog_is_bounded() {
        let model = |id: String| ModelChoice {
            provider: "mock".into(),
            id,
            name: "n".repeat(10_000),
            reasoning: false,
        };
        let mut catalog = ModelsCatalog {
            models: (0..2 * MODELS).map(|i| model(format!("m{i}"))).collect(),
            error: Some("e".repeat(100_000)),
            usage: Default::default(),
        };
        catalog.models[0].id = "x".repeat(ID + 1);
        bound_catalog(&mut catalog);
        assert_eq!(catalog.models.len(), MODELS - 1);
        assert!(catalog.models.iter().all(|m| m.name.len() == SHORT));
        assert_eq!(catalog.error.map(|e| e.len()), Some(LONG));
    }

    #[tokio::test(start_paused = true)]
    async fn a_bucket_allows_its_burst_then_its_rate() {
        let mut b = Bucket::new(Rate {
            burst: 3,
            per_second: 2.0,
        });
        assert_eq!(b.take(10), 3);
        assert_eq!(b.take(1), 0);
        assert_eq!(b.next_in(), Duration::from_millis(500));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(b.take(10), 2);
        tokio::time::advance(Duration::from_secs(60)).await;
        assert_eq!(b.take(10), 3, "never more than the burst");
    }
}
