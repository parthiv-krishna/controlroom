<script lang="ts">
  // The session's one attention line above the transcript (model/attention): the most urgent item,
  // its first action and "+N" for the rest. A click lists every item with its actions (a popover;
  // a bottom sheet on phones). Requests and notices act where they occur in the timeline; their
  // items here point there ("Show"). A failed run that couldn't reach the model provider says so,
  // with its error and the sandbox proxy's warning as the details. Takes no space when nothing
  // needs the user.
  import { onSession, useApp } from '../app/app.svelte';
  import { AC_WAITING, attentionItems, type AttentionItem } from '../model/attention';
  import { ago, connLabel, duration } from '../model/status';
  import type { FeedSession, ModelUnreachable, SessionDetail } from '../protocol';
  import { dismissable } from '../ui/actions';
  import Icon from '../ui/Icon.svelte';
  import type { IconName } from '../ui/icons';
  import { markdownLine } from '../ui/markdown';
  import { dismissNotice, raiseBudget, reveal, setAutoContinue } from './actions';
  import { openNotices, openRequests } from './requests';

  let { s, detail }: { s: FeedSession; detail: SessionDetail | null } = $props();
  const app = useApp();
  const timeline = $derived(app.client.sessions.get(s.id)?.timeline);
  const items = $derived(
    attentionItems({
      s,
      requests: openRequests(s, timeline?.requests ?? new Map()),
      notices: openNotices(s, timeline?.notices ?? new Map()),
      machines: app.client.feed.machines,
      autoContinue: detail?.auto_continue ?? (s.todo && AC_WAITING.has(s.todo.auto_continue) ? { status: s.todo.auto_continue, reason: null, runs_used: 0, budget: 0 } : null),
    }),
  );
  const top = $derived(items[0]);
  const online = $derived(app.client.online);
  let open = $state(false);
  let anchor: HTMLElement | undefined = $state();

  interface Action {
    label: string;
    aria?: string;
    primary?: boolean;
    danger?: boolean;
    /** Works while the server can't be reached (it only scrolls or opens a view). */
    local?: boolean;
    run: () => unknown;
  }

  /** What the item says, in one line. Notices say only their level here: their text is in the transcript. */
  function label(it: AttentionItem, full: boolean): string {
    switch (it.kind) {
      case 'request': return it.req.title;
      case 'notice': return full ? markdownLine(it.notice.text) : it.notice.level === 'error' ? 'Agent error' : 'Agent warning';
      case 'credential': return `${it.problem.label} ${it.problem.sign_in ? 'sign-in' : 'key'} needs attention`;
      case 'machine': return `${it.machine.name} ${connLabel(it.machine)}`;
      case 'auto_continue': return it.ac.status === 'budget' ? 'Auto-continue budget used' : `Auto-continue ${it.ac.status}`;
      case 'state':
        if (it.state === 'failed') return s.model_unreachable ? "Can't reach the model provider" : s.last_error ? `Turn failed: ${s.last_error}` : 'Turn failed';
        if (it.state === 'interrupted') return 'Interrupted';
        if (it.state === 'dormant') return s.resumable ? 'Agent asleep' : "Can't resume";
        return s.closed_at ? `Archived ${ago(s.closed_at)}` : 'Archived';
    }
  }

  function title(it: AttentionItem): string | undefined {
    switch (it.kind) {
      case 'credential': return it.problem.reason;
      case 'machine': return `Unreachable since ${ago(it.machine.last_seen)}. Tool calls there wait up to ${duration(it.machine.grace_s * 1000)}.`;
      case 'auto_continue': return it.ac.reason ?? undefined;
      case 'state': return it.state === 'failed' && s.model_unreachable ? unreachableDetail(s.model_unreachable) : undefined;
      default: return undefined;
    }
  }

  function icon(it: AttentionItem): IconName {
    switch (it.kind) {
      case 'request': return it.req.blocking ? 'flag' : 'flagOutline';
      case 'notice': return it.notice.level === 'error' ? 'cross' : 'warn';
      case 'machine': return 'chain';
      case 'auto_continue': return 'clock';
      case 'state': return it.state === 'closed' ? 'archive' : it.state === 'dormant' ? 'clock' : 'cross';
      default: return 'warn';
    }
  }

  /** How serious the item looks: `bad` for problems, `warn` for what blocks the agent. */
  function tone(it: AttentionItem): 'bad' | 'warn' | 'plain' {
    if (it.kind === 'credential' || (it.kind === 'state' && (it.state === 'failed' || it.state === 'interrupted')) || (it.kind === 'notice' && it.notice.level === 'error')) return 'bad';
    if ((it.kind === 'request' && it.req.blocking) || it.kind === 'machine' || it.kind === 'notice') return 'warn';
    return 'plain';
  }

  const show = (target: { request: string } | { notice: string }): Action => ({
    label: 'Show',
    aria: 'Show it in the transcript',
    local: true,
    run: () => {
      open = false;
      reveal(app, s, target);
    },
  });
  const startFresh: Action = { label: 'Start fresh…', run: () => (app.view.modal = { kind: 'start-fresh', session: { id: s.id } }) };
  const resume: Action = { label: 'Resume', primary: true, run: () => app.client.call('session.resume', onSession(s)) };

  function actions(it: AttentionItem): Action[] {
    switch (it.kind) {
      case 'request':
        return [{ ...show({ request: it.req.id }), aria: `Show the request “${it.req.title}”` }];
      case 'notice': {
        const level = it.notice.level === 'error' ? 'error' : 'warning';
        return [
          { ...show({ notice: it.notice.item_id }), aria: `Show the ${level} notice` },
          { label: 'Dismiss', aria: `Dismiss ${level} notice`, run: () => dismissNotice(app, s, it.notice) },
        ];
      }
      case 'credential': {
        const what = it.problem.sign_in ? 'sign-in' : 'key';
        return [{ label: 'Settings › Models', aria: `Open Settings › Models to fix the ${it.problem.label} ${what}`, local: true, run: () => app.openSettings('models') }];
      }
      case 'machine': {
        const m = it.machine;
        if (m.connectivity.state === 'incompatible') return [{ label: 'Upgrade', aria: `Upgrade the daemon on ${m.name}`, primary: true, run: () => app.client.call('machines.upgrade', { machine_id: m.id }) }];
        if (m.connectivity.state === 'action_required') return [{ label: 'Fix…', aria: `Fix the connection to ${m.name} in Settings › Machines`, local: true, run: () => app.openSettings('machines') }];
        return [{ label: 'Retry', aria: `Retry connecting to ${m.name}`, run: () => app.client.call('machines.reconnect', { machine_id: m.id }) }];
      }
      case 'auto_continue': {
        const ac = it.ac;
        return ac.status === 'budget'
          ? [{ label: 'Raise budget…', primary: true, run: () => raiseBudget(app, s, ac) }]
          : [{ label: 'Resume', aria: 'Resume auto-continue', primary: true, run: () => setAutoContinue(app, s, true) }];
      }
      case 'state':
        switch (it.state) {
          case 'failed': return [...(s.unread ? [{ label: 'Dismiss', aria: 'Dismiss the failure', run: () => app.markRead(s) }] : []), startFresh];
          case 'interrupted': return [...(s.resumable ? [resume] : []), startFresh];
          case 'dormant': return s.resumable ? [{ ...resume, label: 'Wake', aria: 'Wake the agent' }] : [{ ...startFresh, primary: true }];
          case 'closed': return [{ label: 'Unarchive', run: () => app.unarchive(s) }, { label: 'Delete…', danger: true, run: () => app.remove(s) }];
        }
    }
  }

  /** A model-unreachable failure's details: the run's error and the sandbox proxy's last warning. */
  const unreachableDetail = (p: ModelUnreachable) => (p.proxy_log ? `${p.error}\nSandbox proxy: ${p.proxy_log}` : p.error);
  /** The failed state of a run that couldn't reach the model provider (`[data-model-unreachable]`). */
  const unreachable = (it: AttentionItem) => (it.kind === 'state' && it.state === 'failed' && !!s.model_unreachable) || undefined;

  /** The machine an item is about, for the VM specs' `[data-machine-banner]`. */
  const machineOf = (it: AttentionItem) => (it.kind === 'machine' ? it.machine.name : undefined);
</script>

{#snippet buttons(list: Action[])}
  {#each list as a (a.label)}
    <button class="btn xs" class:primary={a.primary} class:danger={a.danger} aria-label={a.aria} disabled={!a.local && !online} onclick={a.run}>{a.label}</button>
  {/each}
{/snippet}

{#if top}
  <div class="att t-{tone(top)}" data-attention data-machine-banner={machineOf(top)} data-model-unreachable={unreachable(top)} role="group" aria-label="Needs attention" bind:this={anchor}>
    <button class="lead" aria-haspopup="dialog" aria-expanded={open} title={title(top)} onclick={() => (open = !open)}>
      <Icon name={icon(top)} size={13} />
      <span class="what">{label(top, false)}</span>
      {#if items.length > 1}<span class="more" aria-label="and {items.length - 1} more">+{items.length - 1}</span>{/if}
    </button>
    <span class="acts">{@render buttons(actions(top).slice(0, 1))}</span>
    {#if open}
      <div class="pop" role="dialog" aria-label="Needs attention" use:dismissable={{ close: () => (open = false), anchor }}>
        <ul>
          {#each items as it (it.key)}
            <li class="t-{tone(it)}" data-attention-item={it.kind} data-machine-banner={machineOf(it)} data-model-unreachable={unreachable(it)} title={title(it)}>
              <Icon name={icon(it)} size={13} />
              {#if unreachable(it) && s.model_unreachable}
                <span class="what two"><span>{label(it, true)}</span><span class="sub">{unreachableDetail(s.model_unreachable)}</span></span>
              {:else}
                <span class="what">{label(it, true)}</span>
              {/if}
              <span class="acts">{@render buttons(actions(it))}</span>
            </li>
          {/each}
        </ul>
      </div>
    {/if}
  </div>
{/if}

<style>
  .att {
    position: relative; flex: none; display: flex; align-items: center; gap: 6px; margin: 6px auto 0; max-width: 820px; width: calc(100% - 80px);
    padding: 2px 6px 2px 4px; border-radius: 8px; background: var(--bg3); font-size: 13px; min-width: 0;
  }
  .att.t-warn { background: color-mix(in srgb, var(--warn) 13%, var(--bg2)); }
  .att.t-bad { background: color-mix(in srgb, var(--bad) 13%, var(--bg2)); }
  .lead {
    flex: 1; min-width: 0; display: flex; align-items: center; gap: 7px; background: none; border: none; font: inherit; color: var(--fg);
    padding: 4px 6px; border-radius: 6px; cursor: pointer; text-align: left;
  }
  .lead:hover, .lead[aria-expanded='true'] { background: color-mix(in srgb, var(--fg) 6%, transparent); }
  .t-warn > .lead :global(svg), li.t-warn > :global(svg) { color: var(--warn); }
  .t-bad > .lead :global(svg), li.t-bad > :global(svg) { color: var(--bad); }
  .what { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .more { flex: none; font-size: 11.5px; font-weight: 650; padding: 0 6px; border-radius: 999px; background: color-mix(in srgb, var(--fg) 10%, transparent); color: var(--fg); }
  .acts { flex: none; display: inline-flex; gap: 4px; }
  .pop {
    position: absolute; z-index: 60; top: calc(100% + 6px); left: 0; right: 0; max-height: min(60vh, 520px); overflow-y: auto;
    background: var(--bg2); border: 1px solid var(--line); border-radius: 10px; box-shadow: var(--shadow); padding: 4px 8px;
  }
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: flex; align-items: center; gap: 8px; padding: 7px 2px; border-top: 1px solid var(--line); }
  li:first-child { border-top: none; }
  li .what { flex: 1; }
  .two { display: flex; flex-direction: column; }
  .sub { font-size: 12px; color: var(--muted); white-space: pre-wrap; overflow-wrap: anywhere; }
  @media (max-width: 760px) {
    .att { width: auto; margin: 6px 12px 0; }
    .pop {
      position: fixed; left: 0; right: 0; bottom: 0; top: auto; max-height: 70dvh; border-radius: 16px 16px 0 0;
      padding: 8px 14px calc(env(safe-area-inset-bottom) + 10px); z-index: 90;
    }
    li { padding: 9px 2px; }
    li .what { white-space: normal; display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; }
    .acts .btn { padding: 6px 11px; }
  }
</style>
