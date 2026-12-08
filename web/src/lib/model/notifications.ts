// What the notifications panel lists for a scope, one entry per session and thing: Needs you
// (a session's blocking requests), Questions (its non-blocking ones), Alerts (the agents' open warnings and errors and the sessions with a problem,
// one list newest first), Finished, plus machines that open sessions are blocked on.
// A subagent's request or notice is rolled up into its parent's `requests` or `notices` (with
// `origin_child`), so only top-level sessions are read, and each appears once.
import type { FeedSession, Machine, OpenNotice, Request } from '../protocol';
import { blockedOn } from './attention';
import { AC_WAITING } from './autocontinue';
import { inScope, type Ctx, type Scope } from './projects';
import { attentionOf, statusLabel } from './status';

/** A session's open requests of one tier, oldest first. */
export interface RequestNote {
  s: FeedSession;
  reqs: Request[];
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

/** The session's problem is only that auto-continue is paused (its panel-bar switch shows it). */
const pauseOnly = (s: FeedSession): boolean =>
  s.state !== 'failed' && s.state !== 'interrupted' && !!s.todo && AC_WAITING.has(s.todo.auto_continue);

/** What a session's problem is, in a few words (never its preview: that may repeat a notice). */
export function problemText(s: FeedSession): string {
  if (s.state === 'failed') return s.model_unreachable ? "Can't reach the model provider" : s.last_error ? `Failed: ${s.last_error}` : 'Failed';
  if (s.state === 'interrupted') return 'Interrupted';
  const ac = s.todo?.auto_continue;
  if (ac && AC_WAITING.has(ac)) return ac === 'budget' ? 'Auto-continue budget used' : `Auto-continue ${ac}`;
  return statusLabel(s);
}

/**
 * The notifications of a scope. `inView`: the session open on screen, whose paused auto-continue
 * isn't an alert (its switch is in view).
 */
export function notes(ctx: Ctx, scope: Scope, inView: string | null = null): Notes {
  const mine = ctx.sessions.filter((s) => s.state !== 'closed' && inScope(s, scope));
  const top = mine.filter((s) => isTopLevel(ctx, s));
  /** Per session, its pending requests of a tier; the session with the newest first. */
  const tier = (blocking: boolean): RequestNote[] =>
    top
      .map((s) => ({ s, reqs: s.requests.filter((r) => r.state === 'pending' && r.blocking === blocking).sort((a, b) => a.created_at - b.created_at) }))
      .filter((n) => n.reqs.length)
      .sort((a, b) => b.reqs.at(-1)!.created_at - a.reqs.at(-1)!.created_at);
  const blocking = tier(true);
  const questions = tier(false);
  const recent = (a: FeedSession, b: FeedSession) => b.updated_at - a.updated_at;
  const alerts: Alert[] = [
    ...top.flatMap((s) => s.notices.map((notice): Alert => ({ kind: 'notice', key: `${s.id}:${notice.item_id}`, s, at: notice.created_at, notice }))),
    ...mine.filter((s) => attentionOf(s) === 'problem' && !(s.id === inView && pauseOnly(s))).map((s): Alert => ({ kind: 'problem', key: `${s.id}:problem`, s, at: s.updated_at })),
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
    blocking,
    questions,
    alerts,
    finished,
    blockedMachines: [...blockers.values()],
    total: blocking.length + questions.length + alerts.length + finished.length,
  };
}
