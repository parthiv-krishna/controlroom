<script lang="ts">
  // The agent's open warning or error notice (`notify_user`) as the transcript shows it: one line
  // (its level icon, the text, "more" when it doesn't fit or it has a detail) and Dismiss. Expanded,
  // the whole text and the detail.
  // A subagent's notice names the subagent and is dismissed there. The agent isn't told.
  import { useApp } from '../app/app.svelte';
  import { displayName } from '../model/filters';
  import type { SessionSummary, OpenNotice } from '../protocol';
  import Icon from '../ui/Icon.svelte';
  import Markdown from '../ui/Markdown.svelte';
  import { markdownLine } from '../ui/markdown';
  import { dismissNotice } from './actions';

  let { notice, s, open, ontoggle, detail = null }: { notice: OpenNotice; s: SessionSummary; open: boolean; ontoggle: () => void; detail?: string | null } = $props();
  const app = useApp();
  const child = $derived(notice.origin_child ? app.client.feed.sessions.get(notice.origin_child) : undefined);
  const level = $derived(notice.level === 'error' ? 'Error' : 'Warning');
  let line: HTMLElement | undefined = $state();
  /** The one-line text is cut off (or the text has more lines). */
  let long = $state(false);
  let busy = $state(false);

  $effect(() => {
    const el = line;
    if (!el) return;
    const check = () => (long = el.scrollWidth > el.clientWidth + 1 || notice.text.trim().includes('\n'));
    const ro = new ResizeObserver(check);
    ro.observe(el);
    check();
    return () => ro.disconnect();
  });

  async function dismiss() {
    busy = true;
    await dismissNotice(app, s, notice);
    busy = false;
  }
</script>

<div class="nl nl-{notice.level}" class:open data-notice={notice.item_id}>
  <span class="ic"><Icon name={notice.level === 'error' ? 'cross' : 'warn'} size={13} label={level} /></span>
  <div class="body">
    {#if notice.origin_child}
      <button class="from linkish" title="Open the subagent" onclick={() => app.open({ id: notice.origin_child! })}>{child ? displayName(child) : 'subagent'}</button>
    {/if}
    {#if open}
      <div class="full"><Markdown text={notice.text} /></div>
      {#if detail}<div class="detail" data-notice-detail>{detail}</div>{/if}
    {:else}
      <span class="t" bind:this={line}>{markdownLine(notice.text)}</span>
    {/if}
  </div>
  {#if long || open || detail}<button class="btn xs ghost" aria-expanded={open} aria-label={open ? `Show less of the ${level.toLowerCase()} notice` : `Show all of the ${level.toLowerCase()} notice`} onclick={ontoggle}>{open ? 'less' : 'more'}</button>{/if}
  <button class="btn xs ghost" aria-label="Dismiss {level.toLowerCase()} notice" disabled={!app.client.online || busy} onclick={dismiss}>Dismiss</button>
</div>

<style>
  .nl {
    display: flex; align-items: flex-start; gap: 8px; padding: 3px 4px 3px 10px; border-left: 3px solid var(--warn);
    border-radius: 0 6px 6px 0; background: color-mix(in srgb, var(--warn) 6%, transparent); font-size: 13.5px;
  }
  .nl-error { border-left-color: var(--bad); background: color-mix(in srgb, var(--bad) 6%, transparent); }
  .ic { color: var(--warn); padding-top: 4px; }
  .nl-error .ic { color: var(--bad); }
  .body { flex: 1; min-width: 0; display: flex; align-items: baseline; gap: 6px; padding: 1px 0; }
  .open .body { flex-direction: column; gap: 2px; }
  .t { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .full { min-width: 0; overflow-wrap: anywhere; }
  .detail { white-space: pre-wrap; border-left: 2px solid var(--line); padding-left: 10px; color: var(--muted); font-size: 13px; overflow-wrap: anywhere; }
  .from { flex: none; font-size: 12px; color: var(--muted); }
  .btn { flex: none; }
</style>
