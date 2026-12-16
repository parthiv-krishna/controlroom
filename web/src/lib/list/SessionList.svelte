<script lang="ts">
  // The session list: its title, the device naming prompt, filters, then groups. Group headers
  // fold, task groups take a dropped session (link) and offer ✎ details and ＋ "new session for
  // this task". Subagents nest under their parent (dimmed ancestors keep the tree intact when
  // filtering). With two or more agents the groups sit in one section per agent, under a header
  // with its state (AgentMenu); unstarted tasks follow once. Without an agent, a hint replaces it.
  import AgentMenu from '../agents/AgentMenu.svelte';
  import { useApp } from '../app/app.svelte';
  import type { Group } from '../model/grouping';
  import { leadsToMatch, treeRoots } from '../model/tree';
  import type { SessionSummary } from '../protocol';
  import Icon from '../ui/Icon.svelte';
  import DeviceNamePrompt from './DeviceNamePrompt.svelte';
  import FilterBar from './FilterBar.svelte';
  import SessionRow from './SessionRow.svelte';

  let { title = true }: { title?: boolean } = $props();
  const app = useApp();
  const view = app.view;
  const listing = $derived(app.listing);
  const feed = app.client.feed;
  let over = $state<string | null>(null);

  function headClick(e: MouseEvent, key: string) {
    if (!(e.target as HTMLElement).closest('button')) view.collapsed[key] = !view.collapsed[key];
  }
  const carriesSession = (e: DragEvent) => !!e.dataTransfer?.types.includes('application/x-cr-session');
  function drop(e: DragEvent, g: Group) {
    over = null;
    const raw = e.dataTransfer?.getData('application/x-cr-session');
    if (!raw || !g.task) return;
    e.preventDefault();
    void app.client.call('tasks.link', { task_id: g.task.id, session_id: raw });
  }
</script>

{#snippet group(g: Group, agent: string | undefined)}
  {#if g.label !== null}
    <div
      class="g"
      class:task={!!g.task}
      class:over={over === g.key}
      role="button"
      tabindex="-1"
      aria-expanded={!view.collapsed[g.key]}
      onclick={(e) => headClick(e, g.key)}
      onkeydown={(e) => { if (e.key === 'Enter') view.collapsed[g.key] = !view.collapsed[g.key]; }}
      ondragover={(e) => { if (g.task && carriesSession(e)) { e.preventDefault(); over = g.key; } }}
      ondragleave={() => (over = null)}
      ondrop={(e) => drop(e, g)}
      data-group={g.key}
    >
      <span class="fold">{view.collapsed[g.key] ? '▸' : '▾'}</span>
      <span class="gt">{g.label}</span>
      {#if g.task}
        {@const t = g.task}
        <button class="gedit" title="Task details" aria-label="Task details" onclick={() => (view.modal = { kind: 'task', id: t.id })}><Icon name="pencil" size={12} /></button>
      {/if}
      <span class="sp"></span>
      {#if g.task}
        {@const t = g.task}
        <button class="gadd" title="New session for this task" aria-label="New session for this task" onclick={() => app.startTask(t, agent)}>+</button>
      {/if}
    </div>
  {/if}
  {#if !view.collapsed[g.key]}
    {#each treeRoots(g.items, listing.visible, listing.tree) as r (r.s.id)}{@render tree(r.s, 0, 0, r.dim)}{/each}
    {#if g.task && !g.items.length}
      {@const t = g.task}
      <div class="gempty"><button class="linkish" onclick={() => app.startTask(t, agent)}>Start</button></div>
    {/if}
  {/if}
{/snippet}

{#snippet tree(s: SessionSummary, indent: number, level: number, dim: boolean)}
  {@const fk = 'c:' + s.id}
  {@const kids = listing.tree.children(s).filter((c) => !dim || leadsToMatch(c, listing.visible, listing.tree))}
  <SessionRow {s} indent={indent + level} child={level > 0} kids={kids.length} folded={!!view.collapsed[fk]} onfold={() => (view.collapsed[fk] = !view.collapsed[fk])} ancestor={dim && !listing.visible.has(s.id)} />
  {#if !view.collapsed[fk]}
    {#each kids as c (c.id)}{@render tree(c, indent, level + 1, dim && !listing.visible.has(c.id))}{/each}
  {/if}
{/snippet}

<section class="list" aria-label="Sessions" data-pane="list">
  {#if title}
    <div class="lt"><span class="all">Sessions</span></div>
  {/if}
  <div class="lh"><FilterBar /></div>
  <div class="rows" role="listbox" aria-label="Session list">
    {#if feed.loaded && !feed.agentList.length}
      <div class="empty" data-no-agent><b>No agents</b><span class="small">Declare an agent in your NixOS configuration</span></div>
    {:else if listing.sections}
      {#each listing.sections as x (x.key)}
        <div class="a" data-agent-section={x.agent.name}>
          <div class="ah">
            <button class="fold" aria-label="{view.collapsed[x.key] ? 'Show' : 'Hide'} the sessions of {x.agent.name}" aria-expanded={!view.collapsed[x.key]} onclick={() => (view.collapsed[x.key] = !view.collapsed[x.key])}>{view.collapsed[x.key] ? '▸' : '▾'}</button>
            <AgentMenu agent={x.agent} />
          </div>
          {#if !view.collapsed[x.key]}
            {#each x.groups as g (g.key)}{@render group(g, x.agent.name)}{/each}
          {/if}
        </div>
      {/each}
      {#if listing.groups.length}<div class="unstarted" data-unstarted>{#each listing.groups as g (g.key)}{@render group(g, undefined)}{/each}</div>{/if}
      {#if !listing.sections.length && !listing.groups.length}<div class="empty">Nothing matches.</div>{/if}
    {:else}
      {#each listing.groups as g (g.key)}{@render group(g, undefined)}{:else}<div class="empty">Nothing matches.</div>{/each}
    {/if}
  </div>
  {#if !app.client.device.named}<DeviceNamePrompt />{/if}
</section>

<style>
  .list { grid-area: list; display: flex; flex-direction: column; min-height: 0; min-width: 0; background: var(--bg); }
  .lt { height: var(--top-h); display: flex; align-items: center; gap: 8px; padding: 0 14px; border-bottom: 1px solid var(--line); flex: none; font-weight: 600; font-size: 15px; min-width: 0; }
  .all { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .lh { padding: 14px 14px 10px; }
  .rows { flex: 1; overflow-y: auto; padding: 0 8px 48px; }
  .g { display: flex; align-items: center; gap: 7px; padding: 18px 10px 6px; font-size: 12.5px; cursor: pointer; border-radius: 8px; }
  .g.over { outline: 2px dashed var(--accent); outline-offset: -2px; }
  .fold { color: var(--muted); width: 10px; font-size: 11px; opacity: 0; }
  .g:hover .fold, .g[aria-expanded='false'] .fold { opacity: 1; }
  .gt { font-weight: 500; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .g:hover .gt { color: var(--fg); }
  .gedit, .gadd { display: grid; place-items: center; width: 22px; height: 22px; flex: none; background: none; border: none; border-radius: 6px; color: var(--muted); cursor: pointer; padding: 0; font: inherit; visibility: hidden; }
  .g:hover .gedit, .g:hover .gadd { visibility: visible; }
  .gedit:hover, .gadd:hover { color: var(--fg); background: var(--bg3); }
  .a { margin-top: 10px; }
  .unstarted { margin-top: 14px; border-top: 1px solid var(--line); }
  .ah { display: flex; align-items: center; gap: 2px; padding: 8px 4px 0; position: sticky; top: 0; z-index: 2; background: var(--bg); }
  .ah .fold { opacity: 1; background: none; border: none; padding: 0; cursor: pointer; width: 16px; }
  .empty { display: flex; flex-direction: column; gap: 4px; height: auto; padding: 40px 20px; }
  .empty b { color: var(--fg); font-weight: 600; }
  .gempty { font-size: 12px; color: var(--muted); padding: 2px 10px 8px 30px; }
  @media (hover: none) { .gedit, .gadd { visibility: visible; } }
</style>
