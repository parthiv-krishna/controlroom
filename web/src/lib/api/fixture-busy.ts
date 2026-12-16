// The "busy session" scenario of the fixture build (`?busy`): one session with everything that
// competes for space above its transcript at once (three open requests, two pinned warnings, a
// credential problem, a done todo list with auto-continue paused, a schedule) and a long final
// agent message. The space-budget smoke tests and the review screenshots open it.
import type { Request, Schedule, SessionDetail, TimelineItem, UiSessionSummary } from '../protocol';
import type { Fixture } from './fixture';

export const BUSY_ID = '01JAS000000000000000000019';
/** The fixture's "now": just after its latest activity. */
const NOW = 1767600000000;
const MIN = 60_000;

/** The final agent message: long enough to fill most of a phone screen. */
export const BUSY_REPLY = [
  'The release check is done. Two of the three suites passed; the third timed out, so its numbers are from yesterday.',
  '',
  'What changed since the last run:',
  '',
  '- api: the integration suite failed once at 03:00 and passed on the retry at 03:20.',
  '- web: the bundle is at 71% of its size budget after the cleanup; nothing else to report.',
  '- the export suite: no result since the evening; its last run showed a dependency update pending.',
  '',
  'What I need from you:',
  '',
  '1. Approve running the database migration, so tonight starts from a clean schema.',
  '2. Pick the changelog format for this release.',
  '3. Review the changelog entry before I apply it.',
  '',
  'Once the export suite answers I will rerun its part of the check and compare the dependency versions. Until then the summary below leaves it out.',
  '',
  '| suite | size | retries | updates |',
  '| --- | --- | --- | --- |',
  '| api | 54% | retried | none |',
  '| web | 71% | ok | none |',
].join('\n');

/** The notices' text, the first one long enough to fold. */
export const BUSY_NOTICES = [
  'The integration suite failed once tonight. The retry passed, but it has failed twice this week; check the test database before the weekend. The log is in `/home/alice/work/logs/nightly.log`, and the last good run is from 03:20.',
  'The certificate for example.com expires in 9 days.',
];

const request = (r: Pick<Request, 'id' | 'kind' | 'title' | 'body' | 'options' | 'created_at'> & Partial<Request>): Request => ({
  blocking: true,
  state: 'pending',
  detail: null,
  questions: [],
  answer: null,
  origin_child: null,
  ...r,
});

const REQUESTS: Request[] = [
  request({
    id: 'busy-approval',
    kind: 'permission',
    title: 'Run the database migration?',
    body: null,
    options: [
      { id: 'allow_once', label: 'Allow once', style: 'allow' },
      { id: 'allow_always', label: 'Always allow', style: 'allow_always' },
      { id: 'reject', label: 'Reject', style: 'deny' },
    ],
    created_at: NOW - 3 * MIN,
  }),
  request({
    id: 'busy-question',
    kind: 'question',
    blocking: false,
    title: 'Which changelog format?',
    body: null,
    options: [],
    questions: [
      {
        id: 'format',
        text: 'Which changelog format?',
        options: [{ label: 'Keep the sections', description: null }, { label: 'One flat list', description: null }],
        multi: false,
        free_text: true,
      },
    ],
    created_at: NOW - 2 * MIN,
  }),
  request({
    id: 'busy-diff',
    kind: 'permission',
    title: 'Apply the edit to CHANGELOG.md?',
    body: { kind: 'diff', path: '/home/alice/work/CHANGELOG.md', old: '## 1.4.0\n', new: '## 1.5.0\n\n- A new export format\n\n## 1.4.0\n' },
    options: [
      { id: 'allow_once', label: 'Apply', style: 'allow' },
      { id: 'deny', label: 'Deny', style: 'deny' },
    ],
    created_at: NOW - MIN,
  }),
];

const SCHEDULE: Schedule = {
  id: '01JAC000000000000000000009',
  agent: 'agent-alpha',
  session_id: BUSY_ID,
  name: 'Release check',
  spec: { kind: 'interval', every_s: 6 * 3600 },
  timezone: 'UTC',
  message: 'Run the release check and report anything new.',
  enabled: true,
  if_busy: 'queue',
  missed: 'skip',
  next_run: NOW + 2 * 3600_000,
  pending_run: null,
  recent_runs: [{ at: NOW - 4 * 3600_000, until: null, outcome: 'fired', detail: null, count: 1 }],
  created_at: NOW - 30 * 86400_000,
};

const DETAIL: SessionDetail = {
  agent_sessions: [{ driver: 'pi', native_id: 'native-busy', started_at: NOW - 86400_000, ended_at: null, started_by: 'new' }],
  queue: [],
  todos: ['Run every suite', 'Collect the bundle sizes', 'Retry the failed suites', 'Write the summary'].map((text, i) => ({
    id: `01JAD00000000000000000009${i}`,
    text,
    status: 'done',
    reason: null,
    updated_by: { kind: 'agent' },
    updated_at: NOW - (10 - i) * MIN,
  })),
  auto_continue: { status: 'paused', reason: 'Paused by a cancel', runs_used: 3, budget: 10 },
  peers: [],
};

/** The timeline: the prompt, the run, the two warnings, the reply, then the three open requests. */
function timeline(): TimelineItem[] {
  const at = (seq: number, minutesAgo: number) => ({ seq_from: seq, seq_to: seq, actor: 'root', ts: NOW - minutesAgo * MIN, streaming: false });
  return [
    { ...at(1, 12), id: 'busy-user', kind: 'message', role: 'user', content: [{ kind: 'text', text: 'Run the release check on every suite.' }], origin: null },
    { ...at(2, 12), seq_to: 9, id: 'busy-run', kind: 'run', trigger: { kind: 'user', device: null }, state: 'running', outcome: null, error: null },
    { ...at(3, 8), id: 'busy-notice-1', kind: 'notice', level: 'warning', text: BUSY_NOTICES[0], pinned: true },
    { ...at(4, 7), id: 'busy-notice-2', kind: 'notice', level: 'warning', text: BUSY_NOTICES[1], pinned: true },
    { ...at(5, 6), id: 'busy-reply', kind: 'message', role: 'agent', content: [{ kind: 'text', text: BUSY_REPLY }], origin: null },
    ...REQUESTS.map((r, i): TimelineItem => ({ ...at(6 + i, 3 - i), id: `item-${r.id}`, kind: 'request', request: r })),
  ];
}

/** The fixture with the busy session added (a copy; the input is untouched). */
export function withBusySession(source: Fixture): Fixture {
  const f = structuredClone(source);
  const base = f.snapshot.sessions[0];
  const busy: UiSessionSummary = {
    ...base,
    id: BUSY_ID,
    name: 'nightly release check',
    title: null,
    parent_id: null,
    workdir: '~/work/nightly-release-check-00000019',
    created_at: NOW - 86400_000,
    updated_at: NOW - MIN,
    closed_at: null,
    state: 'awaiting_permission',
    last_outcome: 'completed',
    last_error: null,
    unread: true,
    preview: REQUESTS[0].title,
    attention: 'approval',
    rollup: { approvals: 0, questions: 0, problems: 0, unread: 0, notices: 0 },
    context: { used: 145_000, size: 1_000_000, cost: 7.53 },
    usage: { tokens: { input: 107_000, output: 23_000, cache_read: 6_100_000, cache_write: 1_100_000 }, cost: 7.53, latest_cache_hit: 0.997 },
    queue: { len: 0, paused: false, auto_send: true, send_now_pending: false },
    requests: REQUESTS,
    notices: BUSY_NOTICES.map((text, i) => ({ item_id: `busy-notice-${i + 1}`, level: 'warning', text, created_at: NOW - (8 - i) * MIN, origin_child: null })),
    todo: { done: 4, total: 4, auto_continue: 'paused' },
    live_work: { children: 0, asks: 0 },
    credential_problem: { provider: 'example-ai', label: 'Example AI', sign_in: true, reason: 'refreshing example-ai failed: invalid_grant', at: NOW - 5 * MIN },
  };
  f.snapshot.sessions.push(busy);
  f.snapshot.schedules.push(SCHEDULE);
  f.details[BUSY_ID] = DETAIL;
  f.timelines = { ...f.timelines, [BUSY_ID]: { head_seq: 8, items: timeline(), raw: [], live: [] } };
  return f;
}
