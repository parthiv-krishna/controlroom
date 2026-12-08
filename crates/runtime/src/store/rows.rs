//! Sessions, agent sessions, queue, decisions, raised requests, jobs, job cursors and timeline
//! items.

use std::collections::BTreeMap;
use std::str::FromStr;

use controlroom_protocol::ids::{
    ItemId, MachineId, ProfileId, RemotePath, Rev, Seq, SessionId, UnixMillis,
};
use controlroom_protocol::session::{AgentSession, OpenNotice};
use controlroom_protocol::timeline::TimelineItem;
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{Store, json};
use super::{int, int_usize, uint};
use crate::jobs::JobRecord;
use crate::model::{AgentSessionRow, Decision, Raised, SessionData};

const SESSION_COLUMNS: &str = "id, driver, name, created_at, closed_at, parent_id,
    sandbox_level, sandbox, read_seq, last_turn_end_seq, last_outcome, last_error, queue_paused,
    auto_send, pending_start, history_note, resume_failed, applied_seq, timeline_seq,
    auto_continue, run_triggers, workspaces, shells, late_calls, outages, profile_id";

fn decode<T: DeserializeOwned>(raw: &str) -> rusqlite::Result<T> {
    serde_json::from_str(raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn decode_opt<T: DeserializeOwned>(raw: Option<String>) -> rusqlite::Result<Option<T>> {
    raw.as_deref().map(decode).transpose()
}

fn session_id(raw: &str) -> rusqlite::Result<SessionId> {
    SessionId::from_str(raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn profile_id(raw: &str) -> rusqlite::Result<ProfileId> {
    ProfileId::from_str(raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn session_row(row: &Row<'_>) -> rusqlite::Result<SessionData> {
    let millis = |i: usize| row.get::<_, Option<i64>>(i).map(|v| v.map(UnixMillis));
    let text = |i: usize| row.get::<_, String>(i);
    Ok(SessionData {
        id: session_id(&text(0)?)?,
        driver: decode(&text(1)?)?,
        name: row.get(2)?,
        created_at: UnixMillis(row.get(3)?),
        closed_at: millis(4)?,
        parent_id: row
            .get::<_, Option<String>>(5)?
            .as_deref()
            .map(session_id)
            .transpose()?,
        sandbox_level: decode_opt(row.get(6)?)?,
        sandbox: decode(&text(7)?)?,
        read_seq: Seq(uint(row.get(8)?)),
        last_turn_end_seq: Seq(uint(row.get(9)?)),
        last_outcome: decode_opt(row.get(10)?)?,
        last_error: row.get(11)?,
        queue_paused: row.get(12)?,
        auto_send: row.get(13)?,
        pending_start: decode_opt(row.get(14)?)?,
        history_note: row.get::<_, Option<String>>(15)?.map(RemotePath::new),
        resume_failed: row.get(16)?,
        applied_seq: Seq(uint(row.get(17)?)),
        timeline_seq: Seq(uint(row.get(18)?)),
        auto: decode(&text(19)?)?,
        lines: decode(&text(20)?)?,
        workspaces: decode(&text(21)?)?,
        shells: decode(&text(22)?)?,
        late: decode(&text(23)?)?,
        outages: decode(&text(24)?)?,
        profile_id: row
            .get::<_, Option<String>>(25)?
            .as_deref()
            .map(profile_id)
            .transpose()?,
        agent_sessions: Vec::new(),
        queue: Vec::new(),
        decisions: BTreeMap::new(),
        raised: BTreeMap::new(),
        notices: Vec::new(),
        todos: Vec::new(),
        injections: Vec::new(),
        jobs: BTreeMap::new(),
        heal: Default::default(),
    })
}

/// The `kv` key of a session's self-healing state (kept out of the session row, whose schema is
/// fixed until the first release).
fn heal_key(id: &str) -> String {
    format!("heal:{id}")
}

impl Store {
    /// Every session with its agent sessions, queue and decisions.
    pub(crate) fn load_sessions(&self) -> rusqlite::Result<Vec<SessionData>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SESSION_COLUMNS} FROM sessions ORDER BY id"
        ))?;
        let rows = stmt.query_map([], session_row)?;
        let mut sessions = Vec::new();
        for row in rows {
            sessions.push(self.complete(row?)?);
        }
        Ok(sessions)
    }

    /// One session, as committed.
    pub(crate) fn load_session(&self, id: SessionId) -> rusqlite::Result<Option<SessionData>> {
        let row = self
            .conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1"),
                [id.to_string()],
                session_row,
            )
            .optional()?;
        row.map(|data| self.complete(data)).transpose()
    }

    fn complete(&self, mut data: SessionData) -> rusqlite::Result<SessionData> {
        let id = data.id.to_string();
        let mut stmt = self.conn.prepare(
            "SELECT driver, native_id, native_path, started_at, ended_at, started_by
             FROM agent_sessions WHERE session_id = ?1 ORDER BY idx",
        )?;
        for row in stmt.query_map([&id], |r| {
            Ok(AgentSessionRow {
                session: AgentSession {
                    driver: decode(&r.get::<_, String>(0)?)?,
                    native_id: r.get(1)?,
                    started_at: UnixMillis(r.get(3)?),
                    ended_at: r.get::<_, Option<i64>>(4)?.map(UnixMillis),
                    started_by: decode(&r.get::<_, String>(5)?)?,
                },
                native_path: r.get(2)?,
            })
        })? {
            data.agent_sessions.push(row?);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT entry FROM queue WHERE session_id = ?1 ORDER BY position")?;
        for raw in stmt.query_map([&id], |r| r.get::<_, String>(0))? {
            data.queue.push(decode(&raw?)?);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT decision FROM decisions WHERE session_id = ?1")?;
        for raw in stmt.query_map([&id], |r| r.get::<_, String>(0))? {
            let decision: Decision = decode(&raw?)?;
            data.decisions.insert(decision.request.id.clone(), decision);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT raised FROM raised_requests WHERE session_id = ?1")?;
        for raw in stmt.query_map([&id], |r| r.get::<_, String>(0))? {
            let raised: Raised = decode(&raw?)?;
            data.raised.insert(raised.request.id.clone(), raised);
        }
        data.notices = self.open_notices(&id)?;
        data.todos = self.list(&id, "todos", "todo")?;
        crate::auto::todos_changed(&mut data);
        data.injections = self.list(&id, "injections", "injection")?;
        let mut stmt = self
            .conn
            .prepare("SELECT job FROM jobs WHERE session_id = ?1")?;
        for raw in stmt.query_map([&id], |r| r.get::<_, String>(0))? {
            let job: JobRecord = decode(&raw?)?;
            data.jobs.insert(job.id, job);
        }
        data.heal = self.kv_get(&heal_key(&id))?.unwrap_or_default();
        Ok(data)
    }

    /// Saves what changed between `before` (the committed state, if any) and `after`.
    pub(crate) fn save_session(
        &self,
        before: Option<&SessionData>,
        after: &SessionData,
    ) -> rusqlite::Result<()> {
        let id = after.id.to_string();
        let row_changed = before.is_none_or(|b| {
            let mut b = b.clone();
            b.agent_sessions.clone_from(&after.agent_sessions);
            b.queue.clone_from(&after.queue);
            b.decisions.clone_from(&after.decisions);
            b.raised.clone_from(&after.raised);
            b.notices.clone_from(&after.notices);
            b.todos.clone_from(&after.todos);
            b.injections.clone_from(&after.injections);
            b.jobs.clone_from(&after.jobs);
            b.heal.clone_from(&after.heal);
            b != *after
        });
        if row_changed {
            self.save_row(after)?;
        }
        if before.is_none_or(|b| b.agent_sessions != after.agent_sessions) {
            self.conn
                .execute("DELETE FROM agent_sessions WHERE session_id = ?1", [&id])?;
            for (idx, row) in after.agent_sessions.iter().enumerate() {
                let s = &row.session;
                self.conn.execute(
                    "INSERT INTO agent_sessions (session_id, idx, driver, native_id, native_path,
                     started_at, ended_at, started_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        id,
                        int_usize(idx),
                        json(&s.driver),
                        s.native_id,
                        row.native_path,
                        s.started_at.0,
                        s.ended_at.map(|t| t.0),
                        json(&s.started_by)
                    ],
                )?;
            }
        }
        if before.is_none_or(|b| b.queue != after.queue) {
            self.conn
                .execute("DELETE FROM queue WHERE session_id = ?1", [&id])?;
            for (position, entry) in after.queue.iter().enumerate() {
                self.conn.execute(
                    "INSERT INTO queue (id, session_id, position, entry) VALUES (?1, ?2, ?3, ?4)",
                    params![entry.id.to_string(), id, int_usize(position), json(entry)],
                )?;
            }
        }
        if before.is_none_or(|b| b.heal != after.heal) {
            if after.heal == crate::heal::Heal::default() {
                self.kv_delete(&heal_key(&id))?;
            } else {
                self.kv_set(&heal_key(&id), &after.heal)?;
            }
        }
        if before.is_none_or(|b| b.todos != after.todos) {
            self.save_list(&id, "todos", "todo", &after.todos)?;
        }
        if before.is_none_or(|b| b.injections != after.injections) {
            self.save_list(&id, "injections", "injection", &after.injections)?;
        }
        for (request_id, decision) in &after.decisions {
            if before.is_some_and(|b| b.decisions.get(request_id) == Some(decision)) {
                continue;
            }
            self.conn.execute(
                "INSERT OR REPLACE INTO decisions (session_id, request_id, decision)
                 VALUES (?1, ?2, ?3)",
                params![id, request_id.as_str(), json(decision)],
            )?;
        }
        for (request_id, raised) in &after.raised {
            if before.is_some_and(|b| b.raised.get(request_id) == Some(raised)) {
                continue;
            }
            self.conn.execute(
                "INSERT OR REPLACE INTO raised_requests (session_id, request_id, raised)
                 VALUES (?1, ?2, ?3)",
                params![id, request_id.as_str(), json(raised)],
            )?;
        }
        for (job_id, job) in &after.jobs {
            if before.is_some_and(|b| b.jobs.get(job_id) == Some(job)) {
                continue;
            }
            self.conn.execute(
                "INSERT OR REPLACE INTO jobs (session_id, job_id, job) VALUES (?1, ?2, ?3)",
                params![id, job_id.to_string(), json(job)],
            )?;
        }
        Ok(())
    }

    fn save_row(&self, d: &SessionData) -> rusqlite::Result<()> {
        self.conn.execute(
            &format!(
                "INSERT OR REPLACE INTO sessions ({SESSION_COLUMNS}) VALUES
                 (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                  ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)"
            ),
            params![
                d.id.to_string(),
                json(&d.driver),
                d.name,
                d.created_at.0,
                d.closed_at.map(|t| t.0),
                d.parent_id.map(|p| p.to_string()),
                d.sandbox_level.as_ref().map(json),
                json(&d.sandbox),
                int(d.read_seq.0),
                int(d.last_turn_end_seq.0),
                d.last_outcome.as_ref().map(json),
                d.last_error,
                d.queue_paused,
                d.auto_send,
                d.pending_start.as_ref().map(json),
                d.history_note.as_ref().map(RemotePath::as_str),
                d.resume_failed,
                int(d.applied_seq.0),
                int(d.timeline_seq.0),
                json(&d.auto),
                json(&d.lines),
                json(&d.workspaces),
                json(&d.shells),
                json(&d.late),
                json(&d.outages),
                d.profile_id.map(|p| p.to_string()),
            ],
        )?;
        Ok(())
    }

    /// A per-session list stored one JSON row per position (`table` has `session_id`,
    /// `position` and `column`).
    fn list<T: DeserializeOwned>(
        &self,
        id: &str,
        table: &str,
        column: &str,
    ) -> rusqlite::Result<Vec<T>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {column} FROM {table} WHERE session_id = ?1 ORDER BY position"
        ))?;
        let mut out = Vec::new();
        for raw in stmt.query_map([id], |r| r.get::<_, String>(0))? {
            out.push(decode(&raw?)?);
        }
        Ok(out)
    }

    /// Replaces a per-session list (see [`Store::list`]).
    fn save_list<T: Serialize>(
        &self,
        id: &str,
        table: &str,
        column: &str,
        items: &[T],
    ) -> rusqlite::Result<()> {
        self.conn
            .execute(&format!("DELETE FROM {table} WHERE session_id = ?1"), [id])?;
        for (position, item) in items.iter().enumerate() {
            self.conn.execute(
                &format!(
                    "INSERT INTO {table} (session_id, position, {column}) VALUES (?1, ?2, ?3)"
                ),
                params![id, int_usize(position), json(item)],
            )?;
        }
        Ok(())
    }

    /// Deletes a session and everything stored for it.
    pub(crate) fn delete_session(&self, id: SessionId) -> rusqlite::Result<()> {
        let id = id.to_string();
        for table in [
            "sessions",
            "agent_sessions",
            "queue",
            "decisions",
            "raised_requests",
            "jobs",
            "timeline_items",
            "todos",
            "injections",
        ] {
            let column = if table == "sessions" {
                "id"
            } else {
                "session_id"
            };
            self.conn
                .execute(&format!("DELETE FROM {table} WHERE {column} = ?1"), [&id])?;
        }
        self.kv_delete(&heal_key(&id))
    }

    // ---------------------------------------------------------------------------------------
    // Job cursors
    // ---------------------------------------------------------------------------------------

    /// The last job event revision consumed from `machine`'s log.
    pub(crate) fn cursor(&self, machine: MachineId) -> rusqlite::Result<Option<Rev>> {
        let rev: Option<i64> = self
            .conn
            .query_row(
                "SELECT rev FROM host_cursors WHERE machine_id = ?1",
                [machine.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(rev.map(|r| Rev(uint(r))))
    }

    pub(crate) fn set_cursor(&self, machine: MachineId, rev: Rev) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO host_cursors (machine_id, rev) VALUES (?1, ?2)
             ON CONFLICT (machine_id) DO UPDATE SET rev = excluded.rev",
            params![machine.to_string(), int(rev.0)],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------------------------------
    // The materialized timeline
    // ---------------------------------------------------------------------------------------

    pub(crate) fn timeline_item(
        &self,
        id: SessionId,
        item: &ItemId,
    ) -> rusqlite::Result<Option<(TimelineItem, Seq)>> {
        let row: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT item, changed_seq FROM timeline_items
                 WHERE session_id = ?1 AND item_id = ?2",
                params![id.to_string(), item.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(raw, seq)| Ok((decode::<TimelineItem>(&raw)?, Seq(uint(seq)))))
            .transpose()
    }

    pub(crate) fn put_timeline_item(
        &self,
        id: SessionId,
        item: &TimelineItem,
        changed: Seq,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO timeline_items (session_id, item_id, seq_from, changed_seq, item)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id.to_string(),
                item.id.as_str(),
                int(item.seq_from.0),
                int(changed.0),
                json(item)
            ],
        )?;
        Ok(())
    }

    /// The session's open agent notices (pinned, undismissed notice items), oldest first.
    fn open_notices(&self, id: &str) -> rusqlite::Result<Vec<OpenNotice>> {
        let mut stmt = self.conn.prepare(
            "SELECT item FROM timeline_items WHERE session_id = ?1 AND item_id LIKE 'notice-%'",
        )?;
        let mut notices = Vec::new();
        for raw in stmt.query_map([id], |r| r.get::<_, String>(0))? {
            let item: TimelineItem = decode(&raw?)?;
            if let Some(notice) = crate::notices::open(&item) {
                notices.push(notice);
            }
        }
        notices.sort_by(|a, b| (a.created_at, &a.item_id).cmp(&(b.created_at, &b.item_id)));
        Ok(notices)
    }

    /// Items changed after `since`, ordered by `seq_from`.
    pub(crate) fn timeline_since(
        &self,
        id: SessionId,
        since: Seq,
    ) -> rusqlite::Result<Vec<TimelineItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT item FROM timeline_items WHERE session_id = ?1 AND changed_seq > ?2
             ORDER BY seq_from, item_id",
        )?;
        let rows = stmt.query_map(params![id.to_string(), int(since.0)], |r| {
            r.get::<_, String>(0)
        })?;
        let mut items = Vec::new();
        for raw in rows {
            items.push(decode::<TimelineItem>(&raw?)?);
        }
        Ok(items)
    }
}
