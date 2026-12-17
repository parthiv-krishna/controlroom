<script lang="ts">
  // An agent's state as a dot: green running, gray stopped, faded gray sleeping, red failed,
  // hollow while starting, hollow and pulsing while waking. Decorative: whoever shows it names the
  // state in text or a label.
  import type { Agent } from '../protocol';

  let { agent }: { agent: Agent } = $props();
</script>

<span class="dot {agent.state}" aria-hidden="true"></span>

<style>
  .dot { width: 8px; height: 8px; border-radius: 50%; flex: none; display: inline-block; background: var(--muted); }
  .dot.running { background: var(--ok); }
  .dot.failed { background: var(--bad); }
  .dot.sleeping { opacity: 0.45; }
  .dot.starting, .dot.waking, .dot.unknown { background: none; box-shadow: inset 0 0 0 1.5px var(--muted); }
  .dot.waking { animation: pulse 1.2s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: 0.3; } }
  @media (prefers-reduced-motion: reduce) { .dot.waking { animation: none; } }
</style>
