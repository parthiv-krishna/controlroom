<script lang="ts">
  // The session pane. Above the transcript only the header (in the top bar on desktop, inline on
  // the phone) and the one attention line; below it the panel bar (todo, schedules, running jobs),
  // the queue, the composer and the terminal dock.
  import { useApp } from '../app/app.svelte';
  import type { FeedSession } from '../protocol';
  import Timeline from '../timeline/Timeline.svelte';
  import AttentionLine from './AttentionLine.svelte';
  import Composer from './Composer.svelte';
  import PanelBar from './PanelBar.svelte';
  import QueuePanel from './QueuePanel.svelte';
  import SessionHeader from './SessionHeader.svelte';
  import TerminalDock from '../term/TerminalDock.svelte';

  let { s, header = false }: { s: FeedSession; header?: boolean } = $props();
  const app = useApp();
  const detail = $derived(app.detail(s));
  const key = $derived(s.id);
  const machineName = (id: string) => app.client.feed.machines.get(id)?.name ?? id;
</script>

<div class="pane">
  {#if header}<div class="ph"><SessionHeader {s} {detail} /></div>{/if}
  <AttentionLine {s} {detail} />
  {#key key}<Timeline {s} />{/key}
  <PanelBar {s} {detail} />
  {#if detail?.queue.length || s.queue.paused || s.queue.send_now_pending}<QueuePanel {s} items={detail?.queue ?? []} />{/if}
  <Composer {s} />
  <TerminalDock session={s} {machineName} />
</div>

<style>
  .pane { display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--bg2); }
  .ph { padding: 6px 16px; }
</style>
