<script lang="ts">
  // New session: its agent (picked when there are two or more, else a read-only line; by default the
  // agent of the group it was started from, of the open Agent page or of the open session, else the
  // first that takes calls; beside it that it sleeps, or wakes for the new session), name, tasks (pre-filled when started from a task, incl. "+ New task …"), first message,
  // and optionally its working directory in the agent's VM (by default ~/work/<name>-<id8>,
  // created if missing). Creating needs the agent to take calls (a sleeping one wakes for it); a
  // stopped one can be started from here.
  import { newOpId, useApp } from '../app/app.svelte';
  import type { NewSessionPreset } from '../app/view.svelte';
  import { describeError } from '../api/errors';
  import AgentDot from '../agents/AgentDot.svelte';
  import { agentDetail, agentProblem, asleepNote, defaultAgent, namesAgents } from '../model/agents';
  import { textContent } from '../model/misc';
  import { columnLabel } from '../model/tasks';
  import Dropdown from '../ui/Dropdown.svelte';
  import Modal from '../ui/Modal.svelte';
  import TagInput, { type Suggestion } from '../ui/TagInput.svelte';

  let { preset }: { preset: NewSessionPreset } = $props();
  const app = useApp();
  const feed = app.client.feed;
  const close = () => (app.view.modal = null);

  let name = $state('');
  let workdir = $state('');
  const named = $derived(namesAgents(feed.agentList));
  let picked = $state<string | null>(null);
  // svelte-ignore state_referenced_locally
  const inGroup = preset.agent ?? app.view.agentPage ?? app.current?.agent;
  const agent = $derived((picked ? feed.agents.get(picked) : undefined) ?? defaultAgent(feed.agentList, inGroup));
  const problem = $derived(agentProblem(agent, named));
  // svelte-ignore state_referenced_locally
  let prompt = $state(preset.prompt ?? '');
  // svelte-ignore state_referenced_locally
  let tasks = $state<string[]>(preset.tasks?.slice() ?? []);
  let busy = $state(false);
  const note = $derived(agent ? asleepNote(agent, busy) : null);
  let error = $state<string | null>(null);

  function suggestTasks(q: string, picked: string[]): Suggestion[] {
    const t = q.trim().toLowerCase();
    const order: Record<string, number> = { doing: 0, review: 1, todo: 2, backlog: 3 };
    const out: Suggestion[] = app.tasks
      .filter((x) => !picked.includes(x.id) && x.status !== 'done' && (!t || x.title.toLowerCase().includes(t)))
      .sort((a, b) => (order[a.status] ?? 4) - (order[b.status] ?? 4))
      .slice(0, 12)
      .map((x) => ({ value: x.id, label: x.title, hint: columnLabel(x.status) }));
    if (t && !app.tasks.some((x) => x.title.toLowerCase() === t)) out.push({ value: 'new:' + q.trim(), label: `+ New task “${q.trim()}”`, isNew: true });
    return out;
  }

  async function create() {
    if (busy || !agent || problem) return;
    error = null;
    busy = true;
    try {
      const r = await app.client.request('session.create', {
        op_id: newOpId(),
        agent: agent.name,
        name: name.trim() || null,
        workdir: workdir.trim() || null,
        // The first message goes in the same call (the server overwrites its origin), and existing
        // tasks are linked (and moved to In progress) by the server.
        prompt: prompt.trim() ? { content: textContent(prompt.trim()), origin: { kind: 'user', device: app.client.deviceRef } } : null,
        task_ids: tasks.filter((v) => !v.startsWith('new:')),
      });
      const id = r.session.id;
      for (const v of tasks.filter((v) => v.startsWith('new:'))) {
        await app.client.call('tasks.create', { title: v.slice(4), status: 'doing', links: [id] });
      }
      close();
      app.open({ id });
    } catch (e) {
      error = describeError(e);
    } finally {
      busy = false;
    }
  }
</script>

{#snippet taskChip(v: string)}
  {#if v.startsWith('new:')}<span class="muted">new ·</span> {v.slice(4)}{:else}{feed.tasks.get(v)?.title ?? v}{/if}
{/snippet}

<Modal label="New session" oncancel={close} onprimary={create}>
  <h3>New session</h3>
  {#if named && agent}
    <div class="field">
      <span>Agent</span><Dropdown label="Agent" value={agent.name} options={feed.agentList.map((a) => ({ value: a.name, label: a.name, hint: agentProblem(a, false) ?? undefined }))} onchange={(v) => (picked = v)} />
      <span class="small" data-agent-note aria-live="polite">{note ?? ''}</span>
    </div>
  {:else if agent}
    <div class="field">
      <span>Agent</span>
      <div class="agent" data-agent={agent.name} title={agentDetail(agent)}><AgentDot {agent} /><span class="nm">{agent.name}</span><span class="small" data-agent-note aria-live="polite">{note ?? ''}</span></div>
    </div>
  {/if}
  <label class="field"><span>Name</span><input placeholder="Optional" bind:value={name} data-autofocus /></label>
  <div class="field"><span>Tasks</span><TagInput label="Tasks" bind:values={tasks} suggest={suggestTasks} chip={taskChip} placeholder="Add to a task…" empty="Type to find a task" /></div>
  <label class="field"><span>Prompt</span><textarea rows="3" placeholder="Optional" bind:value={prompt}></textarea></label>
  <label class="field"><span>Directory</span><input aria-label="Working directory" placeholder="~/work/…" title="Absolute or under ~/; created if missing" autocomplete="off" spellcheck="false" bind:value={workdir} /></label>
  {#if problem}
    <div class="small warn-t problem" role="status" title={agent ? agentDetail(agent) : app.admin ? "Declare an agent in the server's NixOS configuration" : undefined}>
      {problem}
      {#if agent?.state === 'stopped'}{@const name = agent.name}<button class="btn xs" aria-label="Start {name}" disabled={!app.client.online} onclick={() => app.agentAction(name, 'start')}>Start</button>{/if}
    </div>
  {/if}
  {#if error}<div class="small bad-t" role="alert">{error}</div>{/if}
  <div class="acts">
    <button class="btn" onclick={close}><span class="kbd">Esc</span> Cancel</button>
    <button class="btn primary" disabled={busy || !app.client.online || !!problem} onclick={create}><span class="kbd">↵</span> Create</button>
  </div>
</Modal>

<style>
  .field { display: flex; flex-direction: column; gap: 4px; font-size: 13px; color: var(--muted); }
  .problem { display: flex; align-items: center; gap: 8px; }
  .agent { display: flex; align-items: center; gap: 7px; min-width: 0; color: var(--fg); padding: 2px 0; }
  .nm { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  [data-agent-note] { color: var(--muted); white-space: nowrap; }
  [data-agent-note]:empty { display: none; }
  .acts { display: flex; justify-content: flex-end; gap: 8px; margin-top: 6px; }
</style>
