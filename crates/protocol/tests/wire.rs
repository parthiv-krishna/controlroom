//! Wire-shape tests: golden JSON for representative messages, serde round-trips, forward
//! compatibility (unknown variants and fields, a bad result for one id), and the method tables.

use std::collections::BTreeSet;

use controlroom_protocol::accounts::*;
use controlroom_protocol::agentd::methods as dm;
use controlroom_protocol::agentd::*;
use controlroom_protocol::ids::*;
use controlroom_protocol::session::*;
use controlroom_protocol::timeline::*;
use controlroom_protocol::ui::methods as um;
use controlroom_protocol::ui::*;
use controlroom_protocol::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// Asserts `value` serializes to exactly `golden` and parses back to itself.
fn golden<T>(value: &T, golden: Value)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let json = serde_json::to_value(value).unwrap();
    assert_eq!(json, golden, "wire shape");
    let back: T = serde_json::from_value(json).unwrap();
    assert_eq!(&back, value, "round-trip");
}

const SID: &str = "01HZY3K6W8Q9X2V4N7B5C1D3E6";
const SUB: &str = "01HZY3K6W8Q9X2V4N7B5C1D3E8";
const DID: &str = "01HZY3K6W8Q9X2V4N7B5C1D3E9";
const CID: &str = "01HZY3K6W8Q9X2V4N7B5C1D3EA";

fn sid() -> SessionId {
    SID.parse().unwrap()
}

fn sub() -> SubscriptionId {
    SUB.parse().unwrap()
}

fn request() -> Request {
    Request {
        id: RequestId::new("r1"),
        kind: RequestKind::Permission,
        blocking: true,
        state: RequestState::Pending,
        title: "Edit README.md?".into(),
        detail: None,
        body: Some(RequestBody::Diff {
            path: "README.md".into(),
            old: "a".into(),
            new: "b".into(),
        }),
        options: vec![
            RequestOption {
                id: "allow".into(),
                label: "Allow once".into(),
                style: OptionStyle::Allow,
            },
            RequestOption {
                id: "deny".into(),
                label: "Deny".into(),
                style: OptionStyle::Deny,
            },
        ],
        questions: vec![],
        answer: None,
        origin_child: None,
        created_at: UnixMillis(2_000),
    }
}

fn summary() -> SessionSummary {
    SessionSummary {
        id: sid(),
        name: Some("fix flaky test".into()),
        title: None,
        created_at: UnixMillis(1_000),
        updated_at: UnixMillis(2_000),
        closed_at: None,
        parent_id: None,
        workdir: RemotePath::new("~/work/fix-flaky-test-01hzy000"),
        state: SessionState::AwaitingPermission,
        last_outcome: Some(RunOutcome::Completed),
        last_error: None,
        read_seq: Seq(10),
        last_turn_end_seq: Seq(12),
        unread: true,
        preview: "Edit README.md?".into(),
        attention: Some(Attention::Approval),
        rollup: AttentionRollup::default(),
        context: Some(ContextUsage {
            used: 41_000,
            size: Some(200_000),
            cost: Some(0.25),
        }),
        usage: SessionUsage {
            tokens: TokenUsage {
                input: 430_000,
                output: 378_000,
                cache_read: 303_000_000,
                cache_write: 54_000_000,
            },
            cost: 337.7,
            latest_cache_hit: Some(0.993),
        },
        queue: QueueStatus {
            len: 1,
            paused: false,
            auto_send: true,
            send_now_pending: false,
        },
        requests: vec![request()],
        notices: vec![OpenNotice {
            item_id: ItemId::new("notice-1"),
            level: NoticeLevel::Warning,
            text: "devbox has a **failed** unit".into(),
            created_at: UnixMillis(1_500),
            origin_child: None,
        }],
        todo: Some(TodoRollup {
            done: 2,
            total: 5,
            auto_continue: AutoContinueStatus::On,
        }),
        live_work: LiveWork {
            children: 1,
            asks: 0,
        },
        options: vec![
            SessionOption {
                id: "model".into(),
                label: "Model".into(),
                control: OptionControl::Model {
                    value: "work/m1".into(),
                },
            },
            SessionOption {
                id: "thinking".into(),
                label: "Thinking".into(),
                control: OptionControl::Select {
                    value: "medium".into(),
                    choices: vec![OptionChoice {
                        value: "medium".into(),
                        label: "Medium".into(),
                    }],
                },
            },
        ],
        agent_live: true,
        resumable: true,
        model_unreachable: None,
        credential_problem: None,
    }
}

fn summary_json() -> Value {
    json!({
        "id": SID,
        "name": "fix flaky test",
        "title": null,
        "created_at": 1000,
        "updated_at": 2000,
        "closed_at": null,
        "parent_id": null,
        "workdir": "~/work/fix-flaky-test-01hzy000",
        "state": "awaiting_permission",
        "last_outcome": "completed",
        "last_error": null,
        "read_seq": 10,
        "last_turn_end_seq": 12,
        "unread": true,
        "preview": "Edit README.md?",
        "attention": "approval",
        "rollup": {"approvals": 0, "questions": 0, "problems": 0, "unread": 0, "notices": 0},
        "context": {"used": 41000, "size": 200000, "cost": 0.25},
        "usage": {
            "tokens": {"input": 430000, "output": 378000, "cache_read": 303000000, "cache_write": 54000000},
            "cost": 337.7,
            "latest_cache_hit": 0.993
        },
        "queue": {"len": 1, "paused": false, "auto_send": true, "send_now_pending": false},
        "requests": [{
            "id": "r1",
            "kind": "permission",
            "blocking": true,
            "state": "pending",
            "title": "Edit README.md?",
            "detail": null,
            "body": {"kind": "diff", "path": "README.md", "old": "a", "new": "b"},
            "options": [
                {"id": "allow", "label": "Allow once", "style": "allow"},
                {"id": "deny", "label": "Deny", "style": "deny"}
            ],
            "questions": [],
            "answer": null,
            "origin_child": null,
            "created_at": 2000
        }],
        "notices": [{
            "item_id": "notice-1",
            "level": "warning",
            "text": "devbox has a **failed** unit",
            "created_at": 1500,
            "origin_child": null
        }],
        "todo": {"done": 2, "total": 5, "auto_continue": "on"},
        "live_work": {"children": 1, "asks": 0},
        "options": [{"id": "model", "label": "Model", "kind": "model", "value": "work/m1"}, {
            "id": "thinking",
            "label": "Thinking",
            "kind": "select",
            "value": "medium",
            "choices": [{"value": "medium", "label": "Medium"}]
        }],
        "agent_live": true,
        "resumable": true
    })
}

// ---------------------------------------------------------------------------------------------
// Golden messages
// ---------------------------------------------------------------------------------------------

#[test]
fn golden_agentd_hello_request() {
    let request = RpcRequest::new::<dm::Hello>(
        1,
        HelloParams {
            protocol_version: AGENTD_PROTOCOL_VERSION,
            client_name: "controlroom-web 0.1.0".into(),
            role: ClientRole::Controller {
                controller_id: CID.parse().unwrap(),
            },
        },
    );
    golden(
        &request,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "hello",
            "params": {
                "protocol_version": {"major": 1, "minor": 0},
                "client_name": "controlroom-web 0.1.0",
                "role": {"kind": "controller", "controller_id": CID}
            }
        }),
    );
    let debug: HelloParams = serde_json::from_value(json!({
        "protocol_version": {"major": 1, "minor": 0},
        "client_name": "controlroom-agentd ctl",
        "role": {"kind": "debug"}
    }))
    .unwrap();
    assert_eq!(debug.role, ClientRole::Debug);
}

#[test]
fn golden_controller_conflict_error() {
    let line = format!(
        r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-32019,"message":"another controller is connected","data":{{"kind":"controller_conflict","controller_id":"{CID}","connected_since":1700000000000}}}}}}"#
    );
    let Ok(Message::Response(response)) = Message::parse(&line) else {
        panic!("expected a response");
    };
    let err = response.into_typed::<dm::Hello>().unwrap_err();
    let expected = ErrorData::ControllerConflict {
        controller_id: CID.parse().unwrap(),
        connected_since: UnixMillis(1_700_000_000_000),
    };
    assert_eq!(err.code, expected.code());
    assert_eq!(err.data, Some(expected));

    // A conflict without its fields (or from a different build) still fails only this call.
    let malformed = r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32019,"message":"x","data":{"kind":"controller_conflict"}}}"#;
    let Ok(Message::Response(response)) = Message::parse(malformed) else {
        panic!("expected a response");
    };
    assert_eq!(response.id, Some(RpcId::Number(2)));
    assert_eq!(
        response.into_result().unwrap_err().data,
        Some(ErrorData::Unknown)
    );
}

#[test]
fn golden_session_events_with_timeline_ops() {
    let params = SessionEventsParams {
        subscription_id: sub(),
        id: sid(),
        head_seq: Seq(8),
        ops: vec![
            TimelineOp::Upsert {
                item: Box::new(TimelineItem {
                    id: ItemId::new("run-5"),
                    seq_from: Seq(5),
                    seq_to: Seq(5),
                    actor: Actor::Root,
                    ts: UnixMillis(3_000),
                    streaming: false,
                    body: ItemBody::Run {
                        trigger: RunTrigger::Schedule {
                            schedule_id: "01HZY3K6W8Q9X2V4N7B5C1D3EB".parse().unwrap(),
                            name: "Inbox triage".into(),
                        },
                        state: RunState::Running,
                        outcome: None,
                        error: None,
                    },
                }),
            },
            TimelineOp::AppendText {
                id: ItemId::new("msg-6"),
                text: "Looking at ".into(),
                seq_from: Seq(7),
                seq_to: Seq(8),
            },
            TimelineOp::End {
                id: ItemId::new("msg-6"),
                seq_from: Seq(8),
                seq_to: Seq(8),
            },
        ],
        raw: vec![],
        detail: None,
    };
    golden(
        &params,
        json!({
            "subscription_id": SUB,
            "id": SID,
            "head_seq": 8,
            "ops": [
                {"op": "upsert", "item": {
                    "id": "run-5", "seq_from": 5, "seq_to": 5, "actor": "root", "ts": 3000,
                    "streaming": false, "kind": "run",
                    "trigger": {"kind": "schedule", "schedule_id": "01HZY3K6W8Q9X2V4N7B5C1D3EB", "name": "Inbox triage"},
                    "state": "running", "outcome": null, "error": null
                }},
                {"op": "append_text", "id": "msg-6", "text": "Looking at ", "seq_from": 7, "seq_to": 8},
                {"op": "end", "id": "msg-6", "seq_from": 8, "seq_to": 8}
            ]
        }),
    );
}

#[test]
fn golden_ui_request_respond_pass_through() {
    let request = RpcRequest::new::<um::RequestRespond>(
        "c7",
        RequestRespondParams {
            op_id: OpId::new("op-1"),
            id: sid(),
            request_id: RequestId::new("r1"),
            response: Response::Choice {
                option_id: "deny".into(),
                reason: Some("push to a branch".into()),
            },
            then: Some(vec![ContentPart::text("push to fix/flaky instead")]),
            by: None,
        },
    );
    golden(
        &request,
        json!({
            "jsonrpc": "2.0",
            "id": "c7",
            "method": "request.respond",
            "params": {
                "op_id": "op-1",
                "id": SID,
                "request_id": "r1",
                "response": {"kind": "choice", "option_id": "deny", "reason": "push to a branch"},
                "then": [{"kind": "text", "text": "push to fix/flaky instead"}]
            }
        }),
    );
}

#[test]
fn golden_agentd_request_respond_carries_the_deciding_device() {
    let params = RequestRespondParams {
        op_id: OpId::new("op-2"),
        id: sid(),
        request_id: RequestId::new("permission-1"),
        response: Response::Choice {
            option_id: "allow-once".into(),
            reason: None,
        },
        then: None,
        by: Some(DeviceRef {
            device_id: DeviceId::new("dev-1"),
            label: "Laptop".into(),
        }),
    };
    golden(
        &params,
        json!({
            "op_id": "op-2",
            "id": SID,
            "request_id": "permission-1",
            "response": {"kind": "choice", "option_id": "allow-once"},
            "by": {"device_id": "dev-1", "label": "Laptop"}
        }),
    );
}

#[test]
fn golden_notice_dismiss_and_a_dismissed_notice() {
    let params = NoticeDismissParams {
        op_id: OpId::new("op-9"),
        id: sid(),
        item_id: ItemId::new("notice-1"),
        by: Some(DeviceRef {
            device_id: DeviceId::new("dev-1"),
            label: "Phone".into(),
        }),
    };
    golden(
        &RpcRequest::new::<um::NoticeDismiss>("c9", params),
        json!({
            "jsonrpc": "2.0",
            "id": "c9",
            "method": "notice.dismiss",
            "params": {
                "op_id": "op-9",
                "id": SID,
                "item_id": "notice-1",
                "by": {"device_id": "dev-1", "label": "Phone"}
            }
        }),
    );
    let body = ItemBody::Notice {
        level: NoticeLevel::Error,
        text: "Backups failed".into(),
        pinned: true,
        dismissed: Some(NoticeDismissal {
            by: None,
            at: UnixMillis(7),
        }),
        detail: None,
    };
    golden(
        &body,
        json!({"kind": "notice", "level": "error", "text": "Backups failed", "pinned": true,
               "dismissed": {"by": null, "at": 7}}),
    );
    // Every other notice (a driver's, an info) carries neither field.
    let plain = ItemBody::Notice {
        level: NoticeLevel::Info,
        text: "hi".into(),
        pinned: false,
        dismissed: None,
        detail: None,
    };
    golden(
        &plain,
        json!({"kind": "notice", "level": "info", "text": "hi"}),
    );
}

#[test]
fn golden_session_create_with_a_first_prompt() {
    let params = SessionCreateParams {
        op_id: OpId::new("op-3"),
        name: None,
        parent_id: None,
        workdir: None,
        prompt: Some(InitialPrompt {
            content: vec![ContentPart::text("fix the flaky test")],
            origin: PromptOrigin::User { device: None },
        }),
    };
    golden(
        &params,
        json!({
            "op_id": "op-3",
            "prompt": {
                "content": [{"kind": "text", "text": "fix the flaky test"}],
                "origin": {"kind": "user", "device": null}
            }
        }),
    );
    let queue_id: QueueId = "01HZY3K6W8Q9X2V4N7B5C1D3ED".parse().unwrap();
    let result = SessionCreateResult {
        session: summary(),
        prompt: Some(PromptResult::Queued { queue_id }),
    };
    golden(
        &result,
        json!({
            "session": summary_json(),
            "prompt": {"outcome": "queued", "queue_id": "01HZY3K6W8Q9X2V4N7B5C1D3ED"}
        }),
    );
}

#[test]
fn golden_send_now_interrupt_and_queued() {
    let params = QueueSendNowParams {
        op_id: OpId::new("op-4"),
        id: sid(),
        queue_id: "01HZY3K6W8Q9X2V4N7B5C1D3ED".parse().unwrap(),
        interrupt: true,
    };
    golden(
        &params,
        json!({
            "op_id": "op-4",
            "id": SID,
            "queue_id": "01HZY3K6W8Q9X2V4N7B5C1D3ED",
            "interrupt": true
        }),
    );
    golden(&SendNowResult::Queued, json!({"outcome": "queued"}));
}

#[test]
fn golden_detail_only_session_subscribe() {
    golden(
        &SessionSubscribeParams {
            id: sid(),
            since_seq: Seq(0),
            raw_since: None,
            timeline: false,
        },
        json!({"id": SID, "since_seq": 0, "timeline": false}),
    );
}

#[test]
fn golden_unknown_option_is_not_found() {
    let err = RpcError::new(
        ErrorData::NotFound {
            resource: Resource::Option,
            id: "model".into(),
        },
        "no option model",
    );
    assert_eq!(
        serde_json::to_value(&err).unwrap(),
        json!({"code": -32007, "message": "no option model",
               "data": {"kind": "not_found", "resource": "option", "id": "model"}})
    );
}

#[test]
fn golden_error_response() {
    let response: RpcResponse<Value> = RpcResponse::error(
        Some(RpcId::Number(9)),
        RpcError::new(
            ErrorData::InvalidState {
                state: SessionState::Closed,
            },
            "session is closed",
        ),
    );
    golden(
        &response,
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "error": {
                "code": -32014,
                "message": "session is closed",
                "data": {"kind": "invalid_state", "state": "closed"}
            }
        }),
    );
}

#[test]
fn golden_state_event() {
    let change = StateChange {
        rev: Rev(3),
        event: StateEvent::SessionRemoved { session_id: sid() },
    };
    golden(
        &change,
        json!({"rev": 3, "kind": "session_removed", "session_id": SID}),
    );
}

#[test]
fn actors_are_root_or_a_child_id() {
    assert_eq!(serde_json::to_value(Actor::Root).unwrap(), json!("root"));
    assert_eq!(
        serde_json::to_value(Actor::Child(sid())).unwrap(),
        json!(SID)
    );
    assert_eq!(
        serde_json::from_value::<Actor>(json!(SID)).unwrap(),
        Actor::Child(sid())
    );
    assert!(serde_json::from_value::<Actor>(json!("nobody")).is_err());
}

#[test]
fn optional_params_may_be_omitted() {
    let params: SessionPromptParams = serde_json::from_value(json!({
        "op_id": "op-2", "id": SID, "content": [{"kind": "text", "text": "hi"}]
    }))
    .unwrap();
    assert_eq!(params.origin, PromptOrigin::User { device: None });
    assert_eq!(params.if_busy, IfBusy::Queue);

    // P4 additions are optional params: older clients keep working.
    let create: SessionCreateParams = serde_json::from_value(json!({
        "op_id": "op-4"
    }))
    .unwrap();
    assert_eq!(create.prompt, None);
    let first: InitialPrompt =
        serde_json::from_value(json!({"content": [{"kind": "text", "text": "hi"}]})).unwrap();
    assert_eq!(first.origin, PromptOrigin::User { device: None });
    let subscribe: SessionSubscribeParams =
        serde_json::from_value(json!({"id": SID, "since_seq": 4})).unwrap();
    assert!(subscribe.timeline, "the timeline is on by default");
    let send_now: QueueSendNowParams = serde_json::from_value(json!({
        "op_id": "op-5", "id": SID, "queue_id": "01HZY3K6W8Q9X2V4N7B5C1D3ED"
    }))
    .unwrap();
    assert!(!send_now.interrupt);
    let respond: RequestRespondParams = serde_json::from_value(json!({
        "op_id": "op-6", "id": SID, "request_id": "r1", "response": {"kind": "dismiss"}
    }))
    .unwrap();
    assert_eq!(respond.by, None);
}

// ---------------------------------------------------------------------------------------------
// Forward compatibility
// ---------------------------------------------------------------------------------------------

#[test]
fn unknown_enum_values_decode_as_unknown() {
    let mut newer = summary_json();
    newer["state"] = json!("hibernating");
    newer["attention"] = json!("celebrate");
    newer["last_outcome"] = json!("context_overflow");
    newer["requests"][0]["kind"] = json!("budget_raise");
    newer["requests"][0]["body"] = json!({"kind": "terminal", "term_id": "t1"});
    newer["requests"][0]["options"][0]["style"] = json!("sparkle");
    newer["options"][0] = json!({"id": "x", "label": "X", "kind": "slider", "min": 0});
    newer["some_new_field"] = json!({"nested": true});

    let decoded: SessionSummary = serde_json::from_value(newer).unwrap();
    assert_eq!(decoded.state, SessionState::Unknown);
    assert_eq!(decoded.attention, Some(Attention::Unknown));
    assert_eq!(decoded.last_outcome, Some(RunOutcome::Unknown));
    assert_eq!(decoded.requests[0].kind, RequestKind::Unknown);
    assert_eq!(decoded.requests[0].body, Some(RequestBody::Unknown));
    assert_eq!(decoded.requests[0].options[0].style, OptionStyle::Unknown);
    assert_eq!(decoded.options[0].control, OptionControl::Unknown);
}

#[test]
fn a_summary_without_usage_decodes_with_zero_usage() {
    let mut older = summary_json();
    older.as_object_mut().unwrap().remove("usage");
    let decoded: SessionSummary = serde_json::from_value(older).unwrap();
    assert_eq!(decoded.usage, SessionUsage::default());
}

#[test]
fn unknown_timeline_kinds_and_ops_decode_as_unknown() {
    let params: SessionEventsParams = serde_json::from_value(json!({
        "subscription_id": SUB,
        "id": SID,
        "head_seq": 20,
        "ops": [
            {"op": "upsert", "item": {
                "id": "t-1", "seq_from": 19, "seq_to": 19, "actor": "root", "ts": 1,
                "streaming": false, "kind": "terminal_session", "term_id": "x"
            }},
            {"op": "upsert", "item": {
                "id": "t-2", "seq_from": 19, "seq_to": 20, "actor": "root", "ts": 1,
                "streaming": false, "kind": "run",
                "trigger": {"kind": "webhook", "url": "https://example.com"},
                "state": "paused", "outcome": null, "error": null
            }},
            {"op": "truncate", "id": "t-1", "before": 3}
        ],
        "future": [1, 2, 3]
    }))
    .unwrap();
    let TimelineOp::Upsert { item } = &params.ops[0] else {
        panic!("expected an upsert");
    };
    assert_eq!(item.body, ItemBody::Unknown);
    assert_eq!(item.id, ItemId::new("t-1"));
    let TimelineOp::Upsert { item } = &params.ops[1] else {
        panic!("expected an upsert");
    };
    assert_eq!(
        item.body,
        ItemBody::Run {
            trigger: RunTrigger::Unknown,
            state: RunState::Unknown,
            outcome: None,
            error: None,
        }
    );
    assert_eq!(params.ops[2], TimelineOp::Unknown);
}

#[test]
fn unknown_feed_events_decode_as_unknown() {
    let change: SessionsChange =
        serde_json::from_value(json!({"rev": 7, "kind": "session_teleported", "to": "mars"}))
            .unwrap();
    assert_eq!(change.event, SessionsEvent::Unknown);
    let change: StateChange =
        serde_json::from_value(json!({"rev": 7, "kind": "template_upserted", "template": {}}))
            .unwrap();
    assert_eq!(change.event, StateEvent::Unknown);
}

#[test]
fn unknown_error_kind_still_fails_only_its_call() {
    let line = r#"{"jsonrpc":"2.0","id":5,"error":{"code":-32060,"message":"over quota","data":{"kind":"quota_exceeded","limit":3}}}"#;
    let Ok(Message::Response(response)) = Message::parse(line) else {
        panic!("expected a response");
    };
    assert_eq!(response.id, Some(RpcId::Number(5)));
    let err = response.into_typed::<dm::SessionPrompt>().unwrap_err();
    assert_eq!(err.code, -32060);
    assert_eq!(err.message, "over quota");
    assert_eq!(err.data, Some(ErrorData::Unknown));
}

#[test]
fn bad_result_fails_only_its_own_id() {
    let good = r#"{"jsonrpc":"2.0","id":1,"result":{"outcome":"queued","queue_id":"01HZY3K6W8Q9X2V4N7B5C1D3ED"}}"#;
    let bad = r#"{"jsonrpc":"2.0","id":2,"result":{"outcome":"queued","queue_id":42}}"#;
    let decode = |line: &str| match Message::parse(line).unwrap() {
        Message::Response(r) => (r.id.clone(), r.into_typed::<dm::SessionPrompt>()),
        other => panic!("expected a response, got {other:?}"),
    };
    let (id, result) = decode(good);
    assert_eq!(id, Some(RpcId::Number(1)));
    assert!(matches!(result, Ok(PromptResult::Queued { .. })));
    let (id, result) = decode(bad);
    assert_eq!(id, Some(RpcId::Number(2)));
    assert_eq!(result.unwrap_err().data, Some(ErrorData::InvalidResponse));
}

#[test]
fn newer_result_variants_and_fields_still_decode() {
    let value = json!({"outcome": "deferred", "until": 99});
    assert_eq!(
        serde_json::from_value::<PromptResult>(value).unwrap(),
        PromptResult::Unknown
    );
    let hello: HelloResult = serde_json::from_value(json!({
        "daemon_version": "0.2.0",
        "protocol_version": {"major": 1, "minor": 4},
        "daemon_id": DID,
        "capabilities": ["todos", "teleport"],
        "uptime_s": 12
    }))
    .unwrap();
    assert!(
        hello
            .protocol_version
            .is_compatible_with(AGENTD_PROTOCOL_VERSION)
    );
    assert!(hello.capabilities.contains(&Capability::TODOS));
    assert!(hello.capabilities.contains(&Capability::new("teleport")));

    // A newer daemon's send-now outcome, first-prompt outcome or `not_found` resource.
    assert_eq!(
        serde_json::from_value::<SendNowResult>(json!({"outcome": "deferred"})).unwrap(),
        SendNowResult::Unknown
    );
    let created: SessionCreateResult = serde_json::from_value(json!({
        "session": summary_json(),
        "prompt": {"outcome": "scheduled", "at": 5}
    }))
    .unwrap();
    assert_eq!(created.prompt, Some(PromptResult::Unknown));
    let error: RpcError = serde_json::from_value(json!({
        "code": -32007, "message": "x",
        "data": {"kind": "not_found", "resource": "printer", "id": "t1"}
    }))
    .unwrap();
    assert_eq!(
        error.data,
        Some(ErrorData::NotFound {
            resource: Resource::Unknown,
            id: "t1".into()
        })
    );
    // Capabilities this daemon advertises are plain strings.
    assert_eq!(
        serde_json::to_value(&Capability::SUBAGENTS).unwrap(),
        json!("subagents")
    );
}

#[test]
fn unknown_notifications_and_methods_are_typed_errors() {
    let err = AgentdNotification::from_parts("session.sparkles", json!({})).unwrap_err();
    assert_eq!(err.data, Some(ErrorData::MethodNotFound));
    let err = AgentdRequest::from_parts("session.teleport", json!({})).unwrap_err();
    assert_eq!(err.data, Some(ErrorData::MethodNotFound));
    let err = AgentdRequest::from_parts("session.cancel", json!({"id": SID})).unwrap_err();
    assert_eq!(err.data, Some(ErrorData::InvalidParams));
    let ok = UiRequest::from_parts("ping", Value::Null).unwrap();
    assert_eq!(ok.method(), "ping");
}

// ---------------------------------------------------------------------------------------------
// Method tables
// ---------------------------------------------------------------------------------------------

#[test]
fn method_names_are_unique() {
    for names in [UiRequest::METHODS, UiNotification::NOTIFICATIONS] {
        let set: BTreeSet<_> = names.iter().collect();
        assert_eq!(set.len(), names.len(), "duplicate method name in {names:?}");
    }
}

#[test]
fn request_items_round_trip() {
    let item = |id: &str, body: ItemBody| TimelineItem {
        id: ItemId::new(id),
        seq_from: Seq(7),
        seq_to: Seq(9),
        actor: Actor::Root,
        ts: UnixMillis(1_000),
        streaming: false,
        body,
    };
    for original in [
        item("req-item", ItemBody::Request { request: request() }),
        item(
            "notice-item",
            ItemBody::Notice {
                level: NoticeLevel::Warning,
                text: "disk almost full".into(),
                pinned: true,
                dismissed: None,
                detail: None,
            },
        ),
    ] {
        let value = serde_json::to_value(&original).unwrap();
        assert_eq!(value["id"], json!(original.id.as_str()));
        let back: TimelineItem = serde_json::from_value(value).unwrap();
        assert_eq!(back, original);
    }
}

// ---------------------------------------------------------------------------------------------
// Settings › Models
// ---------------------------------------------------------------------------------------------

#[test]
fn models_wire_shapes() {
    let login_id: LoginId = "01HZY3K6W8Q9X2V4N7B5C1D3EB".parse().unwrap();
    golden(
        &LoginState {
            login_id,
            provider: "anthropic".into(),
            seq: 3,
            step: LoginStep::OpenUrl {
                url: "https://id.example.com/authorize".into(),
                instructions: None,
            },
        },
        json!({
            "login_id": "01HZY3K6W8Q9X2V4N7B5C1D3EB",
            "provider": "anthropic",
            "seq": 3,
            "step": {"kind": "open_url", "url": "https://id.example.com/authorize", "instructions": null}
        }),
    );
    golden(
        &ModelsSetGatewayParams {
            provider: "gw".into(),
            gateway: Gateway {
                base_url: "https://llm.example.com/v1".into(),
                models: vec!["m1".into()],
                auth_header: AuthHeader::XApiKey,
            },
            key: None,
            by: None,
        },
        json!({
            "provider": "gw",
            "gateway": {"base_url": "https://llm.example.com/v1", "models": ["m1"], "auth_header": "x_api_key"}
        }),
    );
    golden(
        &ModelsAddAccountParams {
            provider: "anthropic".into(),
            name: "work".into(),
            by: None,
        },
        json!({"provider": "anthropic", "name": "work"}),
    );
    golden(
        &ModelsRenameAccountParams {
            provider: "anthropic-work".into(),
            name: "acme".into(),
            by: None,
        },
        json!({"provider": "anthropic-work", "name": "acme"}),
    );
    golden(
        &ModelsAccounts {
            accounts: vec![ModelAccount {
                provider: "anthropic-work".into(),
                of: "anthropic".into(),
                name: "work".into(),
            }],
        },
        json!({"accounts": [{"provider": "anthropic-work", "of": "anthropic", "name": "work"}]}),
    );
    let totals = |cost: f64| UsageTotals {
        tokens: TokenUsage {
            input: 10,
            output: 2,
            cache_read: 0,
            cache_write: 0,
        },
        cost,
    };
    golden(
        &AccountUsage {
            day: totals(0.5),
            week: totals(1.0),
            total: totals(2.0),
        },
        json!({
            "day": {"tokens": {"input": 10, "output": 2, "cache_read": 0, "cache_write": 0}, "cost": 0.5},
            "week": {"tokens": {"input": 10, "output": 2, "cache_read": 0, "cache_write": 0}, "cost": 1.0},
            "total": {"tokens": {"input": 10, "output": 2, "cache_read": 0, "cache_write": 0}, "cost": 2.0}
        }),
    );
    // A provider row from before accounts decodes without them.
    let old: ModelProvider = serde_json::from_value(json!({
        "id": "anthropic", "label": "Anthropic", "source": "ui", "takes_key": true,
        "can_sign_in": true, "key": null, "signed_in": null, "gateway": null, "test": null
    }))
    .unwrap();
    assert_eq!(
        (old.account, old.account_of, old.can_add_account, old.usage),
        (None, None, false, None)
    );
    // Newer steps, sources and header styles decode as unknown.
    let step: LoginStep = serde_json::from_value(json!({"kind": "passkey"})).unwrap();
    assert_eq!(step, LoginStep::Unknown);
    assert!(!step.is_final() && LoginStep::TimedOut.is_final());
    let source: ProviderSource = serde_json::from_value(json!("vault")).unwrap();
    assert_eq!(source, ProviderSource::Unknown);
    // The UI API passes every models.* method of the accounts service through with the same
    // params, except the controller's own `models.configuration`.
    for method in AccountsRequest::METHODS
        .iter()
        .filter(|m| **m != "models.configuration")
    {
        assert!(UiRequest::METHODS.contains(method), "{method}");
    }
    assert!(!UiRequest::METHODS.contains(&"models.configuration"));
    let call =
        UiRequest::from_parts("models.set_key", json!({"provider": "openai", "key": "k"})).unwrap();
    assert_eq!(call.method(), "models.set_key");
}

#[test]
fn a_summary_without_notices_decodes_with_none_open() {
    let mut older = summary_json();
    older.as_object_mut().unwrap().remove("notices");
    older["rollup"].as_object_mut().unwrap().remove("notices");
    let decoded: SessionSummary = serde_json::from_value(older).unwrap();
    assert!(decoded.notices.is_empty());
    assert_eq!(decoded.rollup.notices, 0);
}

#[test]
fn the_agents_model_configuration() {
    golden(
        &ModelsConfigureParams {
            providers: vec![ConfiguredProvider {
                id: "anthropic-work".into(),
                label: "Anthropic (work)".into(),
                sign_in: false,
                api: None,
                base_url: "http://anthropic-work.models.internal".into(),
                models: vec![json!({"id": "m1", "api": "anthropic-messages"})],
                headers: Default::default(),
                stand_in: "sk-ant-oat01-controlroom-placeholder".into(),
            }],
            defaults: ModelDefaults {
                provider: Some("anthropic-work".into()),
                model: Some("m1".into()),
                thinking: None,
            },
        },
        json!({
            "providers": [{
                "id": "anthropic-work", "label": "Anthropic (work)", "sign_in": false,
                "api": null, "base_url": "http://anthropic-work.models.internal",
                "models": [{"id": "m1", "api": "anthropic-messages"}], "headers": {},
                "stand_in": "sk-ant-oat01-controlroom-placeholder"
            }],
            "defaults": {"provider": "anthropic-work", "model": "m1", "thinking": null}
        }),
    );
    let method = AgentdRequest::from_parts(
        "models.configure",
        json!({"providers": [], "defaults": {"provider": null, "model": null, "thinking": null}}),
    )
    .unwrap();
    assert_eq!(method.method(), "models.configure");
    golden(
        &ModelsCatalog {
            models: vec![ModelChoice {
                provider: "anthropic".into(),
                id: "m1".into(),
                name: "M1".into(),
                reasoning: true,
            }],
            error: None,
            usage: Default::default(),
        },
        json!({"models": [{"provider": "anthropic", "id": "m1", "name": "M1", "reasoning": true}],
               "error": null, "usage": {}}),
    );
    golden(
        &ModelsConfigurationParams {
            accounts: vec!["work".into()],
        },
        json!({"accounts": ["work"]}),
    );
    // Agents in the state feed.
    golden(
        &StateEvent::AgentChanged {
            agent: Agent {
                name: AgentId::new("agent-alpha"),
                state: AgentState::Failed,
                config_changed: true,
                error: Some("its agent daemon speaks protocol 2.0, this controller 1.0".into()),
                declaration: AgentDeclaration {
                    memory: 2048,
                    vcpus: 2,
                    accounts: vec!["work".into()],
                    routes: vec![AgentRoute {
                        name: "forge".into(),
                        host: "forge.internal".into(),
                    }],
                    egress_allow: vec!["*.example.org".into()],
                    idle_stop_s: Some(1800),
                },
            },
        },
        json!({"kind": "agent_changed", "agent": {"name": "agent-alpha", "state": "failed",
               "config_changed": true,
               "error": "its agent daemon speaks protocol 2.0, this controller 1.0",
               "declaration": {"memory": 2048, "vcpus": 2, "accounts": ["work"],
                   "routes": [{"name": "forge", "host": "forge.internal"}],
                   "egress_allow": ["*.example.org"], "idle_stop_s": 1800}}}),
    );
    golden(&AgentState::Sleeping, json!("sleeping"));
    golden(&AgentState::Waking, json!("waking"));
    // An agent's egress log, a page at a time.
    let call = UiRequest::from_parts(
        "agent.egress_log",
        json!({"agent": "agent-alpha", "limit": 50, "filter": "denied"}),
    )
    .unwrap();
    assert_eq!(
        call,
        UiRequest::AgentEgressLog(EgressLogParams {
            agent: AgentId::new("agent-alpha"),
            before: None,
            limit: 50,
            filter: EgressLogFilter::Denied,
        })
    );
    golden(
        &EgressLogPage {
            entries: vec![EgressLogEntry {
                ts: UnixMillis(5),
                kind: EgressKind::Connect,
                method: Some("CONNECT".into()),
                host: Some("example.net".into()),
                port: Some(443),
                route: None,
                path: None,
                status: Some(403),
                decision: EgressDecision::Denied,
                reason: Some("not on the allowlist".into()),
                suppressed: None,
            }],
            next_before: Some(UnixMillis(5)),
        },
        json!({"entries": [{"ts": 5, "kind": "connect", "method": "CONNECT", "host": "example.net",
               "port": 443, "route": null, "path": null, "status": 403, "decision": "denied",
               "reason": "not on the allowlist", "suppressed": null}], "next_before": 5}),
    );
    // With two agents, a push names the agent.
    golden(
        &PushPayload {
            session_id: sid(),
            name: "Fix tests".into(),
            agent: Some(AgentId::new("agent-beta")),
            state: PushState::Approval,
            url: format!("#/s/{SID}"),
        },
        json!({"session_id": SID, "name": "Fix tests", "agent": "agent-beta", "state": "approval",
               "url": format!("#/s/{SID}")}),
    );
    golden(
        &StateEvent::AgentRemoved {
            name: AgentId::new("agent-beta"),
        },
        json!({"kind": "agent_removed", "name": "agent-beta"}),
    );
    // A newer agent state decodes as unknown.
    let newer: AgentState = serde_json::from_value(json!("hibernating")).unwrap();
    assert_eq!(newer, AgentState::Unknown);
    // A call to a stopped agent names it.
    golden(
        &RpcError::new(
            ErrorData::AgentStopped {
                agent: AgentId::new("agent-beta"),
            },
            "agent-beta is stopped",
        ),
        json!({"code": -32020, "message": "agent-beta is stopped",
               "data": {"kind": "agent_stopped", "agent": "agent-beta"}}),
    );
    // A call that woke its agent and waited for it in vain names it.
    golden(
        &RpcError::new(
            ErrorData::AgentStarting {
                agent: AgentId::new("agent-beta"),
            },
            "agent-beta didn't wake within 60s",
        ),
        json!({"code": -32022, "message": "agent-beta didn't wake within 60s",
               "data": {"kind": "agent_starting", "agent": "agent-beta"}}),
    );
    // A call to a failed agent says why.
    golden(
        &RpcError::new(
            ErrorData::AgentFailed {
                agent: AgentId::new("agent-beta"),
                reason: "its sessions feed is too large".into(),
            },
            "agent agent-beta failed: its sessions feed is too large",
        ),
        json!({"code": -32021, "message": "agent agent-beta failed: its sessions feed is too large",
               "data": {"kind": "agent_failed", "agent": "agent-beta", "reason": "its sessions feed is too large"}}),
    );
    // A session in the feed carries its agent next to the agent daemon's summary.
    let summary: SessionSummary = serde_json::from_value(json!({
        "id": "01HZY0000000000000000000S1", "name": null, "title": null,
        "created_at": 1, "updated_at": 1, "closed_at": null, "parent_id": null,
        "workdir": "~/work/s1",
        "state": "idle", "last_outcome": null, "last_error": null, "read_seq": 0,
        "last_turn_end_seq": 0, "unread": false, "preview": "", "attention": null,
        "rollup": {"approvals": 0, "questions": 0, "problems": 0, "unread": 0, "notices": 0},
        "context": null,
        "queue": {"len": 0, "paused": false, "auto_send": true, "send_now_pending": false},
        "requests": [], "notices": [], "todo": null, "live_work": {"children": 0, "asks": 0},
        "options": [], "agent_live": false, "resumable": true,
        "usage": {"tokens": {"input": 0, "output": 0, "cache_read": 0, "cache_write": 0},
                  "cost": 0.0, "latest_cache_hit": null}
    }))
    .unwrap();
    let session = UiSessionSummary {
        agent: AgentId::new("agent-alpha"),
        summary: summary.clone(),
    };
    let wire = serde_json::to_value(&session).unwrap();
    assert_eq!(wire["agent"], "agent-alpha");
    assert_eq!(wire["id"], "01HZY0000000000000000000S1");
    assert_eq!(
        serde_json::from_value::<UiSessionSummary>(wire).unwrap(),
        session
    );
    // Calls addressed to an agent.
    let call = UiRequest::from_parts(
        "settings.set",
        json!({"agent": "agent-alpha", "op_id": "op1", "idle_timeout_h": 2}),
    )
    .unwrap();
    let UiRequest::SettingsSet(set) = call else {
        panic!("{call:?}")
    };
    assert_eq!(set.agent.as_str(), "agent-alpha");
    assert_eq!(set.settings.idle_timeout_h, Some(2));
    assert!(UiRequest::from_parts("agent.start", json!({})).is_err());
}

#[test]
fn golden_terminals_on_the_agent_daemon_and_the_ui() {
    const TID: &str = "01HZY3K6W8Q9X2V4N7B5C1D3EB";
    golden(
        &RpcRequest::new::<dm::TerminalOpen>(
            1,
            TerminalOpenParams {
                cwd: Some(RemotePath::new("~/work/fix-flaky-test-01hzy000")),
                name: None,
            },
        ),
        json!({"jsonrpc": "2.0", "id": 1, "method": "terminal.open",
               "params": {"cwd": "~/work/fix-flaky-test-01hzy000"}}),
    );
    let defaults: TerminalOpenParams = serde_json::from_value(json!({})).unwrap();
    assert_eq!(defaults, TerminalOpenParams::default());
    golden(
        &TerminalList {
            terminals: vec![Terminal {
                id: TID.parse().unwrap(),
                name: "fix-flaky-test-01hzy000".into(),
                cwd: RemotePath::new("~/work/fix-flaky-test-01hzy000"),
                created_at: UnixMillis(3_000),
            }],
        },
        json!({"terminals": [{"id": TID, "name": "fix-flaky-test-01hzy000",
                              "cwd": "~/work/fix-flaky-test-01hzy000", "created_at": 3000}]}),
    );
    golden(
        &RpcRequest::new::<dm::TerminalAttach>(
            2,
            TerminalRef {
                id: TID.parse().unwrap(),
            },
        ),
        json!({"jsonrpc": "2.0", "id": 2, "method": "terminal.attach", "params": {"id": TID}}),
    );
    // A terminal's stream says hello with its own role, without a controller id.
    golden(
        &HelloParams {
            protocol_version: AGENTD_PROTOCOL_VERSION,
            client_name: "controlroom-web 0.1.0".into(),
            role: ClientRole::Terminal,
        },
        json!({"protocol_version": {"major": 1, "minor": 0},
               "client_name": "controlroom-web 0.1.0", "role": {"kind": "terminal"}}),
    );
    // The UI names the agent.
    golden(
        &RpcRequest::new::<um::TerminalOpen>(
            3,
            UiTerminalOpenParams {
                agent: AgentId::new("agent-alpha"),
                open: TerminalOpenParams {
                    cwd: None,
                    name: Some("build".into()),
                },
            },
        ),
        json!({"jsonrpc": "2.0", "id": 3, "method": "terminal.open",
               "params": {"agent": "agent-alpha", "name": "build"}}),
    );
    golden(
        &RpcRequest::new::<um::TerminalClose>(
            4,
            UiTerminalRef {
                agent: AgentId::new("agent-alpha"),
                id: TID.parse().unwrap(),
            },
        ),
        json!({"jsonrpc": "2.0", "id": 4, "method": "terminal.close",
               "params": {"agent": "agent-alpha", "id": TID}}),
    );
    golden(
        &RpcRequest::new::<um::TerminalListMethod>(
            5,
            AgentRef {
                agent: AgentId::new("agent-alpha"),
            },
        ),
        json!({"jsonrpc": "2.0", "id": 5, "method": "terminal.list",
               "params": {"agent": "agent-alpha"}}),
    );
}
