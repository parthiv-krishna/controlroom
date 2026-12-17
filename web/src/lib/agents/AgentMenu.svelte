<script lang="ts">
  // An agent's group header in the session list: its state dot and name, which open a popover with
  // its state (a failure's reason), a waiting update, Start (stopped), Wake (sleeping) or Stop and
  // Restart, and its Agent page. Its state shows here only: the rows below it don't repeat it. While
  // it wakes only its dot says so: the open session's "Waking …" line is where that shows.
  import { useApp } from '../app/app.svelte';
  import { ACTION_LABELS, STATE_LABELS, agentActions, agentDetail, type AgentAction } from '../model/agents';
  import type { Agent } from '../protocol';
  import { dismissable, fitInView } from '../ui/actions';
  import AgentDot from './AgentDot.svelte';

  let { agent }: { agent: Agent } = $props();
  const app = useApp();
  const online = $derived(app.client.online);
  let open = $state(false);
  let anchor: HTMLElement | undefined = $state();
  function act(action: AgentAction) {
    open = false;
    void app.agentAction(agent.name, action);
  }
  function page() {
    open = false;
    app.openAgent(agent.name);
  }
</script>

<span class="am">
  <button bind:this={anchor} class="name" aria-label="Agent {agent.name}: {STATE_LABELS[agent.state]}" aria-haspopup="dialog" aria-expanded={open} title={agentDetail(agent)} onclick={() => (open = !open)}>
    <AgentDot {agent} /><span class="nm">{agent.name}</span>
  </button>
  {#if agent.state !== 'running' && agent.state !== 'waking'}<span class="state" data-agent-state>{STATE_LABELS[agent.state]}</span>{/if}
  {#if open}
    <div class="pop" role="dialog" aria-label="Agent {agent.name}" use:dismissable={{ close: () => (open = false), anchor }} use:fitInView>
      <div class="st"><AgentDot {agent} /><b>{STATE_LABELS[agent.state]}</b></div>
      {#if agent.state === 'failed' && agent.error}<div class="small muted why">{agent.error}</div>{/if}
      {#if agent.config_changed}<div class="small muted" title="Its configuration changed: it restarts once no session is busy">Update waiting</div>{/if}
      <div class="acts">
        {#each agentActions(agent) as a (a)}
          <button class="btn xs" aria-label="{ACTION_LABELS[a]} {agent.name}" disabled={!online} onclick={() => act(a)}>{ACTION_LABELS[a]}</button>
        {/each}
        <span class="sp"></span>
        <button class="btn xs ghost" aria-label="Open the page of {agent.name}" onclick={page}>Agent page</button>
      </div>
    </div>
  {/if}
</span>

<style>
  .am { position: relative; display: inline-flex; align-items: center; gap: 8px; min-width: 0; }
  .name { display: inline-flex; align-items: center; gap: 7px; min-width: 0; background: none; border: none; padding: 2px 4px; border-radius: 6px; font: inherit; font-weight: 600; color: var(--fg); cursor: pointer; }
  .name:hover, .name[aria-expanded='true'] { background: var(--bg3); }
  .nm { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .state { font-size: 12px; color: var(--muted); white-space: nowrap; }
  .pop {
    position: absolute; z-index: 60; top: calc(100% + 4px); left: 0; min-width: 230px; display: flex; flex-direction: column; gap: 6px;
    background: var(--bg2); border: 1px solid var(--line); border-radius: 10px; box-shadow: var(--shadow); padding: 10px 12px; font-weight: 400; cursor: default;
  }
  .st { display: flex; align-items: center; gap: 7px; font-size: 13px; }
  .why { overflow-wrap: anywhere; }
  .acts { display: flex; align-items: center; gap: 6px; margin-top: 2px; }
</style>
