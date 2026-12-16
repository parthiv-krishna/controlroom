// Group by Task (default), State or None.
import type { SessionSummary, Task } from '../protocol';
import { attentionOf } from './status';
import { linksSession } from './tasks';

export type GroupBy = 'task' | 'state' | 'none';
export const GROUPS: [GroupBy, string][] = [['task', 'Task'], ['state', 'State'], ['none', 'None']];

export interface Group {
  key: string;
  /** null for the single group of Group by None. */
  label: string | null;
  items: SessionSummary[];
  task?: Task;
}

/** Task groups show these columns, in this order. */
const TASK_ORDER: Partial<Record<Task['status'], number>> = { doing: 0, review: 1, todo: 2 };

export function groupSessions(tasks: readonly Task[], list: SessionSummary[], by: GroupBy, filtering: boolean): Group[] {
  switch (by) {
    case 'task': return byTask(tasks, list, filtering);
    case 'state': return byState(list);
    default: return [{ key: 'all', label: null, items: list }];
  }
}

function byTask(all: readonly Task[], list: SessionSummary[], filtering: boolean): Group[] {
  const tasks = all
    .filter((t) => TASK_ORDER[t.status] !== undefined)
    .sort((a, b) => (TASK_ORDER[a.status] ?? 0) - (TASK_ORDER[b.status] ?? 0) || a.order - b.order);
  const out: Group[] = [];
  for (const t of tasks) {
    const items = list.filter((s) => linksSession(t, s));
    // Unstarted tasks show as empty groups ("Start") unless a filter is active.
    if (items.length || !filtering) out.push({ key: 't:' + t.id, label: t.title, task: t, items });
  }
  const rest = list.filter((s) => !tasks.some((t) => linksSession(t, s)));
  if (rest.length) out.push({ key: 'none', label: 'Not on a task', items: rest });
  return out;
}

function byState(list: SessionSummary[]): Group[] {
  const buckets: [string, string, (s: SessionSummary) => boolean][] = [
    ['approval', 'Needs a decision', (s) => attentionOf(s) === 'approval'],
    ['problem', 'Failed or stopped', (s) => attentionOf(s) === 'problem'],
    ['notice', 'Agent notices', (s) => attentionOf(s) === 'notice'],
    ['question', 'Open questions', (s) => attentionOf(s) === 'question'],
    ['unread', 'Unread results', (s) => attentionOf(s) === 'unread'],
    ['working', 'Working', (s) => !attentionOf(s) && (s.state === 'working' || s.state === 'starting')],
    ['idle', 'Idle', (s) => !attentionOf(s) && s.state !== 'working' && s.state !== 'starting'],
  ];
  return buckets
    .map(([key, label, test]) => ({ key: 's:' + key, label, items: list.filter(test) }))
    .filter((g) => g.items.length);
}
