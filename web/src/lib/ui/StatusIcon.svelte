<script lang="ts">
  // One icon language for sessions (spec §13): pulsing orb working (still while its agent is out
  // of reach), flag needs you (outline: a non-blocking question), warning sign an open agent
  // notice, check complete and unread, nothing when complete and read, cross failed or stopped,
  // clock idle, pause busy while its agent is down, box archived.
  import type { StatusKind } from '../model/status';
  import Icon from './Icon.svelte';
  import type { IconName } from './icons';

  let { kind, title, still = false }: { kind: StatusKind; title?: string; still?: boolean } = $props();

  const ICON: Record<Exclude<StatusKind, 'working' | 'done'>, IconName> = {
    attention: 'flag',
    asking: 'flagOutline',
    notice: 'warn',
    complete: 'check',
    stopped: 'cross',
    idle: 'clock',
    archived: 'archive',
    paused: 'pause',
  };
</script>

<span class="si si-{kind}" {title}>
  {#if kind === 'working'}<i class="orb" class:still></i>{:else if kind !== 'done'}<Icon name={ICON[kind]} size={13} />{/if}
</span>

<style>
  .si {
    display: inline-grid;
    place-items: center;
    width: 14px;
    height: 14px;
    flex: none;
  }
  .si-working { color: var(--info); }
  .si-attention, .si-asking, .si-notice { color: var(--warn); }
  .si-complete { color: var(--ok); }
  .si-stopped { color: var(--bad); }
  .si-idle, .si-paused { color: var(--muted); }
  .si-archived { color: var(--fg); }
  .orb {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: currentColor;
    animation: orb 1.4s ease-out infinite;
  }
  .orb.still { animation: none; opacity: 0.55; }
  @keyframes orb {
    0% { box-shadow: 0 0 0 0 color-mix(in srgb, var(--info) 60%, transparent); opacity: 1; }
    70% { box-shadow: 0 0 0 5px transparent; opacity: 0.55; }
    100% { box-shadow: 0 0 0 0 transparent; opacity: 1; }
  }
</style>
