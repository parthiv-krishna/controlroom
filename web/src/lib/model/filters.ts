// The session list's search and Filter facets (State, Task).
import type { SessionSummary, Task } from '../protocol';
import { attentionOf } from './status';
import { linksSession, tasksFor } from './tasks';

export type FacetKey = 'state' | 'task';
export type Filters = Record<FacetKey, string[]>;
export const FACETS: [FacetKey, string][] = [['state', 'State'], ['task', 'Task']];
export const emptyFilters = (): Filters => ({ state: [], task: [] });
export const filterCount = (f: Filters): number => Object.values(f).reduce((n, xs) => n + xs.length, 0);

export const STATES: [string, string][] = [
  ['needs', 'Needs you'], ['working', 'Working'], ['unread', 'Unread'], ['idle', 'Idle'], ['dormant', 'Asleep'],
  ['notask', 'No task'], ['closed', 'Archived'],
];

function stateTest(tasks: readonly Task[], key: string, s: SessionSummary): boolean {
  switch (key) {
    case 'needs': { const a = attentionOf(s); return a === 'approval' || a === 'problem' || a === 'notice'; }
    case 'working': return s.state === 'working' || s.state === 'starting';
    case 'unread': return s.unread && s.state !== 'closed';
    case 'idle': return s.state === 'idle';
    case 'dormant': return s.state === 'dormant';
    case 'notask': return !tasksFor(tasks, s).length;
    case 'closed': return s.state === 'closed';
    default: return false;
  }
}

/**
 * Whether a session passes the facets. Archived sessions show only under State › Archived, except
 * those in `keep` (archived during this visit; they stay until the user navigates away).
 */
export function passes(tasks: readonly Task[], f: Filters, s: SessionSummary, keep: ReadonlySet<string>): boolean {
  const kept = keep.has(s.id);
  if (f.state.length ? !f.state.some((k) => stateTest(tasks, k, s)) && !kept : s.state === 'closed' && !kept) return false;
  if (f.task.length && !tasks.some((t) => f.task.includes(t.id) && linksSession(t, s))) return false;
  return true;
}

/** The name the UI shows: the user's name, else the agent's title. */
export function displayName(s: Pick<SessionSummary, 'name' | 'title'>): string {
  return s.name || s.title || 'session';
}

const ORDER: Record<string, number> = { approval: 0, problem: 1, notice: 2, question: 3, unread: 4 };

/** The sessions that pass the filters and match the search, most urgent first. */
export function visibleSessions<S extends SessionSummary>(sessions: readonly S[], tasks: readonly Task[], f: Filters, q: string, keep: ReadonlySet<string>): S[] {
  const query = q.trim().toLowerCase();
  return sessions
    .filter((s) => passes(tasks, f, s, keep) && (!query || haystack(tasks, s).includes(query)))
    .sort((a, b) => rank(a) - rank(b) || b.updated_at - a.updated_at);
}

const rank = (s: SessionSummary): number => ORDER[attentionOf(s) ?? ''] ?? 5;

/** Name and the linked tasks' titles. */
function haystack(tasks: readonly Task[], s: SessionSummary): string {
  return `${displayName(s)} ${tasksFor(tasks, s).map((t) => t.title).join(' ')}`.toLowerCase();
}
