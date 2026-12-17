<script lang="ts">
  // One timeline item: picks the component for its kind and adds what every item has: a details
  // button in the right gutter (its time and `#seq` range; opens its raw records), shown on hover
  // or focus, or on a touch screen once the item is tapped.
  import type { ItemCell } from '../state/timeline.svelte';
  import { useTimeline } from './context';
  import CompactionItem from './items/CompactionItem.svelte';
  import ErrorItem from './items/ErrorItem.svelte';
  import EventItem from './items/EventItem.svelte';
  import MessageItem from './items/MessageItem.svelte';
  import NoticeItem from './items/NoticeItem.svelte';
  import RequestItem from './items/RequestItem.svelte';
  import RetryItem from './items/RetryItem.svelte';
  import RunItem from './items/RunItem.svelte';
  import SessionInfoItem from './items/SessionInfoItem.svelte';
  import ThinkingItem from './items/ThinkingItem.svelte';
  import TodoItem from './items/TodoItem.svelte';
  import ToolCallItem from './items/ToolCallItem.svelte';

  let { cell, depth = 0 }: { cell: ItemCell; depth?: number } = $props();
  const ctx = useTimeline();
  const it = $derived(cell.item);
  const event = $derived(ctx.timeline.events.get(cell.id));
  const seqLabel = $derived(it.seq_from === it.seq_to ? `#${it.seq_from}` : `#${it.seq_from}–${it.seq_to}`);
  const details = $derived(`Raw records ${seqLabel} · ${new Date(it.ts).toLocaleString()}`);

  /** A tap outside the item's own controls selects it (touch screens show its details button then). */
  function select(e: MouseEvent) {
    if ((e.target as Element).closest('button, a, input, textarea, select, label, summary, [role="button"]')) return;
    e.stopPropagation();
    ctx.activate(ctx.active === it.id ? null : it.id);
  }
</script>

<!-- Keyboard users reach the details button with Tab. -->
<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="item k-{it.kind}" class:active={ctx.active === it.id} data-item={it.id} data-kind={it.kind} onclick={select}>
  {#if it.kind === 'run'}<RunItem item={it} />
  {:else if it.kind === 'message'}{#if event}<EventItem item={it} origin={event} />{:else}<MessageItem item={it} />{/if}
  {:else if it.kind === 'thinking'}<ThinkingItem item={it} />
  {:else if it.kind === 'tool_call'}<ToolCallItem item={it} {depth} />
  {:else if it.kind === 'request'}<RequestItem item={it} />
  {:else if it.kind === 'compaction'}<CompactionItem item={it} />
  {:else if it.kind === 'retry'}<RetryItem item={it} />
  {:else if it.kind === 'notice'}<NoticeItem item={it} />
  {:else if it.kind === 'error'}<ErrorItem item={it} />
  {:else if it.kind === 'session_info'}<SessionInfoItem item={it} />
  {:else if it.kind === 'todo'}<TodoItem item={it} />{/if}
  <button class="more" title={details} aria-label={details} onclick={() => ctx.showRaw(it)}>⋯</button>
</div>

<style>
  .item { position: relative; border-radius: 8px; transition: background 0.4s; }
  .item:global(.flash) { background: color-mix(in srgb, var(--warn) 18%, transparent); }
  /* In the right gutter (the timeline's side padding), never over the item's text. */
  .more {
    position: absolute; top: 0; left: 100%; margin-left: 2px; width: 18px; text-align: center; opacity: 0; background: none; border: none; padding: 0;
    font-size: 13px; line-height: 1.4; color: var(--muted); cursor: pointer; z-index: 1;
  }
  /* The innermost hovered item only (a nested tool call, not also its parent). */
  .item:hover:not(:has(.item:hover)) > .more, .more:focus-visible, .item.active > .more { opacity: 1; }
  .more:hover { color: var(--fg); }
  /* Touch screens: a tap selects the item instead (a tap also leaves a sticky :hover behind). */
  @media (hover: none) { .item:not(.active):hover > .more:not(:focus-visible) { opacity: 0; } }
</style>
