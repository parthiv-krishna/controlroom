<script lang="ts">
  // The session timeline: one component per item kind, windowed (only rows near the viewport are
  // in the DOM, with measured heights in a Fenwick tree), patched in place while text streams, and
  // stuck to the bottom unless the user scrolled up. On open, an idle session shows its latest
  // agent reply from its top when the rest doesn't fit below it. Open requests and notices act
  // where they occur; those without an item here (a subagent's, or not arrived yet) follow the
  // last row (`OpenCards`). A "Started fresh" divider precedes the first row of each agent
  // session started fresh. The raw view replaces the list while it is open. A sleeping agent's
  // session whose transcript isn't loaded offers to load it (waking the agent).
  import { onDestroy, untrack } from 'svelte';
  import { useApp } from '../app/app.svelte';
  import { namesAgents } from '../model/agents';
  import { freshDividers } from '../model/fresh';
  import { HeightIndex, visibleRange } from '../model/heights';
  import type { SessionSummary, TimelineItem } from '../protocol';
  import { Timeline } from '../state/timeline.svelte';
  import { provideTimeline } from './context';
  import ItemView from './ItemView.svelte';
  import OpenCards from './OpenCards.svelte';
  import RawView from './RawView.svelte';

  let { s }: { s: SessionSummary } = $props();
  const app = useApp();
  const key = $derived(s.id);
  const feed = $derived(app.client.sessions.get(s.id));
  const timeline = $derived(feed?.timeline ?? new Timeline());
  const rows = $derived(timeline.rows);
  const raw = $derived(app.view.raw[key] ?? null);
  let active = $state<string | null>(null);
  const agent = $derived(app.client.feed.agents.get(app.client.feed.sessions.get(s.id)?.agent ?? ''));
  const unloaded = $derived(!rows.length && !feed?.detail && agent?.state === 'sleeping');
  const agentName = $derived(agent && namesAgents(app.client.feed.agentList) ? agent.name : 'the agent');

  provideTimeline({
    get s() {
      return s;
    },
    get timeline() {
      return timeline;
    },
    isOpen: (id, fallback) => app.view.expanded[`${key}#${id}`] ?? fallback,
    toggle(id, fallback) {
      const k = `${key}#${id}`;
      app.view.expanded[k] = !(app.view.expanded[k] ?? fallback);
    },
    showRaw: (item: TimelineItem) => (app.view.raw[key] = { from: item.seq_from, to: item.seq_to, item: item.id }),
    get active() {
      return active;
    },
    activate: (id) => (active = id),
  });

  // A raw view belongs to the pane that opened it.
  const opened = untrack(() => key);
  onDestroy(() => delete app.view.raw[opened]);

  const freshStarts = $derived(feed?.detail?.agent_sessions.filter((a) => a.started_by === 'fresh') ?? []);
  const fresh = $derived(freshDividers(freshStarts.length ? rows.map((c) => ({ id: c.id, ts: c.item.ts })) : [], freshStarts));

  // ------------------------------------------------------------------------------- windowing

  /** Rendered height of a row before it is measured. */
  const ESTIMATE = 64;
  /** Extra pixels rendered above and below the viewport. */
  const OVERSCAN = 800;
  /** Within this distance of the bottom, the view follows new content. */
  const STICK_PX = 32;

  let scroller = $state<HTMLDivElement>();
  let scrollTop = $state(0);
  let viewport = $state(0);
  /** Bumped when a measured height changes. */
  let layout = $state(0);
  /** Follow new content (the user hasn't scrolled up). */
  let stick = true;
  /**
   * Opening: an idle session's view holds the latest agent reply's top in view rather than the
   * very bottom, until the user scrolls, jumps or new rows arrive.
   */
  let anchoring = untrack(() => s.state !== 'working' && s.state !== 'starting');
  /** The rows the view was anchored with (their count and last id). */
  let anchoredTo: string | null = null;
  /** Where the view last scrolled itself (a different position is the user's). */
  let placed = -1;
  /** A jump to an item is in progress (don't snap back to the bottom). */
  let focusing = false;
  /** Measured heights by item id; kept for rows scrolled out of the window. */
  const measured = new Map<string, number>();

  const index = $derived(new HeightIndex(rows.map((c) => measured.get(c.id) ?? ESTIMATE)));
  const position = $derived(new Map(rows.map((c, i) => [c.id, i])));
  const range = $derived.by(() => {
    void layout;
    return visibleRange(index, scrollTop, viewport, OVERSCAN);
  });
  const shown = $derived(rows.slice(range.start, range.end));
  const padTop = $derived.by(() => {
    void layout;
    return index.offset(range.start);
  });
  const padBottom = $derived.by(() => {
    void layout;
    return index.total() - index.offset(range.end);
  });

  const observer = new ResizeObserver((entries) => {
    let changed = false;
    for (const e of entries) {
      const el = e.target as HTMLElement;
      const id = el.dataset.row!;
      const h = el.offsetHeight;
      measured.set(id, h);
      const i = position.get(id);
      if (i !== undefined && i < index.length && index.set(i, h)) changed = true;
    }
    if (changed) layout++;
  });
  $effect(() => () => observer.disconnect());

  function measure(node: HTMLElement) {
    observer.observe(node);
    return { destroy: () => observer.unobserve(node) };
  }

  function onScroll() {
    if (!scroller) return;
    scrollTop = scroller.scrollTop;
    if (anchoring && Math.abs(scroller.scrollTop - placed) > 2) anchoring = false;
    stick = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < STICK_PX;
  }

  /** The latest top-level agent message. */
  const latestReply = $derived(rows.findLast((c) => c.item.kind === 'message' && c.item.role === 'agent' && c.item.actor === 'root')?.id ?? null);

  /** Scrolls to the bottom, or while anchoring no further than the latest reply's top. */
  function follow(el: HTMLDivElement) {
    let top = el.scrollHeight - el.clientHeight;
    const i = anchoring && latestReply ? position.get(latestReply) : undefined;
    if (latestReply && i !== undefined) {
      const row = el.querySelector<HTMLElement>(`[data-row="${CSS.escape(latestReply)}"]`);
      top = Math.min(top, row ? row.offsetTop : index.offset(i));
    }
    placed = Math.max(0, top);
    el.scrollTop = placed;
  }

  $effect(() => {
    if (!scroller) return;
    const el = scroller;
    const ro = new ResizeObserver(() => (viewport = el.clientHeight));
    ro.observe(el);
    viewport = el.clientHeight;
    return () => ro.disconnect();
  });

  // Follow new content while stuck to the bottom (or anchored). Rows arriving after the anchor
  // was set (the user sent a message, an answer let the agent go on) end it.
  $effect(() => {
    void layout;
    if (!scroller || focusing) return;
    if (anchoring && rows.length) {
      const signature = `${rows.length}:${rows.at(-1)!.id}`;
      if (anchoredTo !== null && anchoredTo !== signature) {
        anchoring = false;
        stick = true;
      } else anchoredTo = signature;
    }
    if (stick || anchoring) follow(scroller);
  });

  // ------------------------------------------------------------------- jumping to an item

  /** Scrolls an element to the middle, flashes it and, if asked, focuses its first control. */
  function highlight(el: HTMLElement, control: boolean) {
    el.scrollIntoView({ block: 'center' });
    if (control) el.querySelector<HTMLElement>('button:not([disabled]), input, textarea')?.focus({ preventScroll: true });
    el.classList.add('flash');
    setTimeout(() => el.classList.remove('flash'), 1500);
  }

  /**
   * The item a jump target names: an item id, a notice's item, or a request's item (found by its
   * request id). Undefined until it arrives.
   */
  function itemOf(target: { id: string; kind?: 'request' | 'notice' }): string | undefined {
    if (target.kind !== 'request') return timeline.get(target.id) ? target.id : undefined;
    return timeline.all().find((c) => c.item.kind === 'request' && c.item.request.id === target.id)?.id;
  }

  $effect(() => {
    const target = app.view.focusItem;
    void rows;
    if (!target || target.key !== key || !scroller || raw) return;
    const id = itemOf(target);
    const row = id ? timeline.rowOf(id) : undefined;
    const i = row ? position.get(row.id) : undefined;
    if (i === undefined) {
      // An open request or notice without an item here (a subagent's) follows the last row,
      // once the timeline has loaded.
      const open = target.kind && rows.length ? scroller.querySelector<HTMLElement>(`[data-open="${target.kind}:${CSS.escape(target.id)}"]`) : null;
      if (open) {
        untrack(() => {
          app.view.focusItem = null;
          stick = anchoring = false;
          highlight(open, !!target.control);
        });
      }
      return;
    }
    untrack(() => {
      app.view.focusItem = null;
      focusing = true;
      stick = false;
      anchoring = false;
      scroller!.scrollTop = Math.max(0, index.offset(i) - viewport / 3);
      requestAnimationFrame(() => {
        focusing = false;
        const el = scroller?.querySelector<HTMLElement>(`[data-item="${CSS.escape(id!)}"]`);
        if (el) highlight(el, !!target.control);
      });
    });
  });

</script>

{#if raw && feed}
  <RawView {s} {feed} focus={raw} />
{:else}
  {#snippet divider()}
    <div class="fresh" role="separator" aria-label="Started fresh"><span>Started fresh</span></div>
  {/snippet}
  <div class="timeline" data-pane="session" tabindex="-1" aria-label="Timeline" bind:this={scroller} onscroll={onScroll}>
    <div class="body">
      {#if timeline.trimmed}<div class="muted small trimmed">{timeline.trimmed} earlier items not kept</div>{/if}
      {#if !rows.length}
        <div class="placeholder">
          {#if s.preview && !s.requests.length}<p class="preview">{s.preview}</p>{/if}
          {#if s.state === 'starting'}<p class="muted"><span class="spin"></span> starting agent…</p>{/if}
          {#if unloaded}
            <button class="btn sm load" data-load-transcript title="Wakes {agentName}" aria-label="Load the transcript, waking {agentName}" disabled={!app.client.online} onclick={() => app.loadTranscript(s)}>Load transcript</button>
          {/if}
        </div>
      {/if}
      <div style:height="{padTop}px" aria-hidden="true"></div>
      {#each shown as cell (cell.id)}
        <div class="row" data-row={cell.id} use:measure>
          {#if fresh.before.has(cell.id)}{@render divider()}{/if}
          <ItemView {cell} />
        </div>
      {/each}
      <div style:height="{padBottom}px" aria-hidden="true"></div>
      {#each fresh.trailing as a (a.native_id)}{@render divider()}{/each}
      <OpenCards {s} {timeline} />
    </div>
  </div>
{/if}

<style>
  .timeline { flex: 1; overflow-y: auto; min-height: 0; outline: none; position: relative; font-size: 15px; line-height: 1.6; }
  /* A short timeline sits at the bottom, next to the composer. */
  .body { padding: 4px 40px 16px; max-width: 900px; width: 100%; margin: 0 auto; min-height: 100%; display: flex; flex-direction: column; justify-content: flex-end; }
  .row { padding: 7px 0; }
  /* A quiet run is only a small gap between turns. */
  .row:has(:global(.run.bare)) { padding: 0; }
  .placeholder { display: flex; flex-direction: column; }
  .preview { color: var(--fg); margin: 0; }
  .load { align-self: flex-start; margin-top: 8px; }
  .trimmed { text-align: center; padding: 6px; }
  .fresh { display: flex; align-items: center; gap: 10px; margin: 6px 0 12px; font-size: 12px; color: var(--muted); }
  .fresh::before, .fresh::after { content: ''; flex: 1; border-top: 1px dashed var(--line); }
  /* The right padding is the gutter for the items' details buttons. */
  @media (max-width: 760px) { .body { padding: 4px 22px 12px 16px; } }
</style>
