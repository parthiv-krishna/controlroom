<script lang="ts">
  // What hasn't been dealt with, one entry per session and thing, one or two lines each: Needs you
  // (a session's blocking requests: the oldest and "+N"), Questions (non-blocking; agents keep
  // working), Alerts (agent notices and sessions with a problem, newest first), Finished.
  // Clicking an entry opens the session at it (a request is answered there). Their text lives in
  // the transcript and the attention line: on desktop, the open session's entries say only how
  // many requests, or a notice's level.
  import { useApp } from '../app/app.svelte';
  import { onSession } from '../app/app.svelte';
  import { displayName } from '../model/filters';
  import { notes, problemText, type Alert, type RequestNote } from '../model/notifications';
  import { ago } from '../model/status';
  import type { SessionSummary } from '../protocol';
  import { dismissNotice, reveal } from '../session/actions';
  import Icon from '../ui/Icon.svelte';
  import { markdownLine } from '../ui/markdown';
  import StatusIcon from '../ui/StatusIcon.svelte';

  let { overlay = false }: { overlay?: boolean } = $props();
  const app = useApp();
  const n = $derived(notes(app.sessions, app.desk ? (app.view.current?.id ?? null) : null));
  const online = $derived(app.client.online);
  const blocking = $derived<[string, string, RequestNote[]]>(['blocking', 'Needs you', n.blocking]);
  const questions = $derived<[string, string, RequestNote[]]>(['questions', 'Questions', n.questions]);

  /** Where an entry leads in its session's timeline. */
  type Target = { request: string } | { notice: string } | null;

  /** Opens the session (at a request or notice, if given); clicks on the entry's controls don't. */
  function openAt(e: Event, s: SessionSummary, target: Target) {
    if (e.target !== e.currentTarget && (e.target as HTMLElement).closest('button, input, textarea, a')) return;
    if (!app.desk) app.view.notesOpen = false;
    app.open(s);
    if (target) reveal(app, s, target);
  }
  const isOn = (s: SessionSummary) => !!app.view.current && app.view.current.id === s.id;
  /** The notice's text is in view in the open session's transcript (desktop). */
  const inView = (s: SessionSummary) => app.desk && isOn(s);
</script>

{#snippet head(s: SessionSummary, at: number)}
  <div class="ch"><StatusIcon kind={app.status(s).kind} still={app.status(s).still} /><b>{displayName(s)}</b><span class="t">{ago(at)}</span></div>
{/snippet}

{#snippet entry(s: SessionSummary, target: Target, kind: string, body: import('svelte').Snippet)}
  <div class="card k-{kind}" class:on={isOn(s)} role="button" tabindex="0" onclick={(e) => openAt(e, s, target)} onkeydown={(e) => { if (e.key === 'Enter' && e.target === e.currentTarget) openAt(e, s, target); }}>
    {@render body()}
  </div>
{/snippet}

{#snippet requests([kind, label, cards]: [string, string, RequestNote[]])}
  {#if cards.length}
    <div class="sec">{label}</div>
    {#each cards as c (c.s.id)}
      {@const first = c.reqs[0]}
      {#snippet body()}
        {@render head(c.s, c.reqs.at(-1)!.created_at)}
        <div class="what" data-request={first.id}>
          <span class="lv"><Icon name={first.blocking ? 'flag' : 'flagOutline'} size={12} /></span>
          {#if inView(c.s)}
            <span class="tx">{c.reqs.length} {kind === 'questions' ? 'question' : 'request'}{c.reqs.length === 1 ? '' : 's'}</span>
          {:else}
            <span class="tx">{first.title}</span>
            {#if c.reqs.length > 1}<span class="more" aria-label="and {c.reqs.length - 1} more">+{c.reqs.length - 1}</span>{/if}
          {/if}
        </div>
      {/snippet}
      {@render entry(c.s, { request: first.id }, kind, body)}
    {/each}
  {/if}
{/snippet}

{#snippet alert(a: Alert)}
  {#snippet body()}
    {@render head(a.s, a.at)}
    {#if a.kind === 'notice'}
      {@const level = a.notice.level === 'error' ? 'error' : 'warning'}
      <div class="what" data-notice={a.notice.item_id}>
        <span class="lv lv-{level}"><Icon name={level === 'error' ? 'cross' : 'warn'} size={12} label={level === 'error' ? 'Error' : 'Warning'} /></span>
        <span class="tx">{inView(a.s) ? (level === 'error' ? 'Agent error' : 'Agent warning') : markdownLine(a.notice.text)}</span>
        <button class="btn xs ghost" aria-label="Dismiss {level} notice" disabled={!online} onclick={() => dismissNotice(app, a.s, a.notice)}>Dismiss</button>
      </div>
    {:else}
      {@const s = a.s}
      <div class="what">
        <span class="tx">{problemText(s)}</span>
        {#if (s.state === 'interrupted' || s.state === 'dormant') && s.resumable}<button class="btn xs primary" disabled={!online} onclick={() => app.client.call('session.resume', onSession(s))}>Resume</button>{/if}
        {#if s.state === 'interrupted' || s.state === 'failed'}<button class="btn xs" disabled={!online} onclick={() => (app.view.modal = { kind: 'start-fresh', session: { id: s.id } })}>Start fresh</button>{/if}
        {#if s.unread}<button class="btn xs ghost" disabled={!online} onclick={() => app.markRead(s)}>Dismiss</button>{/if}
      </div>
    {/if}
  {/snippet}
  {@render entry(a.s, a.kind === 'notice' ? { notice: a.notice.item_id } : null, a.kind, body)}
{/snippet}

<aside class="np" class:overlay aria-label="Notifications" data-pane="notifications">
  <div class="nh">
    <b>Notifications</b>{#if n.total}<span class="count">{n.total}</span>{/if}<span class="sp"></span>
    {#if !app.desk}<button class="x" aria-label="Close" onclick={() => (app.view.notesOpen = false)}>×</button>{/if}
  </div>
  <div class="nb">
    {@render requests(blocking)}
    {@render requests(questions)}
    {#if n.alerts.length}
      <div class="sec">Alerts</div>
      {#each n.alerts as a (a.key)}{@render alert(a)}{/each}
    {/if}
    {#if n.finished.length}
      <div class="sec">Finished{#if n.finished.length > 1}<button class="link" disabled={!online} onclick={() => n.finished.forEach((s) => app.markRead(s))}>Mark all read</button>{/if}</div>
      {#each n.finished as s (s.id)}
        {#snippet body()}
          {@render head(s, s.updated_at)}
          <div class="what"><span class="tx">{s.preview}</span><button class="btn xs ghost" disabled={!online} onclick={() => app.markRead(s)}>Mark read</button></div>
        {/snippet}
        {@render entry(s, null, 'finished', body)}
      {/each}
    {/if}
    {#if !n.total}<div class="empty-n">All caught up</div>{/if}
  </div>
</aside>

<style>
  .np { grid-area: notes; display: flex; flex-direction: column; min-height: 0; background: var(--bg); border-left: 1px solid var(--line); }
  .np.overlay { position: fixed; top: 0; right: 0; bottom: 0; width: var(--notes-w, 360px); z-index: 70; box-shadow: -18px 0 50px rgba(0, 0, 0, 0.14); }
  .nh { display: flex; align-items: center; gap: 8px; height: var(--top-h); padding: 0 12px 0 16px; border-bottom: 1px solid var(--line); flex: none; }
  .count { font-size: 11px; color: var(--muted); background: var(--bg3); border-radius: 999px; padding: 0 7px; }
  .x { background: none; border: none; color: var(--muted); font-size: 24px; cursor: pointer; }
  .nb { flex: 1; overflow-y: auto; padding: 4px 10px 52px; }
  .sec { display: flex; align-items: center; gap: 8px; font-size: 11.5px; color: var(--muted); padding: 14px 4px 6px; }
  .link { margin-left: auto; background: none; border: none; color: var(--muted); font: inherit; font-size: 11.5px; cursor: pointer; }
  .link:hover { color: var(--fg); text-decoration: underline; }
  .card { background: var(--bg2); border: 1px solid var(--line); border-radius: 10px; padding: 8px 11px; margin-bottom: 7px; cursor: pointer; display: flex; flex-direction: column; gap: 4px; }
  .card:hover { border-color: color-mix(in srgb, var(--muted) 60%, var(--line)); }
  .card.on { border-color: var(--fg); }
  .ch { display: flex; align-items: center; gap: 7px; min-width: 0; }
  .ch b { flex: 1; font-size: 13.5px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .t { font-size: 11px; color: var(--muted); flex: none; }
  .what { display: flex; align-items: center; gap: 6px; font-size: 13px; padding-left: 21px; min-width: 0; }
  .tx { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .what .btn { flex: none; }
  .lv { flex: none; color: var(--warn); }
  .lv-error { color: var(--bad); }
  .k-blocking .lv { color: var(--warn); }
  .more { flex: none; font-size: 11px; font-weight: 650; padding: 0 6px; border-radius: 999px; background: var(--bg3); }
  .empty-n { color: var(--muted); text-align: center; padding: 50px 10px; font-size: 13.5px; }
  @media (max-width: 760px) {
    .np.overlay { left: 0; width: auto; padding-top: env(safe-area-inset-top); z-index: 85; }
    .what .btn { padding: 5px 10px; }
  }
</style>
