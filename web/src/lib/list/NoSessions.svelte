<script lang="ts">
  // The session list while there are no sessions at all (a fresh deployment): "No sessions yet".
  // With one agent, New session and a line naming the agent with its state dot (and that it sleeps
  // until a session starts); a problem keeping it from taking calls is the filter bar's line. With
  // two or more, each agent (its header, as in the list's sections) with its own New session. For
  // an admin, a link to Settings › Agents (agents are declared, not created here).
  import AgentDot from '../agents/AgentDot.svelte';
  import AgentMenu from '../agents/AgentMenu.svelte';
  import { useApp } from '../app/app.svelte';
  import { agentDetail, asleepNote } from '../model/agents';

  const app = useApp();
  const agents = $derived(app.client.feed.agentList);
</script>

<div class="none" data-no-sessions>
  <b>No sessions yet</b>
  {#if agents.length === 1}
    {@const a = agents[0]}
    {@const note = asleepNote(a)}
    <button class="btn primary" onclick={() => app.newSession()}>New session</button>
    <div class="agent small" data-agent={a.name} title={agentDetail(a)}>
      <AgentDot agent={a} /><span class="nm">{a.name}</span>{#if note}<span class="muted">{note}</span>{/if}
    </div>
  {:else}
    {#each agents as a (a.name)}
      <div class="row" data-agent={a.name}>
        <AgentMenu agent={a} />
        <span class="sp"></span>
        <button class="btn sm" aria-label="New session on {a.name}" onclick={() => app.newSession({ agent: a.name })}>New session</button>
      </div>
    {/each}
  {/if}
  {#if app.admin}<button class="linkish settings" aria-label="Open Settings, Agents" onclick={() => app.openSettings('agents')}>Settings › Agents</button>{/if}
</div>

<style>
  .none { display: flex; flex-direction: column; align-items: flex-start; gap: 10px; padding: 32px 12px 24px; }
  .none > b { font-weight: 600; }
  .agent { display: flex; align-items: center; gap: 7px; min-width: 0; max-width: 100%; }
  .nm { font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .agent .muted { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  .row { display: flex; align-items: center; gap: 8px; align-self: stretch; min-width: 0; }
  .settings { margin-top: 4px; font-size: 12px; color: var(--muted); }
  .settings:hover { color: var(--fg); }
</style>
