<script lang="ts">
  // An agent's session settings (its agent daemon's): idle stop and how long archived sessions
  // are kept. Named when there are two or more agents; shown while the agent runs.
  import { newOpId, useApp } from '../app/app.svelte';
  import type { DaemonSettings } from '../protocol';
  import Dropdown from '../ui/Dropdown.svelte';

  let { agent, named }: { agent: string; named: boolean } = $props();
  const app = useApp();
  const online = $derived(app.client.online);
  const running = $derived(app.client.feed.agents.get(agent)?.state === 'running');
  let server = $state<DaemonSettings | null>(null);
  $effect(() => {
    if (online && running) void app.client.call('settings.get', { agent }).then((r) => (server = r ?? null));
  });

  const IDLE = [1, 12, 24, 48, 168];
  const RETENTION: [string, number | null][] = [['forever', null], ['7 days', 7], ['30 days', 30], ['90 days', 90]];
  async function setServer(fields: { idle_timeout_h?: number; retention?: { delete_closed_after_days: number | null } }) {
    const r = await app.client.call('settings.set', { agent, op_id: newOpId(), ...fields });
    if (r) server = r;
  }
</script>

{#if server}
  {@const ds = server}
  <div class="settings small" data-server>
    {#if named}<b>{agent}</b>{/if}
    <span>Idle stop</span><Dropdown small label={named ? `Idle stop of ${agent}` : 'Idle stop'} value={String(ds.idle_timeout_h)} disabled={!online || !running} options={[...new Set([...IDLE, ds.idle_timeout_h])].sort((a, b) => a - b).map((h) => ({ value: String(h), label: `${h} h` }))} onchange={(v) => setServer({ idle_timeout_h: Number(v) })} />
    <span>Keep archived</span><Dropdown small label={named ? `Retention of ${agent}` : 'Retention'} value={String(ds.retention.delete_closed_after_days)} disabled={!online || !running} options={RETENTION.map(([label, d]) => ({ value: String(d), label }))} onchange={(v) => setServer({ retention: { delete_closed_after_days: v === 'null' ? null : Number(v) } })} />
  </div>
{/if}

<style>
  .settings { display: flex; align-items: center; gap: 6px 8px; flex-wrap: wrap; color: var(--muted); padding: 6px 0; }
  .settings b { color: var(--fg); margin-right: 4px; }
  .settings span:not(:first-of-type) { margin-left: 8px; }
</style>
