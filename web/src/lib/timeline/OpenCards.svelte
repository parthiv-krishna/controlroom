<script lang="ts">
  // After the timeline's last row: the session's open requests and notices that have no item in
  // this timeline (a subagent's rolled up to its parent, or one the summary announced before its
  // item arrived). They scroll with the transcript; nothing here is pinned.
  import { openNotices, openRequests } from '../session/requests';
  import NoticeLine from '../session/NoticeLine.svelte';
  import RequestCard from '../session/RequestCard.svelte';
  import type { SessionSummary } from '../protocol';
  import type { Timeline } from '../state/timeline.svelte';
  import { useTimeline } from './context';

  let { s, timeline }: { s: SessionSummary; timeline: Timeline } = $props();
  const ctx = useTimeline();
  const requests = $derived(openRequests(s, timeline.requests).filter((r) => !timeline.requests.has(r.id)));
  const notices = $derived(openNotices(s, timeline.notices).filter((n) => !timeline.notices.has(n.item_id)));
</script>

{#each notices as n (n.item_id)}
  <div class="open" data-open="notice:{n.item_id}"><NoticeLine notice={n} {s} open={ctx.isOpen(n.item_id, false)} ontoggle={() => ctx.toggle(n.item_id, false)} /></div>
{/each}
{#each requests as r (r.id)}
  <div class="open" data-open="request:{r.id}"><RequestCard req={r} {s} /></div>
{/each}

<style>
  .open { padding: 7px 0; border-radius: 10px; transition: box-shadow 0.4s; }
  .open:global(.flash) { box-shadow: 0 0 0 3px color-mix(in srgb, var(--warn) 45%, transparent); }
</style>
