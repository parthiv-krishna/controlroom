<script lang="ts">
  // One terminal: xterm.js (loaded on first use) on a terminal stream from the transport.
  // - Output resets on a replay; the size follows the element (fit) and goes to the shell.
  // - Every key goes to the shell. Ctrl-\ then h/j/k/l moves the pane focus instead (keys.ts);
  //   Ctrl-\ twice types one.
  // - The phone's sticky Ctrl turns the next typed character into its control character.
  // - Links in the output open only if http(s), in a new tab (hyperlinks.ts).
  import { onMount } from 'svelte';
  import type { Terminal as XtermTerminal } from '@xterm/xterm';
  import { useApp } from '../app/app.svelte';
  import { moveFocus } from '../keys/navigator';
  import { ctrlChar, isPrefix, paneKey } from './keys';
  import type { LinkStatus, TerminalLink, TerminalTarget } from './link';
  import { linkHandler } from './hyperlinks';

  let {
    target,
    name,
    focusN = 0,
    status = $bindable<LinkStatus>({ state: 'connecting' }),
    ctrl = $bindable(false),
    onended,
  }: {
    target: TerminalTarget;
    /** The terminal's name, for its accessible name. */
    name: string;
    /** Bumped to focus the terminal. */
    focusN?: number;
    status?: LinkStatus;
    /** The phone's sticky Ctrl: the next typed character is sent as its control character. */
    ctrl?: boolean;
    /** The terminal ended (its shell exited, it was closed, its agent stopped), and why. */
    onended?: (reason: string) => void;
  } = $props();

  const app = useApp();
  let host: HTMLDivElement | undefined = $state();
  let term = $state.raw<XtermTerminal | null>(null);
  let link: TerminalLink | null = null;
  /** Ctrl-\ was pressed: the next h/j/k/l moves the pane focus. */
  let prefix = $state(false);

  const THEME = { background: '#16181d', foreground: '#d7dae0', cursor: '#d7dae0', selectionBackground: '#3a3f4b' };
  const MODIFIERS = new Set(['Control', 'Shift', 'Alt', 'Meta']);

  export function focus(): void {
    term?.focus();
  }

  /** Types into the terminal (the phone's extra keys). */
  export function send(data: string): void {
    link?.input(data);
  }

  /** The key handler: false keeps a key from the shell. */
  function key(e: KeyboardEvent): boolean {
    // Modifier presses alone (the Ctrl of the next Ctrl-l) neither arm nor use the prefix.
    if (e.type !== 'keydown' || MODIFIERS.has(e.key)) return true;
    if (prefix) {
      prefix = false;
      const dir = paneKey(e);
      if (dir) {
        e.preventDefault();
        moveFocus(dir);
        return false;
      }
      if (isPrefix(e)) {
        link?.input('\x1c');
        return false;
      }
      return true;
    }
    if (isPrefix(e)) {
      prefix = true;
      return false;
    }
    return true;
  }

  onMount(() => {
    status = { state: 'connecting' };
    let gone = false;
    let observer: ResizeObserver | null = null;
    void (async () => {
      const { Terminal, FitAddon } = await import('./xterm');
      if (gone || !host) return;
      const t = new Terminal({
        theme: THEME,
        fontFamily: '"JetBrains Mono", Menlo, Consolas, "DejaVu Sans Mono", "Liberation Mono", monospace',
        fontSize: 13,
        scrollback: 5000,
        linkHandler,
      });
      const fit = new FitAddon();
      t.loadAddon(fit);
      t.open(host);
      term = t;
      t.attachCustomKeyEventHandler(key);
      link = app.client.transport.openTerminal(target, {
        reset: () => t.reset(),
        output: (data) => t.write(data),
        status: (s) => {
          status = s;
          if (s.state === 'ended') onended?.(s.reason);
        },
      });
      t.onData((data) => {
        const control = ctrl ? ctrlChar(data) : null;
        if (control) ctrl = false;
        link?.input(control ?? data);
      });
      t.onBinary((data) => link?.input(Uint8Array.from(data, (c) => c.charCodeAt(0))));
      t.onResize(({ cols, rows }) => link?.resize(cols, rows));
      const refit = () => {
        try {
          fit.fit();
        } catch {
          // hidden: nothing to measure
        }
      };
      refit();
      link.resize(t.cols, t.rows);
      observer = new ResizeObserver(refit);
      observer.observe(host);
    })();
    return () => {
      gone = true;
      observer?.disconnect();
      link?.close();
      term?.dispose();
      link = null;
      term = null;
    };
  });

  $effect(() => {
    if (focusN) term?.focus();
  });
</script>

<!-- data-terminal is TERMINAL_ATTR (keys.ts): the global key handlers leave its keys to it. -->
<div class="xt" data-terminal>
  {#if prefix}<span class="xt-prefix" role="status">Ctrl-\: h/j/k/l moves the focus</span>{/if}
  <div class="xt-host" bind:this={host} role="group" aria-label="Terminal {name}"></div>
</div>

<style>
  .xt { position: relative; flex: 1; min-height: 0; background: #16181d; padding: 4px 0 0 6px; display: flex; }
  .xt-host { flex: 1; min-width: 0; min-height: 0; }
  .xt-host :global(.xterm) { height: 100%; }
  .xt-prefix { position: absolute; right: 10px; top: 6px; z-index: 5; font-size: 11.5px; padding: 1px 8px; border-radius: 999px; background: #5b8def; color: #fff; }
</style>
