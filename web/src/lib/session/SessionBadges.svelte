<script lang="ts">
  // Header badges: peers (whom the session may contact), and "idle, but live work" (subagents or
  // open asks will start the next turn).
  import { useApp } from '../app/app.svelte';
  import type { SessionSummary, SessionDetail } from '../protocol';
  import { dismissable, fitInView } from '../ui/actions';

  let { s, detail }: { s: SessionSummary; detail: SessionDetail | null } = $props();
  const app = useApp();
  let open = $state(false);
  let peersAnchor: HTMLElement | undefined = $state();
  const close = () => (open = false);

  const lw = $derived(s.live_work);
  const idleLive = $derived((s.state === 'idle' || s.state === 'dormant') && lw.children + lw.asks > 0);
  const liveText = $derived(
    [lw.children && `${lw.children} subagent${lw.children === 1 ? '' : 's'}`, lw.asks && `${lw.asks} open ask${lw.asks === 1 ? '' : 's'}`]
      .filter(Boolean)
      .join(', '),
  );
  const REL: Record<string, string> = { task: 'same task', parent: 'parent', child: 'subagent', contact_grant: 'granted', unknown: '' };

  /** A peer's session, if the feed has it. */
  function openPeer(sessionId: string) {
    open = false;
    if (app.client.feed.sessions.has(sessionId)) app.open({ id: sessionId });
  }
</script>

<span class="badges">
  {#if detail?.peers.length}
    {@const peers = detail.peers}
    <span class="wrap" bind:this={peersAnchor}>
      <button class="chipbtn" aria-expanded={open} title="Sessions this agent may contact" onclick={() => (open = !open)}>⇄ {peers.length} peer{peers.length === 1 ? '' : 's'}</button>
      {#if open}
        <div class="pop" role="dialog" aria-label="Peers" use:dismissable={{ close, anchor: peersAnchor }} use:fitInView>
          <b>Peers</b>
          {#each peers as p (p.peer.session_id)}
            <button class="peer" onclick={() => openPeer(p.peer.session_id)}>
              <span class="pn">{p.peer.name}</span><span class="rel">{REL[p.relation]}{p.task ? `: ${p.task}` : ''}</span>
            </button>
          {/each}
        </div>
      {/if}
    </span>
  {/if}
  {#if idleLive}<span class="chipbtn live" title="No run is active; this work starts the next turn when it finishes">◷ {liveText} running</span>{/if}
</span>

<style>
  .badges { display: inline-flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .wrap { position: relative; }
  .chipbtn { display: inline-flex; align-items: center; gap: 4px; font: inherit; font-size: 11.5px; padding: 1px 8px; border-radius: 999px; border: 1px solid var(--line); background: none; color: var(--muted); cursor: pointer; }
  .chipbtn:hover { color: var(--fg); }
  .live { cursor: default; color: var(--info); border-style: dashed; }
  .pop { position: absolute; z-index: 60; top: calc(100% + 6px); left: 0; width: min(440px, 86vw); background: var(--bg2); border: 1px solid var(--line); border-radius: 10px; box-shadow: var(--shadow); padding: 10px 12px; font-size: 13px; display: flex; flex-direction: column; gap: 4px; }
  .peer { display: flex; align-items: center; gap: 8px; width: 100%; background: none; border: none; font: inherit; color: var(--fg); text-align: left; padding: 5px 6px; border-radius: 7px; cursor: pointer; }
  .peer:hover { background: var(--hover); }
  .pn { font-weight: 600; flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .rel { font-size: 11px; color: var(--muted); }
</style>
