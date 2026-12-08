// What the notifications panel lists for a scope: Needs you (blocking requests), Questions
// (non-blocking), Alerts (the agents' open warnings and errors and the sessions with a problem,
// one list newest first), Finished, plus machines that open sessions are blocked on.
// A subagent's request or notice is rolled up into its parent's `requests` or `notices` (with
// `origin_child`), so only top-level sessions are read, and each appears once.
import type { FeedSession, Machine, OpenNotice, Request } from '../protocol';
import { AC_WAITING, blockedOn } from './attention';
import { inScope, type Ctx, type Scope } from './projects';
import { attentionOf, statusLabel } from './status';

export interface RequestNote {
  s: FeedSession;
  req: Request;
}

/** One alert: an open agent notice, or a session's problem (failed, interrupted, auto-continue waiting). */
export type Alert = { kind: 'notice'; key: string; s: FeedSession; at: number; notice: OpenNotice } | { kind: 'problem'; key: string; s: FeedSession; at: number };

export interface Notes {
  blocking: RequestNote[];
  questions: RequestNote[];
  /** Newest first. */
  alerts: Alert[];
  finished: FeedSession[];
  /** Machines that open sessions are blocked on, with how many. */
  blockedMachines: { machine: Machine; sessions: number }[];
  total: number;
}

const isTopLevel = (ctx: Ctx, s: FeedSession): boolean => !s.parent_id || !ctx.sessions.some((p) => p.id === s.parent_id);

/** What a session's problem is, in a few words (never its preview: that may repeat a notice). */
export function problemText(s: FeedSession): string {
  if (s.state === 'failed') return s.last_error ? `Failed: ${s.last_error}` : 'Failed';
  if (s.state === 'interrupted') return 'Interrupted';
  const ac = s.todo?.auto_continue;
  if (ac && AC_WAITING.has(ac)) return ac === 'budget' ? 'Auto-continue budget used' : `Auto-continue ${ac}`;
  return statusLabel(s);
}

export function notes(ctx: Ctx, scope: Scope): Notes {
  const mine = ctx.sessions.filter((s) => s.state !== 'closed' && inScope(s, scope));
  const top = mine.filter((s) => isTopLevel(ctx, s));
  const reqs = top
    .flatMap((s) => s.requests.filter((req) => req.state === 'pending').map((req) => ({ s, req })))
    .sort((a, b) => b.req.created_at - a.req.created_at);
  const recent = (a: FeedSession, b: FeedSession) => b.updated_at - a.updated_at;
  const alerts: Alert[] = [
    ...top.flatMap((s) => s.notices.map((notice): Alert => ({ kind: 'notice', key: `${s.id}:${notice.item_id}`, s, at: notice.created_at, notice }))),
    ...mine.filter((s) => attentionOf(s) === 'problem').map((s): Alert => ({ kind: 'problem', key: `${s.id}:problem`, s, at: s.updated_at })),
  ].sort((a, b) => b.at - a.at);
  const finished = mine.filter((s) => attentionOf(s) === 'unread').sort(recent);
  const blockers = new Map<string, { machine: Machine; sessions: number }>();
  for (const s of mine) {
    for (const machine of blockedOn(s, ctx.machines)) {
      const b = blockers.get(machine.id) ?? { machine, sessions: 0 };
      b.sessions++;
      blockers.set(machine.id, b);
    }
  }
  return {
    blocking: reqs.filter((n) => n.req.blocking),
    questions: reqs.filter((n) => !n.req.blocking),
    alerts,
    finished,
    blockedMachines: [...blockers.values()],
    total: reqs.length + alerts.length + finished.length,
  };
}
