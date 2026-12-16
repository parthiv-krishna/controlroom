import { describe, expect, it } from 'vitest';
import type { SessionSummary } from '../protocol';
import { loadFixture } from '../../test/fixture';
import { emptyFilters, displayName, visibleSessions } from './filters';
import { groupSessions } from './grouping';
import { health } from './health';
import { contentText, deepLinkHash, guessDeviceName, lineDiff, parseDeepLink } from './misc';
import { notes, problemText } from './notifications';
import { humanSchedule, inTime, parseCron, runText, runWhen } from './schedule';
import { statusKind, statusLabel } from './status';
import { columnTasks, orderFor, rollup, suggestMove, taskPrompt } from './tasks';
import { leadsToMatch, treeIndex, treeRoots } from './tree';

const f = loadFixture();
const sessions = f.snapshot.sessions;
const tasks = f.snapshot.tasks;
/** What the fixture's sessions need, by the server's attention. */
const HEALTH = { approvals: 6, notices: 1, questions: 1, problems: 2, unread: 1 };
const NEEDS = [
  'NixOS module hardening', 'auth token refresh race', 'dataset dedupe', 'deploy scripts', 'docs site refresh', 'inbox triage', 'nightly data pipeline', 'sweep: 64k–128k',
  'upgrade tokio to 1.47',
];
const TASK_GROUPS = ['Fix random logouts', 'Stabilize CI', 'Benchmark sweep', 'Release v0.2', 'Docs refresh', 'Write onboarding guide', 'Not on a task'];
const byName = (name: string): SessionSummary => {
  const s = sessions.find((x) => displayName(x) === name);
  if (!s) throw new Error(name);
  return s;
};

describe('status and attention', () => {
  it('maps server state to one icon language', () => {
    expect(statusKind(byName('auth token refresh race'))).toBe('attention');
    expect(statusKind(byName('flaky e2e tests'))).toBe('working');
    expect(statusKind(byName('blog: deep dive'))).toBe('asking');
    expect(statusKind(byName('NixOS module hardening'))).toBe('stopped');
    expect(statusKind(byName('migrate UI to Svelte 5 runes'))).toBe('complete');
    expect(statusKind(byName('inbox triage'))).toBe('notice');
    expect(statusLabel(byName('inbox triage'))).toBe('Agent notice');
    expect(statusKind({ ...byName('inbox triage'), attention: null, notices: [] })).toBe('done');
    expect(statusKind(byName('rotate secrets'))).toBe('archived');
    expect(statusLabel(byName('lint cleanup'))).toBe('Asleep');
    expect(statusLabel(byName('flaky e2e tests'))).toBe('Working');
  });

  it('counts stoplights from server attention', () => {
    expect(health(sessions)).toEqual(HEALTH);
  });
});

describe('filters and grouping', () => {
  it('hides archived sessions unless filtered for or kept', () => {
    const all = visibleSessions(sessions, tasks, emptyFilters(), '', new Set());
    expect(all.some((s) => s.state === 'closed')).toBe(false);
    expect(all[0].attention).toBe('approval');
    const archived = visibleSessions(sessions, tasks, { ...emptyFilters(), state: ['closed'] }, '', new Set());
    expect(archived.map(displayName)).toEqual(['rotate secrets']);
    const kept = visibleSessions(sessions, tasks, emptyFilters(), '', new Set([byName('rotate secrets').id]));
    expect(kept.map(displayName)).toContain('rotate secrets');
  });

  it('searches names and task titles', () => {
    expect(visibleSessions(sessions, tasks, emptyFilters(), 'logouts', new Set()).map(displayName)).toEqual(['auth token refresh race', 'upgrade tokio to 1.47']);
  });

  it('filters by state and task', () => {
    const fl = { ...emptyFilters(), state: ['needs'] };
    expect(visibleSessions(sessions, tasks, fl, '', new Set()).map(displayName).sort()).toEqual(NEEDS);
    const logouts = tasks.find((x) => x.title === 'Fix random logouts')!;
    expect(visibleSessions(sessions, tasks, { ...emptyFilters(), task: [logouts.id] }, '', new Set()).map(displayName)).toEqual(['auth token refresh race', 'upgrade tokio to 1.47']);
  });

  it('groups by task (the default) with empty unstarted tasks unless filtering', () => {
    const list = visibleSessions(sessions, tasks, emptyFilters(), '', new Set());
    const groups = groupSessions(tasks, list, 'task', false);
    expect(groups.map((g) => g.label)).toEqual(TASK_GROUPS);
    expect(groupSessions(tasks, list, 'task', true).every((g) => g.items.length)).toBe(true);
  });

  it('groups by state', () => {
    const list = visibleSessions(sessions, tasks, emptyFilters(), '', new Set());
    const groups = groupSessions(tasks, list, 'state', false);
    expect(groups.map((g) => g.label)).toEqual(['Needs a decision', 'Failed or stopped', 'Agent notices', 'Open questions', 'Unread results', 'Working', 'Idle']);
  });
});

describe('subagent tree', () => {
  it('nests children and keeps a dimmed ancestor when only a child matches', () => {
    const all = f.snapshot.sessions;
    const idx = treeIndex(all, new Set());
    const coord = byName('benchmark coordinator');
    expect(idx.children(coord).map(displayName)).toEqual(['sweep: 64k–128k', 'sweep: 8k–32k']);
    const child = byName('sweep: 64k–128k');
    const visible = new Set([child.id]);
    expect(treeRoots([child], visible, idx)).toEqual([{ s: coord, dim: true }]);
    expect(idx.children(coord).filter((c) => leadsToMatch(c, visible, idx)).map(displayName)).toEqual(['sweep: 64k–128k']);
    // when the parent itself is visible it renders the child; no second root
    expect(treeRoots([coord, child], new Set([coord.id, child.id]), idx)).toEqual([{ s: coord, dim: false }]);
  });
});

describe('notifications', () => {
  it('lists each request once, under the top-level session, one entry per session and tier', () => {
    const n = notes(sessions);
    const titles = n.blocking.flatMap((x) => x.reqs.map((r) => r.title));
    expect(titles.filter((t) => t === 'Run ./sweep.sh --ctx 64k..128k?')).toHaveLength(1);
    const coord = n.blocking.find((x) => x.reqs.some((r) => r.origin_child));
    expect(coord?.s.name).toBe('benchmark coordinator');
    expect(coord?.reqs.map((r) => r.id)).toEqual(['req-3']);
    expect(new Set(n.blocking.map((x) => x.s.id)).size).toBe(n.blocking.length);
    expect(n.questions.map((x) => x.reqs.map((r) => r.kind))).toEqual([['question']]);
    expect(n.finished.map(displayName)).toEqual(['migrate UI to Svelte 5 runes']);
  });

  it('lists notices and problems as one list of alerts, newest first', () => {
    const alerts = notes(sessions).alerts.map((a) => [a.kind, displayName(a.s), a.kind === 'notice' ? a.notice.level : problemText(a.s)]);
    expect(alerts).toEqual([
      ['problem', 'NixOS module hardening', 'Failed: Provider error after 3 retries'],
      ['problem', 'nightly data pipeline', 'Interrupted'],
      ['notice', 'inbox triage', 'error'],
      ['notice', 'inbox triage', 'warning'],
    ]);
  });

  it("names an auto-continue problem, never the session's preview", () => {
    const s = { ...byName('inbox triage'), state: 'idle', attention: 'problem', todo: { done: 4, total: 4, auto_continue: 'paused' } } as SessionSummary;
    expect(problemText(s)).toBe('Auto-continue paused');
    expect(problemText({ ...s, todo: { done: 4, total: 4, auto_continue: 'budget' } })).toBe('Auto-continue budget used');
    const unreachable = { error: 'Connection error.', at: 1 };
    expect(problemText({ ...s, state: 'failed', last_error: 'Connection error.', model_unreachable: unreachable })).toBe("Can't reach the model provider");
  });

  it("leaves out the open session's paused auto-continue (its switch is in view), not its failure", () => {
    const triage = byName('inbox triage');
    const paused = (state: SessionSummary['state']) =>
      sessions.map((s) => (s === triage ? { ...s, state, attention: 'problem' as const, todo: { done: 4, total: 4, auto_continue: 'paused' as const } } : s));
    const problems = (list: SessionSummary[], inView: string | null) => notes(list, inView).alerts.filter((x) => x.kind === 'problem').map((x) => displayName(x.s));
    expect(problems(paused('idle'), null)).toContain('inbox triage');
    expect(problems(paused('idle'), triage.id)).not.toContain('inbox triage');
    expect(problems(paused('interrupted'), triage.id)).toContain('inbox triage');
  });
});

describe('tasks', () => {
  const doing = columnTasks(f.snapshot.tasks, 'doing');

  it('computes fractional orders for moves', () => {
    expect(doing.map((t) => t.order)).toEqual([1, 2, 5]);
    expect(orderFor(doing, 'x', null)).toBe(6);
    expect(orderFor(doing, 'x', doing[1].id)).toBe(1.5);
    expect(orderFor(doing, 'x', doing[0].id)).toBe(0);
    expect(orderFor(doing, doing[2].id, doing[2].id)).toBe(3);
    expect(orderFor([], 'x', null)).toBe(1);
  });

  it('rolls up linked sessions, keeping missing ones', () => {
    const done = f.snapshot.tasks.find((t) => t.title === 'Rotate secrets')!;
    expect(rollup(sessions, done).sessions.map((s) => s && displayName(s))).toEqual(['rotate secrets', null]);
    const logouts = f.snapshot.tasks.find((t) => t.title === 'Fix random logouts')!;
    expect(rollup(sessions, logouts)).toMatchObject({ approvals: 2, working: 0 });
  });

  it('suggests moves without applying them', () => {
    const docs = f.snapshot.tasks.find((t) => t.title === 'Docs refresh')!;
    expect(suggestMove(sessions, docs)).toEqual({ to: 'doing', why: 'a linked agent is active' });
    expect(suggestMove(sessions, doing[0])).toBeNull();
  });

  it('writes the first message for a task', () => {
    const t = f.snapshot.tasks.find((x) => x.title === 'Fix random logouts')!;
    expect(taskPrompt(t)).toContain('- [x] Reproduce');
  });
});

describe('schedules', () => {
  it('describes cron and interval specs', () => {
    expect(humanSchedule({ kind: 'cron', expr: '0 9 * * 1-5' })).toBe('Weekdays 09:00');
    expect(humanSchedule({ kind: 'cron', expr: '*/15 * * * *' })).toBe('Every 15 min');
    expect(humanSchedule({ kind: 'cron', expr: '30 8 * * 0,6' })).toBe('Weekends 08:30');
    expect(humanSchedule({ kind: 'cron', expr: '0 7 1 * *' })).toBe('Monthly on day 1 07:00');
    expect(humanSchedule({ kind: 'interval', every_s: 21600 })).toBe('Every 6 h');
    expect(humanSchedule({ kind: 'interval', every_s: 1800 })).toBe('Every 30 min');
    expect(humanSchedule({ kind: 'cron', expr: 'nope' })).toContain('invalid');
    expect(parseCron('61 * * * *')).toBeNull();
  });

  it('accepts month and weekday names', () => {
    expect(humanSchedule({ kind: 'cron', expr: '0 9 * * mon-fri' })).toBe('Weekdays 09:00');
    expect(humanSchedule({ kind: 'cron', expr: '0 16 * * FRI' })).toBe('Fridays 16:00');
    expect(parseCron('0 9 1 JAN *')).not.toBeNull();
    expect(parseCron('0 9 * * FUNDAY')).toBeNull();
  });

  it('shows runs, collapsed misses and the time until the next run', () => {
    const [fired, missed] = f.snapshot.schedules[0].recent_runs;
    expect(runText(fired)).toBe('fired');
    expect(runText(missed)).toBe('missed ×3');
    expect(runWhen(missed, 'UTC')).toBe('Fri 08:00 – Sun 08:00');
    const now = 1_767_600_000_000;
    expect(inTime(now + 20e3, now)).toBe('now');
    expect(inTime(now + 5 * 60e3, now)).toBe('in 5m');
    expect(inTime(now + 3 * 3600e3, now)).toBe('in 3h');
    expect(inTime(now + 3 * 86400e3, now)).toBe('in 3d');
  });
});

describe('misc', () => {
  it('guesses device names', () => {
    expect(guessDeviceName('Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0')).toBe('Firefox on Linux');
    expect(guessDeviceName('Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Version/18.0 Mobile/15E148 Safari/604.1')).toBe('Safari on iPhone');
    expect(guessDeviceName('')).toBe('Browser');
  });

  it('round-trips deep links with their pre-render params', () => {
    expect(parseDeepLink(deepLinkHash('s 1'))).toMatchObject({ id: 's 1', name: null });
    expect(parseDeepLink('#/s/s?n=Fix%20it&st=Needs%20approval')).toEqual({ id: 's', name: 'Fix it', state: 'Needs approval' });
    expect(parseDeepLink('#/other')).toBeNull();
    expect(parseDeepLink('#/s/m/s')).toBeNull();
    expect(parseDeepLink('#/s/%E0%A4%A')).toBeNull();
  });

  it('diffs lines', () => {
    expect(lineDiff('a\nb\nc', 'a\nc\nd')).toEqual([
      { kind: 'ctx', text: 'a' }, { kind: 'del', text: 'b' }, { kind: 'ctx', text: 'c' }, { kind: 'add', text: 'd' },
    ]);
    expect(lineDiff('', 'x')).toEqual([{ kind: 'add', text: 'x' }]);
  });

  it('extracts prompt text', () => {
    expect(contentText([{ kind: 'text', text: 'hi' }, { kind: 'image', mime_type: 'image/png', data: '' }])).toBe('hi [image]');
  });
});
