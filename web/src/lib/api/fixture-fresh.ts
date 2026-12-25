// The "fresh deployment" scenario of the fixture build (`?fresh`): an admin's first sign-in on a new
// server, with one declared agent asleep (its VM has never started) and an empty store: no
// sessions, tasks, schedules or other devices. New session answers with the first session, whose
// timeline (the first prompt, then the agent's reply) plays once it is subscribed. The first-run
// smoke tests and the review screenshots open it; they send the state changes the server would
// (the agent waking, the session appearing).
import type { TimelineItem, UiSessionSummary } from '../protocol';
import type { Fixture } from './fixture';
import type { FixtureTimeline } from './fixture-timelines';

export const FRESH_ID = '01JAS000000000000000000051';
/** The fixture's "now": just after its latest activity. */
const NOW = 1767600000000;

export const FIRST_PROMPT = 'Check that the setup works.';
const FIRST_REPLY = 'It works: I run in my own VM, in `~/work`. What should we start on?';

/** The first session, as created: starting, its first prompt sent. */
export function firstSession(source: Fixture): UiSessionSummary {
  const base = source.snapshot.sessions[0];
  return {
    ...base,
    id: FRESH_ID,
    name: null,
    title: 'Check the setup',
    workdir: '~/work/session-00000051',
    created_at: NOW,
    updated_at: NOW,
    closed_at: null,
    state: 'starting',
    last_outcome: null,
    last_error: null,
    read_seq: 0,
    last_turn_end_seq: 0,
    unread: false,
    preview: FIRST_PROMPT,
    attention: null,
    context: null,
    usage: { tokens: { input: 0, output: 0, cache_read: 0, cache_write: 0 }, cost: 0, latest_cache_hit: null },
    queue: { len: 0, paused: false, auto_send: true, send_now_pending: false },
    requests: [],
    notices: [],
    todo: null,
    agent_live: true,
    resumable: false,
    credential_problem: null,
    model_unreachable: null,
  };
}

/** The first session's timeline: empty, then the prompt and its run, then the reply. */
function firstTimeline(): FixtureTimeline {
  const at = (seq: number, ms: number) => ({ seq_from: seq, seq_to: seq, ts: NOW + ms, streaming: false });
  const user: TimelineItem = { ...at(1, 0), id: 'fresh-user', kind: 'message', role: 'user', content: [{ kind: 'text', text: FIRST_PROMPT }], origin: null };
  const run: TimelineItem = { ...at(2, 0), id: 'fresh-run', kind: 'run', trigger: { kind: 'user', device: null }, state: 'running', outcome: null, error: null };
  const reply: TimelineItem = { ...at(3, 2000), id: 'fresh-reply', kind: 'message', role: 'agent', content: [{ kind: 'text', text: FIRST_REPLY }], origin: null };
  const settled: TimelineItem = { ...run, seq_to: 4, state: 'settled', outcome: 'completed' };
  return {
    head_seq: 0,
    items: [],
    raw: [],
    live: [
      { delay_ms: 300, head_seq: 2, ops: [{ op: 'upsert', item: user }, { op: 'upsert', item: run }], raw: [] },
      { delay_ms: 1500, head_seq: 4, ops: [{ op: 'upsert', item: reply }, { op: 'upsert', item: settled }], raw: [] },
    ],
  };
}

/** The fixture as a fresh deployment (a copy; the input is untouched). */
export function freshDeployment(source: Fixture): Fixture {
  const f = structuredClone(source);
  const agent = f.snapshot.agents[0];
  f.snapshot = { sessions: [], tasks: [], schedules: [], devices: [], agents: [{ ...agent, state: 'sleeping' }] };
  f.details = {};
  f.script = [];
  f.timelines = { [FRESH_ID]: firstTimeline() };
  f.responses['session.create'] = { session: firstSession(source), prompt: { outcome: 'sent' } };
  return f;
}
