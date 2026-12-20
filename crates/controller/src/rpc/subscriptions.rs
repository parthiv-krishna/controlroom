//! UI session subscriptions over the shared agent daemon subscriptions of the hub's fanouts:
//! subscribing (on the daemon of the session's agent), resubscribing after an agent reconnects,
//! and ending them.

use std::sync::{Arc, Mutex};

use crate::agentd::client::{CallOptions, DaemonClient};
use controlroom_protocol::agentd::methods::SessionSubscribe;
use controlroom_protocol::agentd::{
    SessionSubscribeParams, SessionSubscribeResult, UnsubscribeParams,
};
use controlroom_protocol::error::Resource;
use controlroom_protocol::ids::{AgentId, SubscriptionId};
use controlroom_protocol::{Ack, RpcError, RpcOutcome, Seq};

use super::{Conn, Reply, reply};
use crate::errors::not_found;
use crate::fleet::unknown_session;
use crate::hub::{Hub, JoinPlan, TimelineKey, client_gone};
use crate::rpc::passthrough::agentd_error;

/// Opens (or replaces) the daemon subscription of a fanout. The response hook records it
/// before any of its events are routed. Returns the head and detail.
async fn open(
    hub: &Arc<Hub>,
    daemon: &DaemonClient,
    key: TimelineKey,
    since: Seq,
    raw_since: Option<Seq>,
) -> Result<SessionSubscribeResult, RpcError> {
    // The subscription the hook displaced (or orphaned), to end once the call returns.
    let ended: Arc<Mutex<Option<SubscriptionId>>> = Arc::default();
    let (hook_hub, hook_ended, hook_key) = (hub.clone(), ended.clone(), key.clone());
    let options = CallOptions {
        on_response: Some(Box::new(move |response| {
            let RpcOutcome::Result(value) = &response.outcome else {
                return;
            };
            let Ok(r) = serde_json::from_value::<SessionSubscribeResult>(value.clone()) else {
                return;
            };
            let mut st = hook_hub.lock();
            let displaced = match st.timelines.get_mut(&hook_key) {
                Some(fanout) => fanout.subscribed(r.subscription_id, r.head_seq, r.detail),
                // Every subscriber left meanwhile.
                None => Some(r.subscription_id),
            };
            *hook_ended.lock().unwrap_or_else(|p| p.into_inner()) = displaced;
        })),
        ..CallOptions::default()
    };
    let params = SessionSubscribeParams {
        id: key.session_id,
        since_seq: since,
        raw_since,
        timeline: key.timeline,
    };
    let result = daemon
        .call_with::<SessionSubscribe>(&params, options)
        .await
        .map_err(|e| agentd_error(&key.agent, e))?;
    if let Some(old) = ended.lock().unwrap_or_else(|p| p.into_inner()).take() {
        hub.unsubscribe(&key.agent, old);
    }
    Ok(result)
}

/// `session.subscribe`: joins the session's shared subscription, or (re)opens it from the
/// lowest position any subscriber needs. A sleeping agent is woken first. The new subscription stays pending (its events are
/// buffered) until the response is queued.
pub(super) async fn subscribe(
    conn: &Arc<Conn>,
    p: SessionSubscribeParams,
) -> Result<Reply, RpcError> {
    let hub = &conn.hub;
    // Its transcript is in the agent's VM: a sleeping agent wakes. Waited for before the
    // agent's subscription turn, which its reconnect takes too.
    let (agent, _) = hub.session_ready(p.id).await?;
    let lock = hub.fleet.subscription_lock(&agent);
    let _guard = lock.lock().await;
    let daemon = hub.fleet.agent_client(&agent)?;
    let ui_sub = SubscriptionId::generate();
    let key = TimelineKey {
        agent,
        session_id: p.id,
        raw_owner: p.raw_since.map(|_| ui_sub),
        timeline: p.timeline,
    };
    let (plan, joined) = {
        let mut st = hub.lock();
        // A client that closed meanwhile must not leave a subscription behind, nor a user who
        // lost the agent meanwhile (losing it drops the hub's fanouts on it under this lock).
        if !st.clients.contains_key(&conn.client) {
            return Err(client_gone());
        }
        if !st.usable.contains(&key.agent) {
            return Err(unknown_session(p.id));
        }
        let fanout = st.timelines.entry(key.clone()).or_default();
        let plan = fanout.add(ui_sub, conn.client, p.since_seq, p.raw_since, key.timeline);
        (plan, fanout.snapshot())
    };
    let (head_seq, detail) = match plan {
        JoinPlan::Join => (joined.0, joined.1),
        JoinPlan::Subscribe { since, raw_since } => {
            match open(hub, &daemon, key.clone(), since, raw_since).await {
                Ok(r) => (r.head_seq, Some(r.detail)),
                Err(e) => {
                    let mut st = hub.lock();
                    if let Some(fanout) = st.timelines.get_mut(&key)
                        && fanout.remove(&ui_sub)
                        && fanout.daemon_sub().is_none()
                    {
                        st.timelines.remove(&key);
                    }
                    return Err(e);
                }
            }
        }
    };
    // Lost while the agent was asked: its fanouts went with it, and so does the answer.
    if !hub.may_use(&key.agent) {
        return Err(unknown_session(p.id));
    }
    let detail = detail.ok_or_else(|| crate::errors::internal("no session detail yet"))?;
    let mut reply = reply(SessionSubscribeResult {
        subscription_id: ui_sub,
        head_seq,
        detail,
    })?;
    let hub = hub.clone();
    reply.after = Some(Box::new(move || {
        let mut st = hub.lock();
        let deliveries = st
            .timelines
            .get_mut(&key)
            .map(|f| f.activate(&ui_sub))
            .unwrap_or_default();
        st.send_timeline(&key, deliveries);
    }));
    Ok(reply)
}

/// `unsubscribe`: ends a state or session subscription of this connection; a session's agent
/// daemon subscription ends with its last subscriber.
pub(super) async fn unsubscribe(conn: &Conn, p: UnsubscribeParams) -> Result<Ack, RpcError> {
    let hub = &conn.hub;
    let sub = p.subscription_id;
    let found = {
        let mut st = hub.lock();
        let state = st
            .clients
            .get_mut(&conn.client)
            .and_then(|c| c.state_subs.remove(&sub));
        if state.is_some() {
            return Ok(Ack {});
        }
        st.timelines
            .iter()
            .find(|(_, f)| f.has_subscriber(&sub, conn.client))
            .map(|(key, _)| key.clone())
    };
    let Some(key) = found else {
        return Err(not_found(Resource::Subscription, sub));
    };
    let lock = hub.fleet.subscription_lock(&key.agent);
    let _guard = lock.lock().await;
    let ended = {
        let mut st = hub.lock();
        let emptied = st.timelines.get_mut(&key).is_some_and(|f| f.remove(&sub));
        if emptied {
            st.timelines.remove(&key).and_then(|f| f.daemon_sub())
        } else {
            None
        }
    };
    if let Some(daemon_sub) = ended {
        hub.unsubscribe(&key.agent, daemon_sub);
    }
    Ok(Ack {})
}

/// After `agent`'s daemon reconnected: resumes every subscription of `hub` to the agent's
/// sessions from the lowest seq its subscribers have, so they get exactly what they missed.
pub(crate) async fn resubscribe(hub: &Arc<Hub>, agent: &AgentId, daemon: &DaemonClient) {
    let lock = hub.fleet.subscription_lock(agent);
    let _guard = lock.lock().await;
    let wanted: Vec<_> = {
        let st = hub.lock();
        st.timelines
            .iter()
            .filter(|(k, f)| k.agent == *agent && f.daemon_sub().is_none())
            .filter_map(|(k, f)| Some((k.clone(), f.resume_plan()?)))
            .collect()
    };
    for (key, plan) in wanted {
        let JoinPlan::Subscribe { since, raw_since } = plan else {
            continue;
        };
        let session = key.session_id;
        if let Err(e) = open(hub, daemon, key, since, raw_since).await {
            tracing::warn!(%agent, %session, error = %e.message, "resubscribing a session");
        }
    }
}
