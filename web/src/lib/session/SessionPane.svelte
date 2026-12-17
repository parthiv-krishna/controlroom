<script lang="ts">
  // The session pane. Above the transcript only the header (in the top bar on desktop, inline on
  // the phone) and the one attention line; below it the panel bar (todo, schedules), the queue,
  // while the session's agent wakes a line saying so (the one place it shows), the composer and,
  // once the agent has a terminal, the terminal dock.
  import { useApp } from '../app/app.svelte';
  import { namesAgents } from '../model/agents';
  import type { UiSessionSummary } from '../protocol';
  import TerminalDock from '../term/TerminalDock.svelte';
  import Timeline from '../timeline/Timeline.svelte';
  import AttentionLine from './AttentionLine.svelte';
  import Composer from './Composer.svelte';
  import PanelBar from './PanelBar.svelte';
  import QueuePanel from './QueuePanel.svelte';
  import SessionHeader from './SessionHeader.svelte';

  let { s, header = false }: { s: UiSessionSummary; header?: boolean } = $props();
  const app = useApp();
  const detail = $derived(app.detail(s));
  const key = $derived(s.id);
  const feed = app.client.feed;
  const waking = $derived(feed.agents.get(s.agent)?.state === 'waking');
</script>

<div class="pane">
  {#if header}<div class="ph"><SessionHeader {s} {detail} /></div>{/if}
  <AttentionLine {s} />
  {#key key}<Timeline {s} />{/key}
  <PanelBar {s} {detail} />
  {#if detail?.queue.length || s.queue.paused || s.queue.send_now_pending}<QueuePanel {s} items={detail?.queue ?? []} />{/if}
  {#if waking}<div class="waking small muted" role="status" data-waking>Waking {namesAgents(feed.agentList) ? s.agent : 'the agent'}…</div>{/if}
  <Composer {s} />
  <TerminalDock agent={s.agent} cwd={s.workdir} />
</div>

<style>
  .pane { display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--bg2); }
  .ph { padding: 6px 16px; }
  .waking { max-width: 900px; width: 100%; margin: 0 auto; padding: 6px 40px 0; }
  @media (max-width: 760px) {
    .waking { padding: 6px 12px 0; }
  }
</style>
