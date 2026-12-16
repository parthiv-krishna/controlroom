//! What one agent may cost the controller (spec §3.1: the guest is untrusted). Everything an
//! agent's daemon sends is a tenant's input, so:
//!
//! - **sizes**: the strings and collections of a session summary that reach the UI and push are
//!   cut to fixed bounds ([`bound_summary`]); an agent has at most
//!   [`crate::Tuning::max_sessions_per_agent`] sessions;
//! - **rates**: each agent's sessions feed and Web Push go through a token bucket of their own
//!   ([`Bucket`], [`crate::Tuning::feed_rate`], [`crate::Tuning::push_rate`]), so one agent can't
//!   flood the phone or keep the hub busy, and the others stay unaffected.

use std::time::Duration;

use controlroom_protocol::session::{
    OpenNotice, OptionControl, Request, RequestBody, SessionSummary,
};
use tokio::time::Instant;

/// Names, titles and labels.
const SHORT: usize = 200;
/// Errors, details, notice and question texts.
const LONG: usize = 4000;
/// Each side of a request's diff.
const DIFF: usize = 64 * 1024;
/// Pending requests in a summary.
const REQUESTS: usize = 20;
/// Open notices in a summary.
const NOTICES: usize = 20;
/// Session options (model, thinking level, ...).
const OPTIONS: usize = 16;
/// Choices of one session option (a model picker lists every model).
const CHOICES: usize = 500;
/// A request's answer options, questions, and a question's choices.
const ITEMS: usize = 16;

/// Cuts `s` to at most `max` characters; returns whether it did.
fn cut(s: &mut String, max: usize) -> bool {
    match s.char_indices().nth(max) {
        Some((end, _)) => {
            s.truncate(end);
            true
        }
        None => false,
    }
}

fn cut_opt(s: &mut Option<String>, max: usize) -> bool {
    s.as_mut().is_some_and(|s| cut(s, max))
}

fn cap<T>(list: &mut Vec<T>, max: usize) -> bool {
    let over = list.len() > max;
    list.truncate(max);
    over
}

fn bound_request(r: &mut Request) -> bool {
    let mut cut_any = cut(&mut r.title, SHORT) | cut_opt(&mut r.detail, LONG);
    match &mut r.body {
        Some(RequestBody::Diff { old, new, .. }) => cut_any |= cut(old, DIFF) | cut(new, DIFF),
        Some(RequestBody::Contact { reason, .. }) => cut_any |= cut_opt(reason, LONG),
        Some(RequestBody::Unknown) | None => {}
    }
    cut_any |= cap(&mut r.options, ITEMS) | cap(&mut r.questions, ITEMS);
    for option in &mut r.options {
        cut_any |= cut(&mut option.label, SHORT);
    }
    for question in &mut r.questions {
        cut_any |= cut(&mut question.text, LONG) | cap(&mut question.options, ITEMS);
        for option in &mut question.options {
            cut_any |= cut(&mut option.label, SHORT) | cut_opt(&mut option.description, LONG);
        }
    }
    cut_any
}

fn bound_notice(n: &mut OpenNotice) -> bool {
    cut(&mut n.text, LONG)
}

/// Cuts a summary from an agent to the bounds above; returns whether anything was cut.
pub(crate) fn bound_summary(s: &mut SessionSummary) -> bool {
    let mut cut_any = cut_opt(&mut s.name, SHORT)
        | cut_opt(&mut s.title, SHORT)
        | cut(&mut s.preview, SHORT)
        | cut_opt(&mut s.last_error, LONG)
        | cap(&mut s.requests, REQUESTS)
        | cap(&mut s.notices, NOTICES)
        | cap(&mut s.options, OPTIONS);
    for request in &mut s.requests {
        cut_any |= bound_request(request);
    }
    for notice in &mut s.notices {
        cut_any |= bound_notice(notice);
    }
    for option in &mut s.options {
        cut_any |= cut(&mut option.id, SHORT) | cut(&mut option.label, SHORT);
        if let OptionControl::Select { value, choices } = &mut option.control {
            cut_any |= cut(value, SHORT) | cap(choices, CHOICES);
            for choice in choices {
                cut_any |= cut(&mut choice.value, SHORT) | cut(&mut choice.label, SHORT);
            }
        }
    }
    if let Some(problem) = &mut s.model_unreachable {
        cut_any |= cut(&mut problem.error, LONG);
    }
    if let Some(problem) = &mut s.credential_problem {
        cut_any |= cut(&mut problem.provider, SHORT)
            | cut(&mut problem.label, SHORT)
            | cut(&mut problem.reason, LONG);
    }
    cut_any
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
    use controlroom_protocol::ids::ItemId;
    use controlroom_protocol::timeline::NoticeLevel;

    use super::*;
    use crate::attention::tests::summary;

    #[test]
    fn a_summary_is_cut_to_the_bounds() {
        let mut s = summary();
        assert!(!bound_summary(&mut s), "a normal summary is left alone");
        s.title = Some("é".repeat(10_000));
        s.preview = "x".repeat(10_000);
        s.notices = (0..1000)
            .map(|i| OpenNotice {
                item_id: ItemId::new(format!("n{i}")),
                level: NoticeLevel::Warning,
                text: "y".repeat(100_000),
                created_at: UnixMillis(0),
                origin_child: None,
            })
            .collect();
        assert!(bound_summary(&mut s));
        assert_eq!(s.title.as_deref().map(|t| t.chars().count()), Some(SHORT));
        assert_eq!(s.preview.len(), SHORT);
        assert_eq!(s.notices.len(), NOTICES);
        assert!(s.notices.iter().all(|n| n.text.len() == LONG));
        assert!(!bound_summary(&mut s), "bounded summaries stay as they are");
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
