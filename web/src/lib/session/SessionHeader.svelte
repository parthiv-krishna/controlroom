<script lang="ts">
  // The session header, two lines. First: the editable title (it shrinks last), status and a ⋯ menu
  // (todo, schedules, link to task, a terminal in its directory, restart agent, mark read/unread,
  // raw, archive). Second, wrapping: badges, options, the agent (when there are two or more; it
  // opens the agent's page), parent and task chips, and the usage statusline.
  import { useApp } from '../app/app.svelte';
  import { onSession } from '../app/app.svelte';
  import { agentDetail, agentDown, asleep, isCached, namesAgents } from '../model/agents';
  import { displayName } from '../model/filters';
  import { displayStatus } from '../model/status';
  import { columnLabel, tasksFor } from '../model/tasks';
  import type { SessionDetail, UiSessionSummary } from '../protocol';
  import EditableTitle from '../ui/EditableTitle.svelte';
  import ActionMenu, { type MenuAction } from '../ui/ActionMenu.svelte';
  import StatusIcon from '../ui/StatusIcon.svelte';
  import AgentOptions from './AgentOptions.svelte';
  import SessionBadges from './SessionBadges.svelte';
  import Statusline from './Statusline.svelte';

  let { s, detail }: { s: UiSessionSummary; detail: SessionDetail | null } = $props();
  const app = useApp();
  const own = $derived(app.client.feed.agents.get(s.agent));
  const agent = $derived(namesAgents(app.client.feed.agentList) ? own : undefined);
  const status = $derived(displayStatus(s, own));
  /** Why Restart agent and Terminal wait: the session's agent doesn't run (one that sleeps wakes for them). */
  const agentWaits = $derived(isCached(own) && !asleep(own) ? (agentDown(own) ? 'Start the agent first' : 'Wait for the agent') : null);
  const tasks = $derived(tasksFor(app.tasks, s));
  const parent = $derived(s.parent_id ? app.client.feed.sessions.get(s.parent_id) : undefined);
  const key = $derived(s.id);
  const schedules = $derived(app.client.feed.scheduleList.filter((x) => x.session_id === s.id).length);
  const schedulesShown = $derived(app.view.panels['schedules:' + key] ?? false);
  const todoShown = $derived(app.view.panels['todo:' + key] ?? false);
  const online = $derived(app.client.online);
  const actions = $derived.by((): MenuAction[] => [
    { label: 'Todo', checked: todoShown, run: () => (app.view.panels['todo:' + key] = !todoShown) },
    { label: schedules ? `Schedules (${schedules})` : 'Schedules', checked: schedulesShown, run: () => (app.view.panels['schedules:' + key] = !schedulesShown) },
    { label: tasks.length ? 'Tasks…' : 'Link to task…', run: () => (app.view.modal = { kind: 'link-tasks', session: { id: s.id } }) },
    { label: 'Terminal', hint: agentWaits ?? "A shell in the agent's VM, in this session's directory", disabled: !online || !!agentWaits, run: () => void app.terminals.open(s.agent, s.workdir) },
    ...(s.state !== 'closed'
      ? [{ label: 'Restart agent', hint: agentWaits ?? 'Relaunch with the current credentials, model access and defaults', disabled: !online || s.state === 'starting' || !!agentWaits, run: () => void app.restartAgent(s) }]
      : []),
    s.unread
      ? { label: 'Mark read', disabled: !online, run: () => app.markRead(s) }
      : { label: 'Mark unread', disabled: !online, run: () => void app.client.call('session.mark_unread', onSession(s)) },
    { label: 'Raw transcript', run: () => (app.view.raw[key] = { from: null, to: null, item: null }) },
    s.state !== 'closed'
      ? { label: 'Archive', key: 'e', disabled: !online, run: () => void app.archive(s) }
      : { label: 'Unarchive', key: 'e', disabled: !online, run: () => void app.unarchive(s) },
  ]);
</script>

<div class="head" data-pane="header">
  <div class="title">
    <EditableTitle heading value={displayName(s)} editKey={key} onsave={(name) => app.client.call('session.update', { ...onSession(s), name })} />
    <span class="status" title={status.title}><StatusIcon kind={status.kind} still={status.still} /> {status.label}</span>
    <span class="sp"></span>
    <ActionMenu label="Session actions" {actions} />
  </div>
  <div class="meta">
    <SessionBadges {s} {detail} />
    <AgentOptions {s} />
    {#if agent}{@const a = agent}<button class="chip agent" title="Agent {a.name}: {agentDetail(a)}" aria-label="Agent {a.name}" onclick={() => app.openAgent(a.name)}>{a.name}</button>{/if}
    {#if parent}{@const p = parent}<button class="chip parent" title="Parent session: {displayName(p)}" onclick={() => app.open(p)}>↑ {displayName(p)}</button>{/if}
    {#each tasks as t (t.id)}<button class="chip task" title="Task: {t.title} ({columnLabel(t.status)})" aria-label="Task {t.title}" onclick={() => app.openTask(t.id)}><span aria-hidden="true">◆</span><span class="tt"> {t.title}</span></button>{/each}
    <Statusline {s} />
  </div>
</div>

<style>
  .head { flex: 1; min-width: 0; }
  /* The title shrinks last: status and ⋯ never wrap below it. */
  .title { display: flex; align-items: center; gap: 10px; min-width: 0; }
  .title > :global(.et) { flex: 0 1 auto; min-width: 0; }
  .status { flex: none; display: inline-flex; align-items: center; gap: 5px; font-size: 12.5px; white-space: nowrap; }
  .title > :global(.am) { flex: none; }
  .meta { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; margin-top: 6px; min-width: 0; }
  .chip { font: inherit; font-size: 12px; padding: 1px 8px; border-radius: 5px; background: var(--bg3); border: none; color: var(--fg); cursor: pointer; max-width: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .chip:hover { background: color-mix(in srgb, var(--accent) 15%, var(--bg3)); }
  .parent { color: var(--muted); }
  /* A phone shows a task as ◆ (its name in the tooltip). */
  @media (max-width: 760px) { .tt { display: none; } }
</style>
