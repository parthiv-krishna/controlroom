<script lang="ts">
  // Settings › Agents: the declared agents, each with its state and a waiting update; a row opens
  // the agent's page. For an admin, a line saying where agents come from (there is no New agent).
  import AgentDot from '../agents/AgentDot.svelte';
  import { useApp } from '../app/app.svelte';
  import { STATE_LABELS, agentDetail } from '../model/agents';

  const app = useApp();
  const agents = $derived(app.client.feed.agentList);
</script>

{#each agents as a (a.name)}
  <button class="row" data-agent={a.name} aria-label="Open the page of {a.name} ({STATE_LABELS[a.state]}{a.config_changed ? ', Update waiting' : ''})" onclick={() => app.openAgent(a.name)}>
    <AgentDot agent={a} /><b>{a.name}</b>
    <span class="state" title={agentDetail(a)}>{STATE_LABELS[a.state]}</span>
    {#if a.config_changed}<span class="small muted">Update waiting</span>{/if}
    <span class="sp"></span><span class="muted" aria-hidden="true">›</span>
  </button>
{:else}
  <div class="small muted" data-no-agent>{app.admin ? "Declare an agent in the server's NixOS configuration" : 'No agents shared with you'}</div>
{/each}
{#if app.admin && agents.length}<div class="small muted declared" data-declared>Agents are declared in the server's NixOS configuration.</div>{/if}

<style>
  .row { display: flex; align-items: center; gap: 10px; padding: 10px 4px; border: none; border-bottom: 1px solid var(--line); background: none; font: inherit; color: var(--fg); cursor: pointer; text-align: left; }
  .row:hover { background: var(--hover); }
  .state { font-size: 12.5px; color: var(--muted); }
  .declared { padding: 10px 4px 0; }
</style>
