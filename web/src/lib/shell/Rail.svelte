<script lang="ts">
  // The rail: ⚙ settings, at the bottom.
  import { useApp } from '../app/app.svelte';
  import Icon from '../ui/Icon.svelte';

  const app = useApp();
</script>

<nav class="rail" aria-label="Navigation" data-pane="rail">
  <span class="sp"></span>
  <button class="code" title="Settings" aria-label="Settings" onclick={() => app.openSettings()}><Icon name="gear" size={18} /></button>
</nav>

<style>
  .rail {
    grid-area: rail; display: flex; flex-direction: column; align-items: center; gap: 10px; padding: 14px 0 10px;
    overflow-y: auto; overflow-x: hidden; background: var(--rail-bg); border-right: 1px solid var(--line); min-height: 0;
  }
  .code {
    width: 36px; height: 36px; border-radius: 10px; display: grid; place-items: center; flex: none;
    border: 1px dashed var(--line); background: none; color: var(--muted); cursor: pointer;
  }
  .code:hover { color: var(--fg); }
</style>
