//! Requests the daemon raises for a session itself, outside the agent's transcript: the agent's
//! own questions (`ask_user`, see `questions`).
//!
//! A raised request is persisted with the session, shown like any other request (summary
//! `requests[]`, attention, a timeline `request` item) and answered with `request.respond`. The
//! first resolution wins: an answer or a withdrawal (the agent withdrew it, or the session
//! closed). A question's answer is injected into the agent's next turn.
//!
//! Timeline placement: see `items`.

use controlroom_protocol::RpcError;
use controlroom_protocol::ids::{ItemId, SessionId};
use controlroom_protocol::session::{Request, RequestState};
use controlroom_protocol::timeline::ItemBody;

use crate::core::Core;
use crate::model::Raised;

impl Core {
    /// Stores a raised request's new state and updates its timeline item. `request` must be
    /// resolved (no longer pending).
    pub(crate) fn settle_raised(
        &mut self,
        id: SessionId,
        request: Request,
    ) -> Result<(), RpcError> {
        let session = self.session_mut(id)?;
        let Some(raised) = session.data.raised.get_mut(&request.id) else {
            return Ok(());
        };
        raised.request = request;
        let raised = raised.clone();
        self.publish_raised(id, &raised)
    }

    /// Ends the session's pending raised requests with `state`: `withdrawn` when closing the
    /// session made them moot.
    pub(crate) fn end_pending_raised(
        &mut self,
        id: SessionId,
        state: RequestState,
    ) -> Result<(), RpcError> {
        let pending: Vec<Request> = self.session(id)?.pending_raised().cloned().collect();
        for mut request in pending {
            request.state = state;
            self.settle_raised(id, request)?;
        }
        Ok(())
    }

    /// Writes the raised request's timeline item and sends it to the session's subscribers.
    pub(crate) fn publish_raised(
        &mut self,
        id: SessionId,
        raised: &Raised,
    ) -> Result<(), RpcError> {
        self.put_item_at(
            id,
            ItemId::new(raised.request.id.as_str()),
            ItemBody::Request {
                request: raised.request.clone(),
            },
            raised.seq,
            raised.request.created_at,
        )
    }
}
