<script lang="ts">
  // An agent's egress log on its Agent page: what its egress proxy let through or refused, newest
  // first, a page at a time (Older loads the next). "Denied only" shows the refusals; Refresh reads
  // the newest page again (no live tail). A line counting refusals the egress didn't log spans the
  // table. Refused lines are tinted. A phone lists each line in two: when, the method and the
  // host; then the decision with its reason, or the status and route.
  import { useApp } from '../app/app.svelte';
  import type { EgressLogEntry, EgressLogFilter, UnixMillis } from '../protocol';

  let { agent }: { agent: string } = $props();
  const app = useApp();
  const online = $derived(app.client.online);
  const PAGE = 100;

  let deniedOnly = $state(false);
  let entries = $state<EgressLogEntry[]>([]);
  let next = $state<UnixMillis | null>(null);
  let loading = $state(false);
  let loaded = $state(false);
  let error = $state<string | null>(null);
  /** The last load asked for: a reply to an earlier one (another filter or agent) is dropped. */
  let generation = 0;

  /** Reads the newest page (`before` null) or the next older one. */
  async function load(before: UnixMillis | null) {
    const mine = ++generation;
    loading = true;
    const filter: EgressLogFilter = deniedOnly ? 'denied' : 'all';
    try {
      const page = await app.client.request('agent.egress_log', { agent, before, limit: PAGE, filter });
      if (mine !== generation) return;
      entries = before === null ? page.entries : [...entries, ...page.entries];
      next = page.next_before;
      error = null;
      loaded = true;
    } catch (e) {
      if (mine === generation) error = e instanceof Error ? e.message : String(e);
    } finally {
      if (mine === generation) loading = false;
    }
  }
  $effect(() => {
    void deniedOnly;
    void agent;
    if (online) void load(null);
  });

  const pad = (n: number) => String(n).padStart(2, '0');
  /** The time of day, with the date when it isn't today. */
  function when(ts: number): string {
    const d = new Date(ts);
    const time = `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
    return d.toDateString() === new Date().toDateString() ? time : `${d.getMonth() + 1}/${d.getDate()} ${time}`;
  }
  const suppressedText = (e: EgressLogEntry) => `${e.suppressed ?? 0} more denied, not logged`;
  const empty = $derived(deniedOnly ? 'Nothing denied' : 'Nothing logged');
</script>

{#snippet time(e: EgressLogEntry)}<time datetime={new Date(e.ts).toISOString()} title={new Date(e.ts).toLocaleString()}>{when(e.ts)}</time>{/snippet}
{#snippet host(e: EgressLogEntry)}{e.host ?? ''}{#if e.port && e.port !== 80 && e.port !== 443}<span class="muted">:{e.port}</span>{/if}{/snippet}

<div class="bar">
  <label class="small check"><input type="checkbox" bind:checked={deniedOnly} /> Denied only</label>
  <span class="sp"></span>
  <button class="btn xs" aria-label="Refresh the egress log" disabled={!online || loading} onclick={() => load(null)}>Refresh</button>
</div>
{#if error}<div class="small bad-t" role="alert">{error}</div>{/if}
{#if loaded}
  {#if app.desk}
    <div class="scroll">
      <table class="log" aria-label="Egress log">
        <thead><tr><th>Time</th><th>Kind</th><th>Method</th><th>Host</th><th>Route</th><th>Path</th><th>Status</th><th>Decision</th><th>Reason</th></tr></thead>
        <tbody>
          {#each entries as e, i (i)}
            {#if e.kind === 'suppressed'}
              <tr class="denied" data-egress-entry="suppressed"><td>{@render time(e)}</td><td colspan="8" class="muted">{suppressedText(e)}</td></tr>
            {:else}
              <tr class:denied={e.decision === 'denied'} data-egress-entry={e.decision}>
                <td>{@render time(e)}</td>
                <td>{e.kind}</td>
                <td>{e.method ?? ''}</td>
                <td class="host">{@render host(e)}</td>
                <td>{e.route ?? ''}</td>
                <td class="path" title={e.path ?? undefined}>{e.path ?? ''}</td>
                <td>{e.status ?? ''}</td>
                <td class="decision">{e.decision}</td>
                <td class="reason" title={e.reason ?? undefined}>{e.reason ?? ''}</td>
              </tr>
            {/if}
          {:else}
            <tr><td colspan="9" class="muted">{empty}</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else}
    <ul class="lines" aria-label="Egress log">
      {#each entries as e, i (i)}
        {#if e.kind === 'suppressed'}
          <li class="denied" data-egress-entry="suppressed"><span class="l1">{@render time(e)}</span><span class="l2">{suppressedText(e)}</span></li>
        {:else}
          <li class:denied={e.decision === 'denied'} data-egress-entry={e.decision}>
            <span class="l1">{@render time(e)}<span>{e.method ?? e.kind}</span><span class="host">{@render host(e)}</span>{#if e.path}<span class="path">{e.path}</span>{/if}</span>
            <span class="l2"><span class="decision">{e.decision}</span>{#if e.reason}<span class="reason">{e.reason}</span>{/if}{#if e.status}<span>{e.status}</span>{/if}{#if e.route}<span>{e.route}</span>{/if}</span>
          </li>
        {/if}
      {:else}
        <li class="muted">{empty}</li>
      {/each}
    </ul>
  {/if}
  {#if next !== null}{@const before = next}<button class="btn xs older" aria-label="Older egress log entries" disabled={!online || loading} onclick={() => load(before)}>Older</button>{/if}
{:else if !error}
  <div class="small muted">{online ? 'Loading…' : 'Not connected'}</div>
{/if}

<style>
  .bar { display: flex; align-items: center; gap: 8px; }
  .check { display: inline-flex; align-items: center; gap: 6px; }
  .scroll { overflow-x: auto; border: 1px solid var(--line); border-radius: 8px; }
  .log { border-collapse: collapse; width: 100%; font-size: 12px; font-variant-numeric: tabular-nums; }
  th { text-align: left; font-weight: 600; color: var(--muted); padding: 5px 8px; border-bottom: 1px solid var(--line); white-space: nowrap; }
  td { padding: 4px 8px; border-bottom: 1px solid var(--line); white-space: nowrap; vertical-align: baseline; }
  tbody tr:last-child td { border-bottom: none; }
  .host, .path { font-family: var(--mono); font-size: 11.5px; }
  .path, .reason { max-width: 260px; overflow: hidden; text-overflow: ellipsis; }
  .denied { background: color-mix(in srgb, var(--bad) 9%, transparent); }
  .denied .decision { color: var(--bad); font-weight: 600; }
  .lines { list-style: none; margin: 0; padding: 0; border: 1px solid var(--line); border-radius: 8px; font-size: 12.5px; font-variant-numeric: tabular-nums; }
  .lines li { display: flex; flex-direction: column; gap: 2px; padding: 6px 10px; border-bottom: 1px solid var(--line); min-width: 0; }
  .lines li:last-child { border-bottom: none; }
  .l1, .l2 { display: flex; gap: 8px; align-items: baseline; min-width: 0; white-space: nowrap; }
  .l1 .host, .l1 .path, .l2 .reason { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .l1 .path { flex: 1; color: var(--muted); }
  .l2 { color: var(--muted); }
  .l2 .decision { color: var(--fg); }
  .lines .denied .l2, .lines .denied .l2 .decision { color: var(--bad); }
  .older { align-self: flex-start; }
</style>
