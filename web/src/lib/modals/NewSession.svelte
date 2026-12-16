<script lang="ts">
  // New session: name, tasks (pre-filled when started from a task, incl. "+ New task …"), first
  // message, and optionally its working directory in the agent's VM (by default
  // ~/work/<name>-<id8>, created if missing). Creating needs the agent to be reached.
  import { newOpId, useApp } from '../app/app.svelte';
  import type { NewSessionPreset } from '../app/view.svelte';
  import { describeError } from '../api/errors';
  import { textContent } from '../model/misc';
  import { columnLabel } from '../model/tasks';
  import Modal from '../ui/Modal.svelte';
  import TagInput, { type Suggestion } from '../ui/TagInput.svelte';

  let { preset }: { preset: NewSessionPreset } = $props();
  const app = useApp();
  const feed = app.client.feed;
  const close = () => (app.view.modal = null);

  let name = $state('');
  let workdir = $state('');
  const agent = $derived(feed.agent);
  // svelte-ignore state_referenced_locally
  let prompt = $state(preset.prompt ?? '');
  // svelte-ignore state_referenced_locally
  let tasks = $state<string[]>(preset.tasks?.slice() ?? []);
  let busy = $state(false);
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
    if (busy || !agent.reachable) return;
    error = null;
    busy = true;
    try {
      const r = await app.client.request('session.create', {
        op_id: newOpId(),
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
  <label class="field"><span>Name</span><input placeholder="Optional" bind:value={name} data-autofocus /></label>
  <div class="field"><span>Tasks</span><TagInput label="Tasks" bind:values={tasks} suggest={suggestTasks} chip={taskChip} placeholder="Add to a task…" empty="Type to find a task" /></div>
  <label class="field"><span>Prompt</span><textarea rows="3" placeholder="Optional" bind:value={prompt}></textarea></label>
  <label class="field"><span>Directory</span><input aria-label="Working directory" placeholder="~/work/…" title="Absolute or under ~/; created if missing" autocomplete="off" spellcheck="false" bind:value={workdir} /></label>
  {#if !agent.name}<div class="small warn-t" role="status">No agent</div>
  {:else if !agent.reachable}<div class="small warn-t" role="status">Can't reach the agent</div>{/if}
  {#if error}<div class="small bad-t" role="alert">{error}</div>{/if}
  <div class="acts">
    <button class="btn" onclick={close}><span class="kbd">Esc</span> Cancel</button>
    <button class="btn primary" disabled={busy || !app.client.online || !agent.reachable} onclick={create}><span class="kbd">↵</span> Create</button>
  </div>
</Modal>

<style>
  .field { display: flex; flex-direction: column; gap: 4px; font-size: 13px; color: var(--muted); }
  .acts { display: flex; justify-content: flex-end; gap: 8px; margin-top: 6px; }
</style>
