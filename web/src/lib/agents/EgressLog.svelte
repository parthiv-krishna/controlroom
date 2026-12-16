<script lang="ts">
  // An agent's egress log on its Agent page: what its egress proxy let through or refused, newest
  // first, a page at a time (Older loads the next). "Denied only" shows the refusals; Refresh reads
  // the newest page again (no live tail). A line counting refusals the egress didn't log spans the
  // table.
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

  /** Reads the newest page (`before` null) or the next older one. */
  async function load(before: UnixMillis | null) {
    loading = true;
    const filter: EgressLogFilter = deniedOnly ? 'denied' : 'all';
    try {
      const page = await app.client.request('agent.egress_log', { agent, before, limit: PAGE, filter });
      entries = before === null ? page.entries : [...entries, ...page.entries];
      next = page.next_before;
      error = null;
      loaded = true;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      loading = false;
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
</script>

<div class="bar">
  <label class="small check"><input type="checkbox" bind:checked={deniedOnly} /> Denied only</label>
  <span class="sp"></span>
  <button class="btn xs" aria-label="Refresh the egress log" disabled={!online || loading} onclick={() => load(null)}>Refresh</button>
</div>
{#if error}<div class="small bad-t" role="alert">{error}</div>{/if}
{#if loaded}
  <div class="scroll">
    <table class="log" aria-label="Egress log">
      <thead><tr><th>Time</th><th>Kind</th><th>Method</th><th>Host</th><th>Route</th><th>Path</th><th>Status</th><th>Decision</th><th>Reason</th></tr></thead>
      <tbody>
        {#each entries as e, i (i)}
          {#if e.kind === 'suppressed'}
            <tr class="denied" data-egress-entry="suppressed"><td title={new Date(e.ts).toLocaleString()}>{when(e.ts)}</td><td colspan="8" class="muted">{e.suppressed ?? 0} more denied, not logged</td></tr>
          {:else}
            <tr class:denied={e.decision === 'denied'} data-egress-entry={e.decision}>
              <td title={new Date(e.ts).toLocaleString()}>{when(e.ts)}</td>
              <td>{e.kind}</td>
              <td>{e.method ?? ''}</td>
              <td class="host">{e.host ?? ''}{#if e.port && e.port !== 80 && e.port !== 443}<span class="muted">:{e.port}</span>{/if}</td>
              <td>{e.route ?? ''}</td>
              <td class="path" title={e.path ?? undefined}>{e.path ?? ''}</td>
              <td>{e.status ?? ''}</td>
              <td class="decision">{e.decision}</td>
              <td class="reason" title={e.reason ?? undefined}>{e.reason ?? ''}</td>
            </tr>
          {/if}
        {:else}
          <tr><td colspan="9" class="muted">{deniedOnly ? 'Nothing denied' : 'Nothing logged'}</td></tr>
        {/each}
      </tbody>
    </table>
  </div>
  {#if next !== null}{@const before = next}<button class="btn xs older" disabled={!online || loading} onclick={() => load(before)}>Older</button>{/if}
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
  tr.denied .decision { color: var(--bad); font-weight: 600; }
  .older { align-self: flex-start; }
</style>
