<script lang="ts">
  // An agent's state as a dot: green running, gray stopped, red failed, hollow while starting.
  // Decorative: whoever shows it names the state in text or a label.
  import type { Agent } from '../protocol';

  let { agent }: { agent: Agent } = $props();
</script>

<span class="dot {agent.state}" aria-hidden="true"></span>

<style>
  .dot { width: 8px; height: 8px; border-radius: 50%; flex: none; display: inline-block; background: var(--muted); }
  .dot.running { background: var(--ok); }
  .dot.failed { background: var(--bad); }
  .dot.starting, .dot.unknown { background: none; box-shadow: inset 0 0 0 1.5px var(--muted); }
</style>
