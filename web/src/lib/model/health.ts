// The stoplight: counts of what the sessions need, from the server's attention.
import type { SessionSummary } from '../protocol';
import { attentionOf } from './status';

/**
 * Stoplight counts: red = problems, yellow = approvals and open agent notices (ring = only
 * questions), green = unread.
 */
export interface Health {
  approvals: number;
  notices: number;
  questions: number;
  problems: number;
  unread: number;
}

export function health(sessions: readonly SessionSummary[]): Health {
  const h: Health = { approvals: 0, notices: 0, questions: 0, problems: 0, unread: 0 };
  for (const s of sessions) {
    const a = attentionOf(s);
    if (!a) continue;
    if (a === 'approval') h.approvals++;
    else if (a === 'notice') h.notices++;
    else if (a === 'question') h.questions++;
    else if (a === 'problem') h.problems++;
    else h.unread++;
  }
  return h;
}
