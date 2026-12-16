<script lang="ts">
  // An agent's terminal dock (spec §22), in its sessions' views and on its Agent page: one tab per
  // terminal (named; × closes it), "+" for another in `cwd`. Nothing shows while the agent has no
  // terminal. On the desktop the dock sits below the composer, its tab strip always visible, the
  // terminal unfolded under it and resizable from its top edge. On the phone the strip sits there
  // and a tab opens its terminal full screen, with the extra keys. xterm.js loads with the first
  // terminal shown.
  import { untrack } from 'svelte';
  import { useApp } from '../app/app.svelte';
  import type { AgentId, RemotePath, TerminalId } from '../protocol';
  import ExtraKeys from './ExtraKeys.svelte';
  import type { LinkStatus } from './link';
  import { DOCK_MIN_HEIGHT, type TerminalTab } from './terminals.svelte';
  import XTerm from './XTerm.svelte';

  let { agent, cwd }: { agent: AgentId; cwd: RemotePath } = $props();
  const app = useApp();
  const terminals = app.terminals;
  const agentState = $derived(app.client.feed.agents.get(agent)?.state);
  $effect(() => terminals.ensure(agent, agentState));

  const tabs = $derived(terminals.tabs(agent));
  const st = $derived(terminals.dock(agent));
  const cur = $derived(tabs.find((t) => t.terminal.id === st.selected) ?? tabs[0] ?? null);
  /** A terminal is attached here: open, or it ended while it was. */
  const attached = $derived(cur !== null && (!cur.ended || cur.endedHere));
  const online = $derived(app.client.online);
  let status = $state<LinkStatus>({ state: 'connecting' });
  let ctrl = $state(false);
  let focusN = $state(0);
  // A terminal newly shown (just opened, or another tab) takes the keyboard.
  let shown: TerminalId | null = null;
  $effect(() => {
    const id = st.expanded ? (cur?.terminal.id ?? null) : null;
    if (id && id !== shown) untrack(() => focusN++);
    shown = id;
  });
  let xterm: XTerm | undefined = $state();

  /** Characters kept at the end of a long tab name: its middle is cut, so the end that tells
   *  terminals apart (a "-2" suffix) stays visible. */
  const NAME_TAIL = 8;
  function nameParts(name: string): [string, string] {
    const chars = [...name];
    if (chars.length <= NAME_TAIL * 2) return [name, ''];
    return [chars.slice(0, -NAME_TAIL).join(''), chars.slice(-NAME_TAIL).join('')];
  }

  function pick(tab: TerminalTab) {
    terminals.update(agent, { expanded: true, selected: tab.terminal.id });
    focusN++;
  }

  function add() {
    void terminals.open(agent, cwd);
  }

  function fold() {
    terminals.update(agent, { expanded: false });
  }

  function drag(e: PointerEvent) {
    const y0 = e.clientY;
    const h0 = st.height;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => {
      const height = Math.max(DOCK_MIN_HEIGHT, Math.min(window.innerHeight * 0.8, h0 + y0 - ev.clientY));
      terminals.update(agent, { height });
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  }

  function extra(seq: string) {
    xterm?.send(seq);
    xterm?.focus();
  }

  /** A reason as a line: "the shell exited" → "The shell exited". */
  const sentence = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

  /** The one line above the terminal, if any: the link's state (the offline indicator speaks for the server). */
  const banner = $derived.by((): string | null => {
    if (!cur) return null;
    if (cur.ended) return sentence(cur.ended);
    switch (status.state) {
      case 'connecting':
        return 'Connecting…';
      case 'detached':
        return sentence(status.reason);
      case 'offline':
        return app.client.conn === 'open' ? 'Reconnecting…' : null;
      case 'signed_out':
        return 'Signed out';
      default:
        return null;
    }
  });
</script>

{#if tabs.length}
  <section
    class="dock"
    class:open={st.expanded}
    class:phone={!app.desk}
    style:height={st.expanded && app.desk ? `${st.height}px` : undefined}
    aria-label="Terminals"
    data-pane="terminal"
  >
    {#if st.expanded && app.desk}<div class="grip" role="separator" aria-orientation="horizontal" aria-label="Resize terminals" onpointerdown={drag}></div>{/if}
    <div class="tabs">
      {#if st.expanded && !app.desk}<button class="btn sm ghost" aria-label="Back to the session" onclick={fold}>‹</button>{/if}
      <div class="strip" role="tablist" aria-label="Terminals of {agent}">
        {#each tabs as tab (tab.terminal.id)}
          {@const on = st.expanded && cur?.terminal.id === tab.terminal.id}
          {@const [head, tail] = nameParts(tab.terminal.name)}
          <span class="tabw" class:on class:ended={!!tab.ended}>
            <button class="tab" role="tab" aria-label={tab.terminal.name} aria-selected={on} title={tab.ended ? sentence(tab.ended) : tab.terminal.cwd} onclick={() => pick(tab)}><span class="head">{head}</span><span class="tail">{tail}</span></button>
            <button class="x" aria-label="Close terminal {tab.terminal.name}" title="Close" disabled={!online && !tab.ended} onclick={() => terminals.close(agent, tab.terminal.id)}>×</button>
          </span>
        {/each}
      </div>
      <button class="btn xs ghost plus" aria-label="New terminal" title="New terminal" disabled={!online} onclick={add}>+</button>
      <span class="sp"></span>
      {#if app.desk}
        <button class="btn xs ghost" aria-label={st.expanded ? 'Fold the terminals' : 'Show the terminals'} aria-expanded={st.expanded} title={st.expanded ? 'Fold' : 'Show'} onclick={() => terminals.update(agent, { expanded: !st.expanded })}>{st.expanded ? '▾' : '▴'}</button>
      {/if}
    </div>
    {#if st.expanded && cur}
      {#if banner}<div class="banner" role="status">{banner}</div>{/if}
      {#if attached}
        {#key cur.terminal.id}
          {@const id = cur.terminal.id}
          <XTerm bind:this={xterm} target={{ agent, id }} name={cur.terminal.name} {focusN} bind:status bind:ctrl onended={(reason) => terminals.ended(agent, id, reason)} />
        {/key}
        {#if !app.desk && status.state === 'live'}<ExtraKeys send={extra} bind:ctrl />{/if}
      {/if}
    {/if}
  </section>
{/if}

<style>
  .dock { position: relative; display: flex; flex-direction: column; flex: none; min-height: 0; border-top: 1px solid var(--line); background: var(--bg2); }
  .dock.open { background: #16181d; }
  .dock.phone.open { position: fixed; inset: 0; z-index: 40; height: 100%; padding-top: env(safe-area-inset-top); }
  .grip { position: absolute; left: 0; right: 0; top: -3px; height: 6px; cursor: ns-resize; z-index: 2; }
  .tabs { display: flex; align-items: center; gap: 4px; padding: 3px 8px; background: var(--bg2); flex: none; min-width: 0; }
  .open .tabs { border-bottom: 1px solid var(--line); }
  .strip { display: flex; align-items: center; gap: 4px; overflow-x: auto; min-width: 0; }
  .tabw { display: inline-flex; align-items: center; border-radius: 6px; border: 1px solid transparent; flex: none; }
  .tabw:hover { background: var(--bg3); }
  .tabw.on { border-color: var(--line); background: var(--bg3); }
  .tabw.ended .tab { color: var(--muted); }
  .tabw.ended .tab > span { text-decoration: line-through; }
  .tab { padding: 2px 4px 2px 10px; border: none; background: none; color: var(--fg); font: 12.5px var(--mono); cursor: pointer; display: inline-flex; align-items: center; white-space: pre; max-width: 220px; }
  .head { overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  .tail { flex: none; }
  .x { border: none; background: none; color: var(--muted); cursor: pointer; font-size: 14px; line-height: 1; padding: 2px 7px 2px 3px; }
  .x:hover:not(:disabled) { color: var(--fg); }
  .plus { font-size: 15px; line-height: 1; padding: 2px 8px; flex: none; }
  .banner { padding: 4px 12px; font-size: 12.5px; background: #22252c; color: #d7dae0; flex: none; }
  @media (max-width: 760px) {
    .tabs { padding: 4px 12px; }
    .tab { min-height: 32px; font-size: 13.5px; }
    .x { min-height: 32px; min-width: 28px; }
  }
</style>
