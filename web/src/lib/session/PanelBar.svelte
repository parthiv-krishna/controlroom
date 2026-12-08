<script lang="ts">
  // Below the transcript, one row: the todo list's summary ("Todo 4/4"), the schedules' ("1
  // schedule", the next run) and the running jobs (`JobsStrip`). The todo and schedules panels
  // open from their summary (or ⋯ › Schedules) and stay open per session; both start folded. The
  // row takes no space when there is nothing to show.
  import { useApp } from '../app/app.svelte';
  import { AC_WAITING } from '../model/attention';
  import { formatIn } from '../model/schedule';
  import type { FeedSession, SessionDetail } from '../protocol';
  import JobsStrip from './JobsStrip.svelte';
  import SchedulesPanel from './SchedulesPanel.svelte';
  import TodoPanel from './TodoPanel.svelte';

  let { s, detail }: { s: FeedSession; detail: SessionDetail | null } = $props();
  const app = useApp();
  const todoKey = $derived('todo:' + s.id);
  const schedKey = $derived('schedules:' + s.id);
  const schedules = $derived(app.client.feed.scheduleList.filter((x) => x.session_id === s.id));
  const todoOpen = $derived(app.view.panels[todoKey] ?? false);
  const schedOpen = $derived(app.view.panels[schedKey] ?? false);
  // Auto-continue is on by default: the todo summary shows once there are todos, or while it waits.
  const hasTodo = $derived(!!detail && (detail.todos.length > 0 || AC_WAITING.has(detail.auto_continue.status)));
  const counted = $derived(detail?.todos.filter((t) => t.status !== 'skipped') ?? []);
  const done = $derived(counted.filter((t) => t.status === 'done').length);
  /** The soonest enabled run. */
  const next = $derived(
    schedules.filter((x) => x.enabled && x.next_run !== null).sort((a, b) => (a.next_run ?? 0) - (b.next_run ?? 0))[0],
  );
  const running = $derived(detail?.jobs.some((j) => j.status === 'running') ?? false);
  const shown = $derived(hasTodo || schedules.length > 0 || schedOpen || running);
  const toggle = (key: string, open: boolean) => (app.view.panels[key] = !open);
</script>

{#if shown}
  <div class="bar" aria-label="Session panels">
    {#if hasTodo}
      <button class="sum" aria-expanded={todoOpen} aria-label="Todo, {done} of {counted.length} done" onclick={() => toggle(todoKey, todoOpen)}>
        <span class="fold" aria-hidden="true">{todoOpen ? '▾' : '▸'}</span><b>Todo</b><span class="muted">{done}/{counted.length}</span>
      </button>
    {/if}
    {#if schedules.length || schedOpen}
      <button class="sum" aria-expanded={schedOpen} aria-label="Schedules ({schedules.length})" data-schedules-summary onclick={() => toggle(schedKey, schedOpen)}>
        <span class="fold" aria-hidden="true">{schedOpen ? '▾' : '▸'}</span>
        <b>{schedules.length ? `${schedules.length} schedule${schedules.length === 1 ? '' : 's'}` : 'Schedules'}</b>
        {#if next?.next_run}<span class="muted" title="Next run">next {formatIn(next.next_run, next.timezone)}</span>{/if}
      </button>
    {/if}
    {#if detail && running}<JobsStrip {s} jobs={detail.jobs} />{/if}
  </div>
  {#if (todoOpen && hasTodo && detail) || schedOpen}
    <div class="panels">
      {#if todoOpen && hasTodo && detail}<TodoPanel {s} {detail} />{/if}
      {#if schedOpen}<SchedulesPanel {s} />{/if}
    </div>
  {/if}
{/if}

<style>
  .bar {
    flex: none; display: flex; align-items: center; gap: 4px 12px; flex-wrap: nowrap; overflow: hidden; min-width: 0;
    margin: 0 auto; max-width: 820px; width: calc(100% - 80px); padding: 4px 0 2px; border-top: 1px solid var(--line); font-size: 12.5px;
  }
  .sum {
    flex: none; display: inline-flex; align-items: center; gap: 6px; background: none; border: none; font: inherit; color: var(--fg);
    padding: 2px 6px 2px 2px; border-radius: 6px; cursor: pointer; white-space: nowrap;
  }
  .sum:hover, .sum[aria-expanded='true'] { background: var(--bg3); }
  .sum b { font-weight: 600; }
  .fold { color: var(--muted); font-size: 11px; }
  .bar > :global(.jobs) { flex: 1; min-width: 0; }
  .panels { flex: none; max-height: 42%; overflow-y: auto; }
  @media (max-width: 760px) { .bar { width: auto; margin: 0 12px; } }
</style>
