// The "busy session" scenario of the fixture build (`?busy`): one session with everything that
// competes for space above its transcript at once (three open requests, two pinned warnings, a
// workspace on gpubox, unreachable for hours, that a tool call waits for, a credential problem,
// a done todo list with auto-continue paused, a schedule) and a long final agent message. The
// space-budget smoke tests and the review screenshots open it.
import type { FeedSession, Request, Schedule, SessionDetail, TimelineItem } from '../protocol';
import type { Fixture } from './fixture';

export const BUSY_ID = '01JAS000000000000000000019';
const DEVBOX = '01JAM000000000000000000001';
const GPUBOX = '01JAM000000000000000000003';
/** The fixture's "now": just after its latest activity. */
const NOW = 1767600000000;
const MIN = 60_000;

/** The final agent message: long enough to fill most of a phone screen. */
export const BUSY_REPLY = [
  'The nightly check is done. Three machines answered; **gpubox** did not, so its numbers are from yesterday.',
  '',
  'What changed since the last run:',
  '',
  '- devbox: the backup unit failed once at 03:00 and passed on the retry at 03:20.',
  '- buildbox: the store is at 71% after the garbage collection; nothing else to report.',
  '- gpubox: unreachable since the evening; its last report showed the driver update pending.',
  '',
  'What I need from you:',
  '',
  '1. Approve restarting the backup unit on devbox, so tonight starts from a clean state.',
  '2. The rebase on buildbox waits for its editor; type in its terminal or interrupt it.',
  '3. The cache cleanup wants to write outside the workspace; allow it for this session or deny it.',
  '',
  'Once gpubox is back I will rerun its part of the check and compare the driver versions. Until then the summary below leaves it out.',
  '',
  '| machine | store | backups | updates |',
  '| --- | --- | --- | --- |',
  '| devbox | 54% | retried | none |',
  '| buildbox | 71% | ok | none |',
].join('\n');

/** The notices' text, the first one long enough to fold. */
export const BUSY_NOTICES = [
  'Backups on devbox failed once tonight. The retry passed, but the unit has failed twice this week; check the disk before the weekend. The log is in `/var/log/backup/nightly.log`, and the last good snapshot is from 03:20.',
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
    title: 'Run systemctl restart backup.service?',
    body: { kind: 'command', command: 'systemctl restart backup.service', cwd: 'devbox:~/ops' },
    options: [
      { id: 'allow_once', label: 'Allow once', style: 'allow' },
      { id: 'allow_always', label: 'Always allow', style: 'allow_always' },
      { id: 'reject', label: 'Reject', style: 'deny' },
    ],
    created_at: NOW - 3 * MIN,
  }),
  request({
    id: 'busy-input',
    kind: 'terminal_input',
    title: 'git asks for input in buildbox',
    detail: 'The command has waited for input for 40 s. Type in the terminal; the agent can\'t.',
    body: { kind: 'terminal_input', machine: 'buildbox', shell: 'ops', command: 'git rebase -i HEAD~2' },
    options: [{ id: 'interrupt', label: 'Interrupt', style: 'deny' }],
    created_at: NOW - 2 * MIN,
  }),
  request({
    id: 'busy-path',
    kind: 'sandbox',
    title: 'Write /home/alice/.cache/ops/state.db?',
    detail: 'Sandbox intercepted file operation (seccomp-notify)',
    body: { kind: 'path', path: '/home/alice/.cache/ops/state.db', access: 'read_write', in_workspace: false, machine_id: DEVBOX, machine: 'devbox' },
    options: [
      { id: 'allow-session', label: 'Allow for this session', style: 'allow_always' },
      { id: 'allow-always', label: 'Always allow (devbox)', style: 'allow_always' },
      { id: 'deny', label: 'Deny', style: 'deny' },
      { id: 'never', label: 'Never (devbox)', style: 'deny' },
    ],
    created_at: NOW - MIN,
  }),
];

const SCHEDULE: Schedule = {
  id: '01JAC000000000000000000009',
  session_id: BUSY_ID,
  name: 'Fleet check',
  spec: { kind: 'interval', every_s: 6 * 3600 },
  timezone: 'UTC',
  message: 'Run the fleet check and report anything new.',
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
  todos: ['Check every machine', 'Collect the store usage', 'Retry the failed backups', 'Write the summary'].map((text, i) => ({
    id: `01JAD00000000000000000009${i}`,
    text,
    status: 'done',
    reason: null,
    updated_by: { kind: 'agent' },
    updated_at: NOW - (10 - i) * MIN,
  })),
  auto_continue: { status: 'paused', reason: 'Paused by a cancel', runs_used: 3, budget: 10 },
  jobs: [],
  peers: [],
};

/** The timeline: the prompt, the run, the two warnings, the reply, then the three open requests. */
function timeline(): TimelineItem[] {
  const at = (seq: number, minutesAgo: number) => ({ seq_from: seq, seq_to: seq, actor: 'root', ts: NOW - minutesAgo * MIN, streaming: false });
  return [
    { ...at(1, 12), id: 'busy-user', kind: 'message', role: 'user', content: [{ kind: 'text', text: 'Run the nightly check on every machine.' }], origin: null },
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
  const busy: FeedSession = {
    ...base,
    id: BUSY_ID,
    name: 'nightly fleet check',
    title: null,
    project_ids: [],
    parent_id: null,
    workspaces: [
      { id: '01JAW000000000000000000091', machine_id: DEVBOX, path: '~/ops', root: '/home/alice/ops', primary: true, added_at: NOW - 86400_000, availability: { connectivity: { state: 'connected' }, since: NOW - 86400_000 } },
      { id: '01JAW000000000000000000092', machine_id: GPUBOX, path: '~/ops', root: '/home/alice/ops', primary: false, added_at: NOW - 86400_000, availability: { connectivity: { state: 'unreachable' }, since: NOW - 16 * 3600_000 } },
    ],
    shells: [],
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
    live_work: { host_calls: 1, jobs: 0, children: 0, asks: 0 },
    stale_credentials: false,
    credential_problem: { provider: 'example-ai', label: 'Example AI', sign_in: true, reason: 'refreshing example-ai failed: invalid_grant', at: NOW - 5 * MIN },
  };
  f.snapshot.sessions.push(busy);
  f.snapshot.schedules.push(SCHEDULE);
  f.details[BUSY_ID] = DETAIL;
  f.timelines = { ...f.timelines, [BUSY_ID]: { head_seq: 8, items: timeline(), raw: [], live: [] } };
  return f;
}
