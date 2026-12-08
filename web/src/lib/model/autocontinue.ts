// Auto-continue as one switch in the session's panel bar (spec §8): on while it is enabled and not
// paused. A pause (stalled, budget used, only blocked items left, a cancel) shows as off, its
// reason in the tooltip; turning the switch on resumes with a fresh budget. The switch is the one
// place auto-continue shows: the attention line doesn't repeat it.
import type { AutoContinueInfo, AutoContinueStatus } from '../protocol';

/** Auto-continue statuses that wait for the user: a pause. */
export const AC_WAITING: ReadonlySet<AutoContinueStatus> = new Set(['paused', 'stalled', 'budget']);

/** What the switch shows. */
export interface AcSwitch {
  /** Enabled and not paused. */
  on: boolean;
  /** Enabled but paused: shown as off. */
  paused: boolean;
  /** Why it is paused, or what an `on` auto-continue waits for; `null` when nothing is to say. */
  detail: string | null;
}

export function acSwitch(ac: AutoContinueInfo): AcSwitch {
  const paused = AC_WAITING.has(ac.status);
  const detail = paused ? `Paused: ${ac.reason ?? ac.status}` : ac.status === 'on' ? ac.reason : null;
  return { on: ac.status === 'on', paused, detail };
}

/**
 * Whether the panel bar shows the switch: the session has todos, or auto-continue isn't on (the
 * default, which needs no switch on a session without todos). An unknown status shows none.
 */
export const showsSwitch = (todos: number, ac: AutoContinueInfo): boolean => ac.status !== 'unknown' && (todos > 0 || ac.status !== 'on');
