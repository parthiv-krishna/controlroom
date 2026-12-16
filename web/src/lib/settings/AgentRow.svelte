<script lang="ts">
  // One agent in Settings › General: its name, its state (a changed configuration waiting for a
  // safe point, a failure's reason in the tooltip), Start, Stop and Restart, and, while it runs,
  // its agent daemon's doctor report.
  import { useApp } from '../app/app.svelte';
  import { agentDetail } from '../model/agents';
  import type { Agent, DoctorReport } from '../protocol';
  import DoctorView from './DoctorView.svelte';

  let { agent }: { agent: Agent } = $props();
  const app = useApp();
  const online = $derived(app.client.online);
  const STATES: Record<Agent['state'], string> = { stopped: 'Stopped', starting: 'Starting', running: 'Running', failed: 'Failed', unknown: 'Unknown' };
  let doctor = $state<DoctorReport | null>(null);
  $effect(() => {
    if (online && agent.state === 'running') void app.client.call('doctor.report', { agent: agent.name }).then((r) => (doctor = r ?? null));
  });
  const act = (method: 'agent.start' | 'agent.stop' | 'agent.restart') => app.client.call(method, { agent: agent.name });
</script>

<div class="agent" data-agent={agent.name}>
  <div class="row">
    <b>{agent.name}</b>
    <span class="state {agent.state}" title={agentDetail(agent)}>{STATES[agent.state]}</span>
    {#if agent.config_changed}<span class="small muted" title="Its configuration changed: it restarts once no session is busy">Update waiting</span>{/if}
    <span class="sp"></span>
    {#if agent.state === 'stopped' || agent.state === 'failed'}<button class="btn sm" aria-label="Start {agent.name}" disabled={!online} onclick={() => act('agent.start')}>Start</button>{/if}
    {#if agent.state !== 'stopped'}<button class="btn sm" aria-label="Stop {agent.name}" disabled={!online} onclick={() => act('agent.stop')}>Stop</button>{/if}
    {#if agent.state !== 'stopped'}<button class="btn sm" aria-label="Restart {agent.name}" disabled={!online} onclick={() => act('agent.restart')}>Restart</button>{/if}
  </div>
  {#if agent.state === 'running' && doctor}<DoctorView {doctor} />{/if}
</div>

<style>
  .agent { display: flex; flex-direction: column; gap: 4px; padding: 8px 0; border-bottom: 1px solid var(--line); }
  .row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .sp { flex: 1; }
  .state { font-size: 12.5px; color: var(--muted); }
  .state.running { color: var(--ok); }
  .state.failed { color: var(--bad); }
</style>
