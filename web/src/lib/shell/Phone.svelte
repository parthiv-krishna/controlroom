<script lang="ts">
  // Phone (≤ 760px): a header with settings and the bell, bottom tabs (Sessions · Tasks), the list
  // then a full-screen conversation (or an agent's page) with ‹ back; menus and dialogs are sheets.
  import AgentPage from '../agents/AgentPage.svelte';
  import { useApp } from '../app/app.svelte';
  import SessionList from '../list/SessionList.svelte';
  import { notes } from '../model/notifications';
  import NotificationsPanel from '../notifications/NotificationsPanel.svelte';
  import SessionPane from '../session/SessionPane.svelte';
  import TasksPane from '../tasks/TasksPane.svelte';
  import Icon from '../ui/Icon.svelte';

  const app = useApp();
  const view = app.view;
  const cur = $derived(app.current);
  const n = $derived(notes(app.sessions));
  const hot = $derived(n.blocking.length > 0 || n.alerts.some((a) => a.kind === 'problem'));
  const agentPage = $derived(view.page === 'sessions' ? view.agentPage : null);
  const detail = $derived(!!agentPage || (view.page === 'sessions' && view.phoneDetail && !!cur));
</script>

<div class="phone" class:detail>
  {#if !detail}
    <header class="top">
      <h1 class="nm">controlroom</h1>
      <button class="bell" aria-label="Settings" title="Settings" onclick={() => app.openSettings()}><Icon name="gear" size={18} /></button>
      <button class="bell" class:on={view.notesOpen} aria-label="Notifications" onclick={() => app.toggleNotes()}>
        <Icon name="bell" size={18} />{#if n.total}<span class="bn" class:hot>{n.total}</span>{/if}
      </button>
    </header>
  {/if}
  {#if view.notesOpen}<NotificationsPanel overlay />{/if}
  <main class="main">
    {#if view.page === 'tasks'}
      <TasksPane />
    {:else if agentPage}
      <AgentPage name={agentPage} />
    {:else if detail && cur}
      <div class="back"><button onclick={() => (view.phoneDetail = false)}>‹ Sessions</button></div>
      <div class="conv"><SessionPane s={cur} header /></div>
    {:else}
      <SessionList title={false} />
    {/if}
  </main>
  {#if !detail}
    <nav class="tabs" aria-label="Pages">
      <button class:on={view.page === 'sessions'} onclick={() => { view.page = 'sessions'; view.phoneDetail = false; view.agentPage = null; }}>Sessions</button>
      <button class:on={view.page === 'tasks'} onclick={() => (view.page = 'tasks')}>Tasks</button>
    </nav>
  {/if}
</div>

<style>
  .phone { display: grid; height: 100%; grid-template-rows: auto minmax(0, 1fr) auto; }
  .phone.detail { grid-template-rows: minmax(0, 1fr); }
  .top { display: flex; align-items: center; gap: 8px; padding: env(safe-area-inset-top) 12px 0; height: calc(52px + env(safe-area-inset-top)); border-bottom: 1px solid var(--line); }
  .nm { flex: 1; min-width: 0; margin: 0; padding: 6px 4px; font-size: 16px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .bell { position: relative; background: none; border: none; color: var(--muted); width: 40px; height: 40px; border-radius: 9px; display: grid; place-items: center; cursor: pointer; }
  .bell.on { background: var(--bg3); color: var(--fg); }
  .bn { position: absolute; top: 2px; right: 1px; min-width: 16px; height: 16px; padding: 0 4px; border-radius: 8px; background: var(--bg3); color: var(--fg); font-size: 10px; font-weight: 700; display: grid; place-items: center; }
  .bn.hot { background: var(--warn); color: #fff; }
  .main { min-height: 0; overflow: hidden; display: flex; flex-direction: column; }
  .main > :global(.list) { flex: 1; }
  .back { display: flex; align-items: center; gap: 10px; padding: calc(env(safe-area-inset-top) + 8px) 18px 0 8px; }
  .back button { background: none; border: none; color: var(--fg); font: inherit; font-size: 16px; padding: 8px 10px; cursor: pointer; }
  .conv { flex: 1; min-height: 0; }
  .tabs { display: grid; grid-template-columns: 1fr 1fr; gap: 6px; padding: 6px 10px calc(env(safe-area-inset-bottom) + 6px); border-top: 1px solid var(--line); background: var(--bg2); }
  .tabs button { height: 44px; border-radius: 12px; border: none; background: none; color: var(--muted); font: inherit; font-size: 14px; cursor: pointer; }
  .tabs button.on { background: var(--bg3); color: var(--fg); font-weight: 600; }
</style>
