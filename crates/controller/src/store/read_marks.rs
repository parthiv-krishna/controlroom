//! Each user's read cursor per session (`session.mark_read`, `session.mark_unread`). Read marks
//! are the user's own, so they stay with the controller and never reach the agent: an agent's
//! members each read its sessions themselves. A mark goes with its session's row
//! (`session_agents`).

use controlroom_protocol::Seq;
use controlroom_protocol::ids::SessionId;

use super::{OwnerId, Store, StoreResult, parsed_col};

/// Owner-scoped read marks.
pub struct ReadMarks<'a> {
    store: &'a Store,
    owner: &'a OwnerId,
}

impl<'a> ReadMarks<'a> {
    pub(super) fn new(store: &'a Store, owner: &'a OwnerId) -> Self {
        Self { store, owner }
    }

    /// Sets the read cursor of `session` (which a row of `session_agents` names).
    pub fn set(&self, session: SessionId, read_seq: Seq) -> StoreResult<()> {
        self.store.lock().execute(
            "INSERT INTO read_marks (owner_id, session_id, read_seq) VALUES (?1, ?2, ?3)
             ON CONFLICT (owner_id, session_id) DO UPDATE SET read_seq = excluded.read_seq",
            (
                self.owner.as_str(),
                session.to_string(),
                i64::try_from(read_seq.0).unwrap_or(i64::MAX),
            ),
        )?;
        Ok(())
    }

    /// Every read cursor of the owner.
    pub fn list(&self) -> StoreResult<Vec<(SessionId, Seq)>> {
        let conn = self.store.lock();
        let mut stmt =
            conn.prepare("SELECT session_id, read_seq FROM read_marks WHERE owner_id = ?1")?;
        let rows = stmt
            .query_map([self.owner.as_str()], |r| {
                Ok((
                    parsed_col::<SessionId>(r, 0)?,
                    Seq(u64::try_from(r.get::<_, i64>(1)?).unwrap_or_default()),
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}
