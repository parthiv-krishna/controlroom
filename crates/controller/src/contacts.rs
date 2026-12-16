//! A session's contact directory (architecture §10): the sessions it may reach without asking,
//! namely its parent and children, the sessions linked to a task it is linked to, and pairs the
//! user approved with a contact grant.

use std::collections::{BTreeMap, HashSet};

use controlroom_protocol::ids::{DaemonId, SessionId};
use controlroom_protocol::session::{Peer, PeerRef, PeerRelation, SessionSummary};
use controlroom_protocol::ui::{ContactGrant, Task};

/// The directory of `session`, each peer once (by its closest relation: parent, child, task,
/// contact grant). `sessions` are every session of the agent daemon `agentd`.
pub(crate) fn directory(
    sessions: &BTreeMap<SessionId, SessionSummary>,
    tasks: &[Task],
    contact_grants: &[ContactGrant],
    agentd: DaemonId,
    session: SessionId,
) -> Vec<Peer> {
    let Some(me) = sessions.get(&session) else {
        return Vec::new();
    };
    let mut candidates: Vec<(SessionId, PeerRelation, Option<String>)> = Vec::new();
    if let Some(parent) = me.parent_id {
        candidates.push((parent, PeerRelation::Parent, None));
    }
    candidates.extend(
        sessions
            .values()
            .filter(|s| s.parent_id == Some(session))
            .map(|s| (s.id, PeerRelation::Child, None)),
    );
    for task in tasks.iter().filter(|t| t.links.contains(&session)) {
        candidates.extend(
            task.links
                .iter()
                .map(|peer| (*peer, PeerRelation::Task, Some(task.title.clone()))),
        );
    }
    for contact_grant in contact_grants {
        let peer = if contact_grant.from == session {
            contact_grant.to
        } else if contact_grant.to == session {
            contact_grant.from
        } else {
            continue;
        };
        candidates.push((peer, PeerRelation::ContactGrant, None));
    }

    let mut seen = HashSet::from([session]);
    candidates
        .into_iter()
        .filter_map(|(id, relation, task)| {
            let peer = sessions.get(&id)?;
            if !seen.insert(id) {
                return None;
            }
            Some(Peer {
                peer: PeerRef {
                    daemon_id: agentd,
                    session_id: id,
                    name: peer
                        .name
                        .clone()
                        .or_else(|| peer.title.clone())
                        .unwrap_or_default(),
                },
                relation,
                task,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use controlroom_protocol::UnixMillis;
    use controlroom_protocol::ids::{ContactGrantId, TaskId};
    use controlroom_protocol::ui::{ContactScope, Priority, TaskStatus};

    use super::*;
    use crate::attention::tests::summary;

    fn task(title: &str, links: &[SessionId]) -> Task {
        Task {
            id: TaskId::generate(),
            title: title.into(),
            status: TaskStatus::Doing,
            order: 0.0,
            priority: Priority::P2,
            notes: String::new(),
            checklist: vec![],
            links: links.to_vec(),
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    fn contact_grant(from: SessionId, to: SessionId) -> ContactGrant {
        ContactGrant {
            id: ContactGrantId::generate(),
            from,
            to,
            scope: ContactScope::Pair,
            granted_at: UnixMillis(0),
            by: None,
        }
    }

    /// Every relation reaches its peer once, by the closest relation; unknown sessions are
    /// left out.
    #[test]
    fn the_directory_lists_each_related_session_once() {
        let mut sessions = BTreeMap::new();
        let mut add = |name: &str, parent: Option<SessionId>| {
            let mut s = summary();
            s.id = SessionId::generate();
            s.name = Some(name.into());
            s.parent_id = parent;
            sessions.insert(s.id, s.clone());
            s.id
        };
        let me = add("planner", None);
        let child = add("child", Some(me));
        let linked = add("linked", None);
        let granted = add("granted", None);
        add("stranger", None);
        let tasks = [task("seeds", &[me, linked, child, SessionId::generate()])];
        let contact_grants = [
            contact_grant(me, granted),
            contact_grant(linked, me),
            contact_grant(linked, granted),
        ];

        let agentd = DaemonId::generate();
        let peers = directory(&sessions, &tasks, &contact_grants, agentd, me);
        let found: Vec<_> = peers
            .iter()
            .map(|p| (p.peer.name.as_str(), p.relation, p.task.as_deref()))
            .collect();
        assert_eq!(
            found,
            [
                ("child", PeerRelation::Child, None),
                ("linked", PeerRelation::Task, Some("seeds")),
                ("granted", PeerRelation::ContactGrant, None),
            ]
        );
        assert!(peers.iter().all(|p| p.peer.daemon_id == agentd));
    }
}
