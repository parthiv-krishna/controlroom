// What a session needs from the user, for its single attention line above the transcript: its
// agent when the session waits on it (stopped or failed while the session has something queued, a
// request open, or a state that needs a hand: see `blockedOn`), open requests (they act in the
// timeline), open agent notices, the session problem (a credential its model requests can't get; a
// failed run whose model provider couldn't be reached), and the session's own state when it needs
// a hand (failed, interrupted, asleep, archived). The most urgent comes first; the line shows it
// and counts the rest. A paused auto-continue isn't on the line: its switch in the panel bar shows
// it (model/autocontinue).
import type { Agent, CredentialProblem, SessionSummary, OpenNotice, Request } from '../protocol';
import { blockedOn } from './agents';

/** Session states that put an item on the line. */
export type StateNeed = 'failed' | 'interrupted' | 'dormant' | 'closed';

export type AttentionItem =
  | { kind: 'agent'; key: string; agent: Agent }
  | { kind: 'request'; key: string; req: Request }
  | { kind: 'notice'; key: string; notice: OpenNotice }
  | { kind: 'credential'; key: string; problem: CredentialProblem }
  | { kind: 'state'; key: string; state: StateNeed };

export interface AttentionSources {
  s: SessionSummary;
  /** Open requests, oldest first (see `openRequests`). */
  requests: readonly Request[];
  /** Open agent notices, oldest first (see `openNotices`). */
  notices: readonly OpenNotice[];
  /** The session's agent. */
  agent?: Agent;
}

/** Lower is more urgent. */
function rank(item: AttentionItem): number {
  switch (item.kind) {
    case 'agent':
      return 0;
    case 'request':
      return item.req.blocking ? 0 : 5;
    case 'state':
      return item.state === 'failed' || item.state === 'interrupted' ? 1 : 9;
    case 'credential':
      return 2;
    case 'notice':
      return item.notice.level === 'error' ? 4 : 6;
  }
}

/** Everything on the session's attention line, most urgent first (ties keep their order). */
export function attentionItems({ s, requests, notices, agent }: AttentionSources): AttentionItem[] {
  const items: AttentionItem[] = [
    ...(agent && blockedOn(s, agent) ? [{ kind: 'agent', key: 'agent', agent } satisfies AttentionItem] : []),
    ...requests.map((req): AttentionItem => ({ kind: 'request', key: `request:${req.id}`, req })),
    ...notices.map((notice): AttentionItem => ({ kind: 'notice', key: `notice:${notice.item_id}`, notice })),
  ];
  if (s.credential_problem) items.push({ kind: 'credential', key: 'credential', problem: s.credential_problem });
  if (s.state === 'failed' || s.state === 'interrupted' || s.state === 'dormant' || s.state === 'closed') items.push({ kind: 'state', key: 'state', state: s.state });
  return items.map((item, i) => ({ item, i })).sort((a, b) => rank(a.item) - rank(b.item) || a.i - b.i).map(({ item }) => item);
}
