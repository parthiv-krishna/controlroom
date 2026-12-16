// Presentation of server-owned state: one icon language for sessions (spec §13). Nothing here
// computes session state or attention; it only maps the summary's fields to icons and labels.
import type { Attention, SessionSummary, SessionState } from '../protocol';

/** A session's icon (`notice`: an open agent warning or error). */
export type StatusKind = 'working' | 'attention' | 'asking' | 'notice' | 'complete' | 'done' | 'stopped' | 'idle' | 'archived';

/** The session's attention as the UI counts it: none while closed. */
export function attentionOf(s: { state: SessionState; attention: Attention | null }): Exclude<Attention, 'unknown'> | null {
  if (s.state === 'closed' || !s.attention || s.attention === 'unknown') return null;
  return s.attention;
}

/** A run is active or waiting on the user (the daemon reports `working` through queue hand-overs). */
export const busy = (s: { state: SessionState }): boolean =>
  s.state === 'working' || s.state === 'starting' || s.state === 'awaiting_permission' || s.state === 'awaiting_input';

const STOPPED_OUTCOMES = new Set(['cancelled', 'failed', 'max_tokens', 'refusal']);

export function statusKind(s: SessionSummary): StatusKind {
  if (s.state === 'closed') return 'archived';
  switch (s.state) {
    case 'awaiting_permission':
    case 'awaiting_input':
      return 'attention';
    case 'working':
    case 'starting':
      return 'working';
    case 'failed':
    case 'interrupted':
      return 'stopped';
    default:
  }
  if (s.attention === 'question') return 'asking';
  if (s.attention === 'notice') return 'notice';
  if (s.state !== 'idle') return 'idle';
  if (s.last_outcome && STOPPED_OUTCOMES.has(s.last_outcome)) return 'stopped';
  if (s.last_outcome === 'completed') return s.unread ? 'complete' : 'done';
  return 'idle';
}

export function statusLabel(s: SessionSummary): string {
  switch (statusKind(s)) {
    case 'archived': return 'Archived';
    case 'attention': return s.state === 'awaiting_input' ? 'Needs answer' : 'Needs approval';
    case 'working': return s.state === 'starting' ? 'Starting' : 'Working';
    case 'asking': return 'Question';
    case 'notice': return 'Agent notice';
    case 'stopped':
      if (s.state === 'failed') return 'Failed';
      if (s.state === 'interrupted') return 'Interrupted';
      return s.last_outcome === 'cancelled' ? 'Stopped' : `Stopped (${(s.last_outcome ?? '').replace(/_/g, ' ')})`;
    case 'complete': return 'Complete · unread';
    case 'done': return 'Complete';
    default: return s.state === 'dormant' ? 'Asleep' : 'Idle';
  }
}

// ------------------------------------------------------------------------------------------- time

export function ago(t: number | null | undefined, now = Date.now()): string {
  if (t == null) return 'never';
  const d = now - t;
  if (d < 45e3) return 'just now';
  if (d < 3600e3) return `${Math.round(d / 60e3)}m ago`;
  if (d < 86400e3) return `${Math.round(d / 3600e3)}h ago`;
  return `${Math.round(d / 86400e3)}d ago`;
}

export function duration(ms: number): string {
  if (ms < 60e3) return `${Math.max(0, Math.round(ms / 1000))}s`;
  if (ms < 3600e3) return `${Math.round(ms / 60e3)}m`;
  return `${(ms / 3600e3).toFixed(1)}h`;
}
