// What a session needs from the user, for its single attention line above the transcript: open
// requests (they act in the timeline), open agent notices, the session problem (a credential its
// model requests can't get; a failed run whose model provider couldn't be reached), a machine it
// is blocked on, auto-continue waiting for the user, and
// the session's own state when it needs a hand (failed, interrupted, asleep, archived). The most
// urgent comes first; the line shows it and counts the rest.
import type { AutoContinueInfo, AutoContinueStatus, CredentialProblem, FeedSession, Machine, MachineId, OpenNotice, Request } from '../protocol';
import { unavailable } from './workspaces';

/** Session states that put an item on the line. */
export type StateNeed = 'failed' | 'interrupted' | 'dormant' | 'closed';

export type AttentionItem =
  | { kind: 'request'; key: string; req: Request }
  | { kind: 'notice'; key: string; notice: OpenNotice }
  | { kind: 'credential'; key: string; problem: CredentialProblem }
  | { kind: 'machine'; key: string; machine: Machine }
  | { kind: 'auto_continue'; key: string; ac: AutoContinueInfo }
  | { kind: 'state'; key: string; state: StateNeed };

/** Auto-continue statuses that wait for the user. */
export const AC_WAITING: ReadonlySet<AutoContinueStatus> = new Set(['paused', 'stalled', 'budget']);

/**
 * The machines a session is blocked on: its unavailable workspaces' machines while a tool call
 * waits for one of them (or its late result is still to come). A machine that is merely away
 * shows only on its workspace and in the machine status.
 */
export function blockedOn(s: FeedSession, machines: ReadonlyMap<MachineId, Machine>): Machine[] {
  if (!s.live_work.host_calls) return [];
  const ids = new Set(unavailable(s).map((w) => w.machine_id));
  return [...ids].map((id) => machines.get(id)).filter((m): m is Machine => !!m);
}

export interface AttentionSources {
  s: FeedSession;
  /** Open requests, oldest first (see `openRequests`). */
  requests: readonly Request[];
  /** Open agent notices, oldest first (see `openNotices`). */
  notices: readonly OpenNotice[];
  machines: ReadonlyMap<MachineId, Machine>;
  /** The session detail's auto-continue, once loaded. */
  autoContinue: AutoContinueInfo | null;
}

/** Lower is more urgent. */
function rank(item: AttentionItem): number {
  switch (item.kind) {
    case 'request':
      return item.req.blocking ? 0 : 5;
    case 'state':
      return item.state === 'failed' || item.state === 'interrupted' ? 1 : 9;
    case 'credential':
      return 2;
    case 'machine':
      return 3;
    case 'notice':
      return item.notice.level === 'error' ? 4 : 6;
    case 'auto_continue':
      return 8;
  }
}

/** Everything on the session's attention line, most urgent first (ties keep their order). */
export function attentionItems({ s, requests, notices, machines, autoContinue }: AttentionSources): AttentionItem[] {
  const items: AttentionItem[] = [
    ...requests.map((req): AttentionItem => ({ kind: 'request', key: `request:${req.id}`, req })),
    ...notices.map((notice): AttentionItem => ({ kind: 'notice', key: `notice:${notice.item_id}`, notice })),
    ...blockedOn(s, machines).map((machine): AttentionItem => ({ kind: 'machine', key: `machine:${machine.id}`, machine })),
  ];
  if (s.credential_problem) items.push({ kind: 'credential', key: 'credential', problem: s.credential_problem });
  if (s.state !== 'closed' && autoContinue && AC_WAITING.has(autoContinue.status)) items.push({ kind: 'auto_continue', key: 'auto_continue', ac: autoContinue });
  if (s.state === 'failed' || s.state === 'interrupted' || s.state === 'dormant' || s.state === 'closed') items.push({ kind: 'state', key: 'state', state: s.state });
  return items.map((item, i) => ({ item, i })).sort((a, b) => rank(a.item) - rank(b.item) || a.i - b.i).map(({ item }) => item);
}
