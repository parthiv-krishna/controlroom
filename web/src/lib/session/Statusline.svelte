<script lang="ts">
  // The session's usage behind a disclosure in the header: the button shows only the context fill
  // (pi's `16.0%/1.0M`, colored when filling up); tapping it, or hovering with a mouse, shows every
  // part of pi's footer (model/statusline) with its label. When the model's provider has several
  // accounts (Settings › Models), the account is listed after the cost.
  import { useApp } from '../app/app.svelte';
  import { accountName, modelProvider } from '../model/accounts';
  import { statusParts } from '../model/statusline';
  import type { SessionSummary } from '../protocol';
  import { dismissable } from '../ui/actions';

  let { s }: { s: SessionSummary } = $props();
  const app = useApp();
  $effect(() => app.accounts.ensure());
  const account = $derived.by(() => {
    const model = s.options.find((o) => o.id === 'model');
    return model?.kind === 'select' ? accountName(app.accounts.list, modelProvider(model.value)) : null;
  });
  const parts = $derived(statusParts(s.usage, s.context, account));
  const context = $derived(parts.find((p) => p.key === 'context'));

  let root: HTMLElement | undefined = $state();
  let pinned = $state(false);
  let hovered = $state(false);
  const open = $derived(pinned || hovered);
  const close = () => (pinned = hovered = false);
</script>

{#if context}
  <span class="sl" bind:this={root}>
    <button
      class="line"
      aria-label="Session usage"
      aria-haspopup="dialog"
      aria-expanded={open}
      onclick={() => (pinned = !pinned)}
      onpointerenter={(e) => e.pointerType === 'mouse' && (hovered = true)}
      onpointerleave={(e) => e.pointerType === 'mouse' && (hovered = false)}
    >
      <span class={['p', context.level]} data-part="context">{context.text}</span>
    </button>
    {#if open}
      <div class="pop" role="dialog" aria-label="Session usage" title="Totals for the whole session" use:dismissable={{ close, anchor: root }}>
        <table>
          <tbody>
            {#each parts as p (p.key)}
              <tr data-part={p.key}><td class={['p', p.level]}>{p.text}</td><th scope="row">{p.label}</th><td>{p.value}</td></tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  </span>
{/if}

<style>
  .sl { position: relative; display: inline-flex; min-width: 0; max-width: 100%; }
  .line {
    display: inline-flex; font: 11.5px var(--mono); white-space: nowrap; padding: 1px 6px; border: 1px solid transparent; border-radius: 6px;
    background: none; color: var(--muted); cursor: pointer;
  }
  .line:hover, .line[aria-expanded='true'] { color: var(--fg); border-color: var(--line); }
  .p.warn { color: var(--warn); }
  .p.full { color: var(--bad); }
  .pop {
    position: absolute; z-index: 60; top: calc(100% + 6px); left: 0; width: max-content; max-width: min(420px, 86vw);
    background: var(--bg2); border: 1px solid var(--line); border-radius: 10px; box-shadow: var(--shadow); padding: 8px 12px; font-size: 12.5px;
  }
  table { border-collapse: collapse; }
  td, th { padding: 2px 10px 2px 0; text-align: left; vertical-align: baseline; }
  th { font-weight: 600; }
  td:last-child { white-space: nowrap; font-variant-numeric: tabular-nums; }
  td.p { font: 11.5px var(--mono); color: var(--muted); white-space: nowrap; }
</style>
