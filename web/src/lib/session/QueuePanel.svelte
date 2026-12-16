<script lang="ts">
  // The queue: items in send order (an item being handed over shows "sending" and stays until the
  // agent has it), send now, reorder, edit, remove; auto-send; a paused queue resumes. A send-now
  // waiting for a safe point says so in the header. While the session's agent doesn't run nothing
  // is sent: no "sending" and no Send now.
  import { useApp } from '../app/app.svelte';
  import { onSession } from '../app/app.svelte';
  import { isCached } from '../model/agents';
  import { contentText, textContent } from '../model/misc';
  import type { SessionSummary, QueueItem } from '../protocol';

  let { s, items }: { s: SessionSummary; items: QueueItem[] } = $props();
  const app = useApp();
  const online = $derived(app.client.online);
  const feed = app.client.feed;
  const cached = $derived(isCached(feed.agents.get(feed.sessions.get(s.id)?.agent ?? '')));

  async function edit(q: QueueItem) {
    const text = await app.dialogs.ask({ title: 'Edit queued message', value: contentText(q.content), multiline: true, ok: 'Save' });
    if (text) await app.client.call('queue.edit', { ...onSession(s), queue_id: q.id, content: textContent(text) });
  }
  const reorder = (q: QueueItem, to_index: number) => app.client.call('queue.reorder', { ...onSession(s), queue_id: q.id, to_index });
</script>

<div class="queue" class:one={items.length === 1} aria-label="Queue">
  <div class="qh">
    <b>Queue</b> <span class="muted">({s.queue.len})</span>
    {#if s.queue.send_now_pending && !cached}<span class="pending"><span class="spin"></span> sending after this step</span>{/if}
    {#if s.queue.paused}<span class="paused">paused</span><button class="btn xs primary" disabled={!online} onclick={() => app.client.call('queue.resume', onSession(s))}>Resume</button>{/if}
    <label class="auto" title="Send next when a turn ends">
      <input type="checkbox" checked={s.queue.auto_send} disabled={!online} onchange={(e) => app.client.call('session.update', { ...onSession(s), auto_send: e.currentTarget.checked })} /> Auto-send
    </label>
  </div>
  {#each items as q, i (q.id)}
    <div class="item" class:sending={q.sending && !cached}>
      <span class="i">{i + 1}</span>
      <span class="text" title={contentText(q.content)}>{contentText(q.content)}</span>
      {#if q.origin.kind === 'schedule'}<span class="chip">schedule: {q.origin.name}</span>{/if}
      {#if q.sending && !cached}
        <span class="chip sendchip" title="Sending"><span class="spin"></span> sending</span>
      {:else}
        <span class="ra">
        {#if !cached}<button class="btn xs" disabled={!online} onclick={() => app.client.call('queue.send_now', { ...onSession(s), queue_id: q.id })}>⚡ Send now</button>{/if}
        <button class="btn xs ghost" title="Move up" aria-label="Move up" disabled={!online || i === 0} onclick={() => reorder(q, i - 1)}>↑</button>
        <button class="btn xs ghost" title="Move down" aria-label="Move down" disabled={!online || i === items.length - 1} onclick={() => reorder(q, i + 1)}>↓</button>
        <button class="btn xs ghost" title="Edit" aria-label="Edit" disabled={!online} onclick={() => edit(q)}>✎</button>
        <button class="btn xs ghost" title="Remove" aria-label="Remove" disabled={!online} onclick={() => app.client.call('queue.remove', { ...onSession(s), queue_id: q.id })}>✕</button>
        </span>
      {/if}
    </div>
  {/each}
</div>

<style>
  .queue { margin: 0 auto; max-width: 820px; width: calc(100% - 80px); background: var(--bg3); border-radius: 8px 8px 0 0; padding: 6px 10px; font-size: 13px; }
  .qh { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; padding-bottom: 4px; }
  .paused { color: var(--bad); font-size: 12px; }
  .pending { color: var(--info); font-size: 12px; display: inline-flex; align-items: center; gap: 5px; }
  .auto { margin-left: auto; display: inline-flex; align-items: center; gap: 5px; font-size: 12px; color: var(--muted); cursor: pointer; }
  .item { display: flex; gap: 6px; align-items: center; padding: 3px 0; border-top: 1px solid var(--line); }
  .item.sending { color: var(--info); }
  .i { color: var(--muted); width: 16px; }
  .text { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sendchip { color: var(--info); border-color: color-mix(in srgb, var(--info) 40%, var(--line)); }
  /* Row actions show on hover (or focus); a single item keeps them. */
  .ra { display: inline-flex; gap: 4px; visibility: hidden; }
  .item:hover .ra, .item:focus-within .ra, .one .ra { visibility: visible; }
  @media (hover: none) { .ra { visibility: visible; } }
  @media (max-width: 760px) { .queue { width: auto; margin: 0 12px; } }
</style>
