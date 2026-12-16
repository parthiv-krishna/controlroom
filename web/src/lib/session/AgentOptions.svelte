<script lang="ts">
  // The agent's neutral options (model, thinking level, …), from the summary.
  // Changing one calls session.set_option, which needs a live, ready agent (`agent_live`: also
  // after a failed turn); a select stays disabled until the agent reported its choices. The model's
  // choices aren't the session's: they are the agents' catalog on the accounts the session's agent
  // declares, with the current model kept even when the catalog lacks it. Models of a provider with
  // several accounts (Settings › Models) are labeled with their account.
  import { onSession, useApp } from '../app/app.svelte';
  import { modelLabel } from '../model/accounts';
  import { agentModels } from '../model/agents';
  import type { ModelChoice, SessionSummary } from '../protocol';
  import Dropdown, { type Option } from '../ui/Dropdown.svelte';

  let { s }: { s: SessionSummary } = $props();
  const app = useApp();
  const feed = app.client.feed;
  const editable = $derived(app.client.online && s.agent_live);
  const agent = $derived(feed.agents.get(feed.sessions.get(s.id)?.agent ?? ''));
  $effect(() => app.accounts.ensure());
  $effect(() => {
    if (s.options.some((o) => o.kind === 'model')) app.catalog.ensure();
  });

  const valueOf = (m: ModelChoice) => `${m.provider}/${m.id}`;
  /** The model choices: the catalog's on the agent's accounts, and the current model (named as the whole catalog names it). */
  function models(current: string): Option[] {
    const choices = agentModels(app.catalog.models, agent).map((m) => {
      const value = valueOf(m);
      return { value, label: modelLabel(app.accounts.list, value, m.name) };
    });
    if (!choices.some((c) => c.value === current)) {
      const name = app.catalog.models.find((m) => valueOf(m) === current)?.name ?? current.slice(current.indexOf('/') + 1);
      choices.unshift({ value: current, label: modelLabel(app.accounts.list, current, name) });
    }
    return choices;
  }
  const set = (id: string, value: string | boolean) => app.client.call('session.set_option', { ...onSession(s), option_id: id, value });
</script>

{#snippet picker(id: string, name: string, value: string, options: Option[], ready: boolean)}
  <span class="opt" class:locked={!ready} title={ready ? name : `${name} (${editable ? 'choices not loaded yet' : 'needs a running agent'})`}>
    <Dropdown small label={name} {value} disabled={!ready} {options} onchange={(v) => set(id, v)} />
  </span>
{/snippet}

<span class="opts">
  {#each s.options as o (o.id)}
    {#if o.kind === 'model'}
      {@render picker(o.id, o.label, o.value, models(o.value), editable && app.catalog.ready)}
    {:else if o.kind === 'select'}
      {@render picker(o.id, o.label, o.value, o.choices, editable && o.choices.length > 0)}
    {:else if o.kind === 'bool'}
      <label class="small check"><input type="checkbox" checked={o.value} disabled={!editable} onchange={(e) => set(o.id, e.currentTarget.checked)} /> {o.label}</label>
    {/if}
  {/each}
</span>

<style>
  .opts { display: inline-flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .opt.locked { opacity: 0.7; }
  .check { display: inline-flex; align-items: center; gap: 5px; color: var(--muted); }
</style>
