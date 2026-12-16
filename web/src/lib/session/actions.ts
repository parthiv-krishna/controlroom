// Session actions shared by the attention line, the timeline, the panel bar, the todo panel and
// the notifications panel.
import { newOpId, onSession, type App } from '../app/app.svelte';
import type { AutoContinueInfo, SessionSummary, OpenNotice } from '../protocol';

/** Dismisses an agent notice (a subagent's on the subagent). The agent isn't told. */
export function dismissNotice(app: App, s: SessionSummary, notice: Pick<OpenNotice, 'item_id' | 'origin_child'>) {
  return app.client.call('notice.dismiss', { op_id: newOpId(), id: notice.origin_child ?? s.id, item_id: notice.item_id });
}

/** Turns auto-continue on (or resumes a pause with a fresh budget), or off. */
export function setAutoContinue(app: App, s: SessionSummary, on: boolean) {
  return app.client.call('session.update', { ...onSession(s), auto_continue: on });
}

/** Asks for the auto-continue budget (runs before it pauses) and sets it. */
export async function setBudget(app: App, s: SessionSummary, ac: AutoContinueInfo): Promise<void> {
  const v = await app.dialogs.ask({ title: 'Auto-continue budget', value: String(Math.max(1, ac.budget)), hint: `${ac.runs_used} of ${ac.budget} runs used`, ok: 'Set budget' });
  const n = Number(v);
  if (v && Number.isInteger(n) && n > 0) await app.client.call('session.update', { ...onSession(s), auto_continue_budget: n });
}

/**
 * Opens a session's request or notice where it occurs in the timeline: scrolled to, flashed, its
 * first control focused (the timeline resolves it once it has loaded).
 */
export function reveal(app: App, s: SessionSummary, target: { request: string } | { notice: string }): void {
  app.view.focusItem = 'request' in target ? { key: s.id, id: target.request, kind: 'request', control: true } : { key: s.id, id: target.notice, kind: 'notice', control: true };
}
