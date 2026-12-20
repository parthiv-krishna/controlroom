<script lang="ts">
  // An agent's page (#/a/<agent>), in place of the session (a full screen with ‹ back on phones):
  // its name, state (a failure's reason, a waiting update), memory, vCPUs and when it sleeps
  // (read-only, from its Nix file; never while a terminal is open), and Start, Wake, or Stop and
  // Restart; who it is shared with (when it may have more than one user); what else its Nix file
  // declares (the model accounts it may use, those not set up in Settings › Models marked for an
  // admin, its routes, the hosts it may reach); while it runs, its session
  // settings and its daemon's checks; and its egress log.
  // "Terminal" opens a shell in its VM (in the home directory; it wakes a sleeping agent); its
  // terminals dock below the page.
  import { useApp } from '../app/app.svelte';
  import { ACTION_LABELS, STATE_LABELS, agentActions, agentDetail, asleep, idleStopLabel, sharedWith, unsetAccounts } from '../model/agents';
  import type { DoctorReport } from '../protocol';
  import DoctorView from '../settings/DoctorView.svelte';
  import ServerSessions from '../settings/ServerSessions.svelte';
  import Icon from '../ui/Icon.svelte';
  import TerminalDock from '../term/TerminalDock.svelte';
  import AgentDot from './AgentDot.svelte';
  import EgressLog from './EgressLog.svelte';

  let { name }: { name: string } = $props();
  const app = useApp();
  const online = $derived(app.client.online);
  const agent = $derived(app.client.feed.agents.get(name));
  // Which of its accounts aren't set up (an admin's to see and fix): known once the models
  // catalog arrived.
  $effect(() => {
    if (app.admin) app.catalog.ensure();
  });
  const unset = $derived(app.admin && agent && app.catalog.ready ? unsetAccounts(agent, app.catalog.providers) : []);
  let doctor = $state<DoctorReport | null>(null);
  $effect(() => {
    doctor = null;
    if (online && agent?.state === 'running') void app.client.call('doctor.report', { agent: name }).then((r) => (doctor = r ?? null));
  });
</script>

<div class="agent">
<section class="page" aria-label="Agent {name}" data-agent-page={name}>
  <div class="head">
    {#if !app.desk}<button class="back" onclick={() => app.closeAgent()}>‹ Sessions</button>{/if}
    <h2>{name}</h2>
    {#if agent}
      {@const idle = idleStopLabel(agent)}
      <span class="state" title={agentDetail(agent)}><AgentDot {agent} />{STATE_LABELS[agent.state]}</span>
      {#if agent.config_changed}<span class="small muted" title="Its configuration changed: it restarts once no session is busy">Update waiting</span>{/if}
      <span class="small muted" title="Memory" data-memory>{agent.declaration.memory} MiB</span>
      <span class="small muted" title="Virtual CPUs" data-vcpus>{agent.declaration.vcpus} vCPU{agent.declaration.vcpus === 1 ? '' : 's'}</span>
      <span class="small muted" title={idle ? `Stopped after ${idle} without work, and woken by anything sent to it (its Nix file's idleStop)` : "Never stopped for idleness (its Nix file's idleStop)"} data-idle-stop>{idle ? `Sleeps after ${idle} idle` : 'Never sleeps'}</span>
      <span class="sp"></span>
      {#if agent.state === 'running' || asleep(agent)}<button class="btn sm" aria-label="New terminal in {name}" title="A shell in the agent's VM" disabled={!online} onclick={() => app.terminals.open(name, '~')}>Terminal</button>{/if}
      {#each agentActions(agent) as a (a)}
        <button class="btn sm" aria-label="{ACTION_LABELS[a]} {name}" disabled={!online} onclick={() => app.agentAction(name, a)}>{ACTION_LABELS[a]}</button>
      {/each}
    {:else}
      <span class="sp"></span>
    {/if}
    {#if app.desk}<button class="ic" title="Close" aria-label="Close the agent page" onclick={() => app.closeAgent()}><Icon name="close" /></button>{/if}
  </div>
  {#if !agent}
    <div class="small muted">Not declared</div>
  {:else}
    {@const d = agent.declaration}
    {#if sharedWith(agent)}<div class="small muted" data-shared-with>{sharedWith(agent)}</div>{/if}
    {#if idleStopLabel(agent)}<div class="small muted" data-idle-terminals>It never sleeps while a terminal is open: close terminals with ×.</div>{/if}
    {#if agent.state === 'failed' && agent.error}<div class="small bad-t" role="status">{agent.error}</div>{/if}
    <div class="sec-h">Model accounts</div>
    <div class="facts" data-accounts>
      {#each d.accounts as account (account)}
        {#if unset.includes(account)}
          <span class="unset" data-unset={account}><span class="tag">{account}</span><button class="linkish small warn-t" title="Its sessions can't use it until it has a key or a sign-in" aria-label="{account} is not set up: open Settings › Models" onclick={() => app.openSettings('models')}>Not set up</button></span>
        {:else}<span class="tag">{account}</span>{/if}
      {:else}<span class="muted small">None</span>{/each}
    </div>
    <div class="sec-h">Routes</div>
    {#if d.routes.length}
      <table class="small" aria-label="Routes"><tbody>{#each d.routes as r (r.name)}<tr><td>{r.name}</td><td class="mono">{r.host}</td></tr>{/each}</tbody></table>
    {:else}<div class="muted small">None</div>{/if}
    <div class="sec-h">Allowed hosts</div>
    <div class="facts" data-allow>
      {#each d.egress_allow as host (host)}<span class="tag mono">{host}</span>{:else}<span class="muted small">None</span>{/each}
    </div>
    {#if agent.state === 'running'}
      <div class="sec-h">Session settings</div>
      <ServerSessions agent={name} />
      {#if doctor}<div class="sec-h">Checks</div><DoctorView {doctor} />{/if}
    {/if}
    <div class="sec-h">Egress log</div>
    <EgressLog agent={name} />
  {/if}
</section>
<TerminalDock agent={name} cwd="~" />
</div>

<style>
  .agent { height: 100%; display: flex; flex-direction: column; min-height: 0; }
  .page { flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 6px; padding: 16px 24px 48px; max-width: 1100px; }
  .head { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  h2 { margin: 0; font-size: 18px; }
  .state { display: inline-flex; align-items: center; gap: 6px; font-size: 13px; }
  .facts { display: flex; flex-wrap: wrap; gap: 6px 14px; font-size: 13px; }
  .tag { font-size: 12px; padding: 1px 8px; border-radius: 5px; background: var(--bg3); }
  .unset { display: inline-flex; align-items: center; gap: 6px; }
  .mono { font-family: var(--mono); font-size: 12px; }
  table { border-collapse: collapse; align-self: flex-start; }
  td { padding: 3px 14px 3px 0; border-bottom: 1px solid var(--line); }
  .back { background: none; border: none; color: var(--fg); font: inherit; font-size: 16px; padding: 8px 10px 8px 0; cursor: pointer; }
  .ic { background: none; border: none; color: var(--muted); width: 30px; height: 30px; border-radius: 7px; display: grid; place-items: center; cursor: pointer; }
  .ic:hover { background: var(--bg3); color: var(--fg); }
  @media (max-width: 760px) {
    .page { padding: calc(env(safe-area-inset-top) + 8px) 14px 40px; }
    .head { gap: 8px; }
    .head .back { flex-basis: 100%; }
  }
</style>
