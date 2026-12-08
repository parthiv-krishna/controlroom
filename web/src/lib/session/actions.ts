// Session actions shared by the attention line, the timeline, the todo panel and the
// notifications panel.
import { newOpId, onSession, type App } from '../app/app.svelte';
import type { AutoContinueInfo, FeedSession, OpenNotice } from '../protocol';

/** Dismisses an agent notice (a subagent's on the subagent). The agent isn't told. */
export function dismissNotice(app: App, s: FeedSession, notice: Pick<OpenNotice, 'item_id' | 'origin_child'>) {
  return app.client.call('notice.dismiss', { op_id: newOpId(), id: notice.origin_child ?? s.id, item_id: notice.item_id });
}

/** Turns auto-continue on (or resumes it), or off. */
export function setAutoContinue(app: App, s: FeedSession, on: boolean) {
  return app.client.call('session.update', { ...onSession(s), auto_continue: on });
}

/** Asks for a larger auto-continue budget (double the current one by default) and sets it. */
export async function raiseBudget(app: App, s: FeedSession, ac: AutoContinueInfo): Promise<void> {
  const v = await app.dialogs.ask({ title: 'Auto-continue budget', value: String(Math.max(1, ac.budget * 2)), hint: `${ac.runs_used} of ${ac.budget} runs used`, ok: 'Set budget' });
  const n = Number(v);
  if (v && Number.isInteger(n) && n > 0) await app.client.call('session.update', { ...onSession(s), auto_continue_budget: n });
}

/** The timeline item of a request or notice, if the session's timeline has it. */
function itemOf(app: App, s: FeedSession, target: { request: string } | { notice: string }): string | undefined {
  const timeline = app.client.sessions.get(s.id)?.timeline;
  if (!timeline) return undefined;
  if ('notice' in target) return timeline.get(target.notice) ? target.notice : undefined;
  return timeline.all().find((c) => c.item.kind === 'request' && c.item.request.id === target.request)?.id;
}

/**
 * Scrolls the open session's timeline to a request or notice, flashes it and focuses its first
 * control. One the timeline lacks (a subagent's, or not arrived yet) is among the open cards
 * after the timeline's rows.
 */
export function reveal(app: App, s: FeedSession, target: { request: string } | { notice: string }): void {
  const id = itemOf(app, s, target);
  if (id) {
    app.view.focusItem = { key: s.id, id, control: true };
    return;
  }
  const key = 'request' in target ? `request:${target.request}` : `notice:${target.notice}`;
  const el = document.querySelector<HTMLElement>(`[data-open="${CSS.escape(key)}"]`);
  if (!el) return;
  el.scrollIntoView({ block: 'center' });
  el.querySelector<HTMLElement>('button:not([disabled]), input, textarea')?.focus({ preventScroll: true });
  el.classList.add('flash');
  setTimeout(() => el.classList.remove('flash'), 1500);
}
