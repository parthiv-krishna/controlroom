<script lang="ts">
  // The agent daemon's doctor report: its agents config and agents. When every check passes it is
  // one line, "✓ healthy", which opens the details.
  import type { DoctorReport } from '../protocol';

  let { doctor }: { doctor: DoctorReport } = $props();
  const healthy = $derived(!doctor.agents_config_error && (!doctor.agents.length || doctor.agents.some((a) => a.status === 'ok')));
  let open = $state(false);
</script>

{#if healthy}<button class="ok-line" aria-expanded={open} onclick={() => (open = !open)}>✓ healthy</button>{/if}
{#if !healthy || open}
<div class="doctor">
  {#if doctor.agents_config_error}<div class="r fail"><span>✕</span><b>agents.toml</b><span class="muted">{doctor.agents_config_error}</span></div>{/if}
  {#each doctor.agents as a (a.agent)}
    <div class="r {a.status === 'ok' ? 'ok' : 'info'}" title={a.detail}><span>{a.status === 'ok' ? '✓' : '–'}</span><b>{a.agent}</b><span class="muted">{a.status === 'ok' ? (a.path ?? a.command) : a.status === 'missing' ? 'not installed' : "couldn't check"}</span></div>
  {/each}
  {#if doctor.agents.length && !doctor.agents.some((a) => a.status === 'ok')}<div class="note" role="note">No agents available: install {doctor.agents.map((a) => a.command).join(' or ')}</div>{/if}
</div>
{/if}

<style>
  .ok-line { align-self: flex-start; background: none; border: none; padding: 0; font: inherit; font-size: 12.5px; color: var(--ok); cursor: pointer; }
  .doctor { display: flex; flex-direction: column; gap: 2px; font-size: 12.5px; }
  .r { display: grid; grid-template-columns: 16px 130px 1fr; gap: 6px; }
  .ok span:first-child { color: var(--ok); }
  .fail span:first-child { color: var(--bad); }
  .info { color: var(--muted); }
  .note { margin-top: 4px; padding: 6px 10px; border-radius: 6px; background: color-mix(in srgb, var(--warn) 12%, var(--bg2)); }
</style>
