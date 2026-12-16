<script lang="ts">
  // The structured subject of a request: a diff, or a contact.
  import type { RequestBody } from '../protocol';
  import Diff from '../ui/Diff.svelte';

  let { body, compact = false }: { body: RequestBody; compact?: boolean } = $props();
</script>

{#if body.kind === 'diff'}
  <div class="line"><code>{body.path}</code></div>
  {#if !compact}
    <Diff old={body.old} next={body.new} />
  {/if}
{:else if body.kind === 'contact'}
  <div class="line">contact <b>{body.peer.name}</b></div>
  {#if body.reason}<div class="reason">“{body.reason}”</div>{/if}
{/if}

<style>
  .line { font-size: 13px; display: flex; align-items: center; gap: 0 4px; flex-wrap: wrap; }
  .reason { color: var(--muted); font-style: italic; font-size: 13px; }
</style>
