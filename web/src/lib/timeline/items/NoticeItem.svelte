<script lang="ts">
  // A notice from the agent, an extension or the agent daemon (status lines, notifications).
  // Repeats of the same notice are folded into the first one, with a count. The agent's open
  // warning or error shows compact, as one line with "more" and Dismiss (`NoticeLine`); once
  // dismissed it shows in full, with the dismissing device in its tooltip. A daemon's notice with
  // a detail (an automatic restart of the agent) is one line that opens the detail on click.
  import { useApp } from '../../app/app.svelte';
  import NoticeLine from '../../session/NoticeLine.svelte';
  import type { ItemOf } from '../../state/timeline.svelte';
  import Markdown from '../../ui/Markdown.svelte';
  import { useTimeline } from '../context';

  let { item }: { item: ItemOf<'notice'> } = $props();
  const ctx = useTimeline();
  const app = useApp();
  const repeats = $derived(ctx.timeline.repeats.get(item.id) ?? 1);
  const ICON = { info: 'ℹ', warning: '⚠', error: '✕', unknown: 'ℹ' } as const;
  const open = $derived(!!item.pinned && !item.dismissed);
  const expanded = $derived(ctx.isOpen(item.id, false));
  const by = $derived(item.dismissed?.by);
  const byLabel = $derived(by ? (app.client.feed.devices.get(by.device_id)?.label ?? by.label) : null);
</script>

{#if open && (item.level === 'warning' || item.level === 'error')}
  <NoticeLine
    notice={{ item_id: item.id, level: item.level, text: item.text, created_at: item.ts, origin_child: item.actor === 'root' ? null : item.actor }}
    s={ctx.s}
    detail={item.detail ?? null}
    open={expanded}
    ontoggle={() => ctx.toggle(item.id, false)}
  />
{:else if item.detail}
  <div class="notice n-{item.level}" data-notice-detail>
    <button class="head" aria-expanded={expanded} aria-label="{item.text}: {expanded ? 'hide' : 'show'} details" onclick={() => ctx.toggle(item.id, false)}>
      <span class="ic" aria-hidden="true">{ICON[item.level]}</span><span class="t">{item.text}</span>
    </button>
    {#if expanded}<div class="detail">{item.detail}</div>{/if}
  </div>
{:else}
  <div class="notice n-{item.level}" title={item.dismissed ? (byLabel ? `Dismissed on ${byLabel}` : 'Dismissed') : undefined}>
    <span class="ic" aria-hidden="true">{ICON[item.level]}</span>
    <Markdown text={item.text} inline />
    {#if repeats > 1}<span class="n" title="Shown {repeats} times">×{repeats}</span>{/if}
  </div>
{/if}

<style>
  .notice { display: flex; gap: 8px; align-items: baseline; font-size: 13px; color: var(--muted); flex-wrap: wrap; }
  .n-warning .ic { color: var(--warn); }
  .n-error { color: var(--bad); }
  .n { font-size: 11.5px; }
  .head { display: inline-flex; align-items: baseline; gap: 8px; max-width: 100%; background: none; border: none; padding: 0; font: inherit; color: inherit; cursor: pointer; text-align: left; }
  .head:hover { color: var(--fg); }
  .detail { flex-basis: 100%; white-space: pre-wrap; border-left: 2px solid var(--line); padding-left: 10px; overflow-wrap: anywhere; }
</style>
