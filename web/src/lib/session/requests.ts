// A session's open requests and agent notices: the attention line counts them, the timeline
// shows them where they occur.
import type { SessionSummary, OpenNotice, Request } from '../protocol';
import type { ItemOf } from '../state/timeline.svelte';

/**
 * The session's open requests, oldest first: the summary's pending ones (its subagents' included)
 * and the timeline's, which may arrive first. A request the timeline already shows settled is
 * left out (the summary catches up).
 */
export function openRequests(s: SessionSummary, timeline: ReadonlyMap<string, Request>): Request[] {
  const open = new Map<string, Request>();
  for (const r of s.requests) if (r.state === 'pending' && (timeline.get(r.id)?.state ?? 'pending') === 'pending') open.set(r.id, r);
  for (const r of timeline.values()) if (r.state === 'pending' && !open.has(r.id)) open.set(r.id, r);
  return [...open.values()].sort((a, b) => a.created_at - b.created_at);
}

/**
 * The session's open agent notices, oldest first: the summary's (its subagents' included) and the
 * timeline's pinned ones not yet dismissed, which may arrive first. One the timeline already shows
 * dismissed is left out.
 */
export function openNotices(s: SessionSummary, timeline: ReadonlyMap<string, ItemOf<'notice'>>): OpenNotice[] {
  const open = new Map<string, OpenNotice>();
  for (const n of s.notices) if (!timeline.get(n.item_id)?.dismissed) open.set(n.item_id, n);
  for (const it of timeline.values()) {
    if (it.dismissed || open.has(it.id)) continue;
    open.set(it.id, { item_id: it.id, level: it.level, text: it.text, created_at: it.ts, origin_child: it.actor === 'root' ? null : it.actor });
  }
  return [...open.values()].sort((a, b) => a.created_at - b.created_at);
}
