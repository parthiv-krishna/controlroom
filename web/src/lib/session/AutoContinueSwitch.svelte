<script lang="ts">
  // Auto-continue as one switch in the panel bar (model/autocontinue): on while it is enabled and
  // not paused. A pause shows as off, its reason in the tooltip and the accessible description (the
  // track keeps a warning tint); turning it on resumes with a fresh budget, off disables it.
  import { useApp } from '../app/app.svelte';
  import { acSwitch } from '../model/autocontinue';
  import type { AutoContinueInfo, SessionSummary } from '../protocol';
  import { setAutoContinue } from './actions';

  let { s, ac }: { s: SessionSummary; ac: AutoContinueInfo } = $props();
  const app = useApp();
  const sw = $derived(acSwitch(ac));
  const whyId = $derived(`ac-why-${s.id}`);
  const title = $derived(`Auto-continue ${sw.on ? 'on' : 'off'}${sw.detail ? `\n${sw.detail}` : ''}`);
</script>

<button
  class="sw"
  class:on={sw.on}
  class:paused={sw.paused}
  role="switch"
  aria-checked={sw.on}
  aria-label="Auto-continue"
  aria-describedby={sw.detail ? whyId : undefined}
  data-ac-switch={ac.status}
  {title}
  disabled={!app.client.online}
  onclick={() => setAutoContinue(app, s, !sw.on)}
>
  <span class="track" aria-hidden="true"><span class="knob"></span></span>
  <span class="lbl" aria-hidden="true">Auto</span>
</button>
{#if sw.detail}<span id={whyId} hidden>{sw.detail}</span>{/if}

<style>
  .sw {
    flex: none; display: inline-flex; align-items: center; gap: 6px; background: none; border: none; font: inherit; color: var(--muted);
    padding: 2px 6px 2px 2px; border-radius: 6px; cursor: pointer; white-space: nowrap;
  }
  .sw:hover:not(:disabled) { background: var(--bg3); }
  .sw:disabled { cursor: default; opacity: 0.6; }
  .sw.on { color: var(--fg); }
  .track {
    position: relative; width: 26px; height: 15px; border-radius: 999px; background: var(--bg3);
    border: 1px solid var(--line); transition: background 0.12s;
  }
  .knob {
    position: absolute; top: 1px; left: 1px; width: 11px; height: 11px; border-radius: 50%; background: var(--bg2);
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.25); transition: transform 0.12s;
  }
  .on .track { background: var(--ok); border-color: var(--ok); }
  .on .knob { transform: translateX(11px); }
  .paused .track { border-color: var(--warn); }
  @media (max-width: 760px) { .sw { min-height: 32px; padding: 0 8px 0 4px; } }
</style>
