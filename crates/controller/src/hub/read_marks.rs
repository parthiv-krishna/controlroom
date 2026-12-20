//! Each user's read marks (`session.mark_read`, `session.mark_unread`): read marks are the
//! user's own, so the controller keeps them (the store's `read_marks`) and never sends them to
//! the agent, and every member of an agent reads its sessions on their own. Every summary a hub
//! shows or puts on its bus carries the user's mark: `read_seq`, `unread`, and the `unread`
//! attention (the agent's other attention kinds rank above it and stay). Reading wakes no agent.

use controlroom_protocol::agentd::ReadCursor;
use controlroom_protocol::ids::SessionId;
use controlroom_protocol::session::{Attention, SessionSummary};
use controlroom_protocol::ui::UiSessionSummary;
use controlroom_protocol::{RpcError, Seq};

use super::{BusEvent, Hub, HubState};
use crate::errors::store_error;
use crate::fleet::unknown_session;

/// `summary` as a user whose read cursor is at `read_seq` sees it.
pub(crate) fn overlay(summary: &mut SessionSummary, read_seq: Seq) {
    summary.read_seq = read_seq;
    summary.unread = summary.last_turn_end_seq > read_seq;
    if matches!(summary.attention, None | Some(Attention::Unread)) {
        summary.attention = summary.unread.then_some(Attention::Unread);
    }
}

impl HubState {
    /// The user's read cursor of `session`.
    fn read_seq(&self, session: SessionId) -> Seq {
        self.read_marks.get(&session).copied().unwrap_or_default()
    }

    /// `summary` as the user sees it.
    pub(crate) fn overlaid(&self, mut summary: SessionSummary) -> SessionSummary {
        let read_seq = self.read_seq(summary.id);
        overlay(&mut summary, read_seq);
        summary
    }

    /// A session of the feed as the user sees it.
    pub(crate) fn overlaid_shown(&self, mut shown: UiSessionSummary) -> UiSessionSummary {
        let read_seq = self.read_seq(shown.summary.id);
        overlay(&mut shown.summary, read_seq);
        shown
    }
}

impl Hub {
    /// `session.mark_read`: the user's cursor only moves forward, and never past the session's
    /// last turn end.
    pub(crate) fn mark_read(&self, session: SessionId, seq: Seq) -> Result<ReadCursor, RpcError> {
        self.set_read_mark(session, |before, summary| {
            before.max(seq.min(summary.last_turn_end_seq))
        })
    }

    /// `session.mark_unread`: the user's cursor goes back to just before the last run's end.
    pub(crate) fn mark_unread(&self, session: SessionId) -> Result<ReadCursor, RpcError> {
        self.set_read_mark(session, |before, summary| {
            match summary.last_turn_end_seq.0 {
                0 => before,
                end => Seq(end - 1),
            }
        })
    }

    /// Moves the user's cursor of `session` (an agent's they may use, else `unknown_session`)
    /// to what `to` makes of it, and shows the session as they see it now.
    fn set_read_mark(
        &self,
        session: SessionId,
        to: impl FnOnce(Seq, &SessionSummary) -> Seq,
    ) -> Result<ReadCursor, RpcError> {
        let fleet = self.fleet.lock();
        let shown = fleet.sessions.shown_session(session);
        let mut st = self.lock();
        let Some(shown) = shown.filter(|s| st.usable.contains(&s.agent)) else {
            return Err(unknown_session(session));
        };
        let before = st.read_seq(session);
        let read_seq = to(before, &shown.summary);
        if read_seq != before {
            self.repo()
                .read_marks()
                .set(session, read_seq)
                .map_err(store_error)?;
            let previous = st.overlaid(shown.summary.clone());
            st.read_marks.insert(session, read_seq);
            let current = st.overlaid(shown.summary.clone());
            let _ = st.bus.send(BusEvent::Session {
                agent: shown.agent.clone(),
                previous: Some(Box::new(previous)),
                current: Box::new(current),
            });
            st.show_session(shown.clone());
        }
        Ok(ReadCursor {
            read_seq,
            unread: shown.summary.last_turn_end_seq > read_seq,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention::tests::summary;

    #[test]
    fn a_users_mark_decides_unread_and_only_the_unread_attention() {
        let mut s = summary();
        s.last_turn_end_seq = Seq(10);
        s.read_seq = Seq(0);
        s.unread = true;
        s.attention = Some(Attention::Unread);
        let mut read = s.clone();
        overlay(&mut read, Seq(10));
        assert_eq!(
            (read.read_seq, read.unread, read.attention),
            (Seq(10), false, None)
        );
        let mut unread = read.clone();
        overlay(&mut unread, Seq(9));
        assert_eq!(
            (unread.unread, unread.attention),
            (true, Some(Attention::Unread))
        );
        // A higher kind is the agent's and stays.
        s.attention = Some(Attention::Approval);
        overlay(&mut s, Seq(10));
        assert_eq!((s.unread, s.attention), (false, Some(Attention::Approval)));
    }
}
