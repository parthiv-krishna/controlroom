<script lang="ts">
  // Settings: a large fixed-size modal, or a full page via the expand button (the choice persists).
  // Esc closes. Models is an admin's only.
  import { useApp } from '../app/app.svelte';
  import type { SettingsTab } from '../app/view.svelte';
  import AgentsTab from './AgentsTab.svelte';
  import Icon from '../ui/Icon.svelte';
  import Modal from '../ui/Modal.svelte';
  import DevicesTab from './DevicesTab.svelte';
  import ModelsTab from './ModelsTab.svelte';
  import NotificationsTab from './NotificationsTab.svelte';
  import GeneralTab from './GeneralTab.svelte';

  let { page }: { page: boolean } = $props();
  const app = useApp();
  const ALL: [SettingsTab, string][] = [['models', 'Models'], ['agents', 'Agents'], ['notifications', 'Notifications'], ['general', 'General']];
  // Models (the model accounts) is the admins' only.
  const TABS = $derived(app.admin ? ALL : ALL.filter(([t]) => t !== 'models'));
  const tab = $derived(app.view.settings === 'models' && !app.admin ? 'agents' : (app.view.settings ?? 'agents'));

  const close = () => (app.view.settings = null);
</script>

<Modal label="Settings" wide {page} oncancel={close}>
  <div class="sh">
    <h3>Settings</h3><span class="sp"></span>
    {#if app.desk}
      <button class="ic" title={app.prefs.settingsPage ? 'Show as dialog' : 'Expand to full page'} aria-label={app.prefs.settingsPage ? 'Show as dialog' : 'Expand to full page'} onclick={() => (app.prefs.settingsPage = !app.prefs.settingsPage)}><Icon name={app.prefs.settingsPage ? 'collapse' : 'expand'} /></button>
    {/if}
    <button class="ic" title="Close (Esc)" aria-label="Close settings" onclick={close}><Icon name="close" /></button>
  </div>
  <div class="tabs" role="tablist">
    {#each TABS as [t, label] (t)}
      <button class="tab" class:on={tab === t} role="tab" aria-selected={tab === t} onclick={() => (app.view.settings = t)}>{label}</button>
    {/each}
  </div>
  <div class="body" role="tabpanel">
    {#if tab === 'models'}<ModelsTab />
    {:else if tab === 'agents'}<AgentsTab />
    {:else if tab === 'notifications'}<NotificationsTab /><div class="sec-h">Devices</div><DevicesTab />
    {:else}<GeneralTab />{/if}
  </div>
</Modal>

<style>
  .sh { display: flex; align-items: center; gap: 4px; }
  .ic { background: none; border: none; color: var(--muted); width: 30px; height: 30px; border-radius: 7px; display: grid; place-items: center; cursor: pointer; }
  .ic:hover { background: var(--bg3); color: var(--fg); }
  .tabs { display: flex; gap: 4px; border-bottom: 1px solid var(--line); overflow-x: auto; flex: none; }
  .tab { background: none; border: none; color: var(--muted); padding: 6px 12px; cursor: pointer; font: inherit; border-bottom: 2px solid transparent; white-space: nowrap; }
  .tab.on { color: var(--fg); border-bottom-color: var(--accent); }
  .body { flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 10px; padding: 4px 2px 40px; }
</style>
