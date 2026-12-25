import { expect, test, type Page } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };
import type { UiSessionSummary } from '../src/lib/protocol';
import { S, agent, calls, emitState, moveTo, start } from './helpers';
import { Server } from './server';

// Idle agents: a sleeping agent's sessions keep their actions (sending wakes it). With two or more
// agents its section says "Sleeping" and its rows are dimmed as asleep; with one agent nothing does
// (New session, Settings › Agents and the Agent page say it, the last two with Wake). Waking shows once, above the open
// session's composer.
const VIEWPORTS = [
  { name: 'desktop', viewport: { width: 1440, height: 900 }, mobile: false },
  { name: 'phone', viewport: { width: 390, height: 844 }, mobile: true },
] as const;

const list = (page: Page) => page.getByRole('listbox', { name: 'Session list' });
const section = (page: Page, name: string) => page.locator(`[data-agent-section="${name}"]`);
const beta = (state: 'sleeping' | 'waking' | 'running') => ({ kind: 'agent_changed' as const, agent: agent('agent-beta', state, ['openai-codex']) });

for (const v of VIEWPORTS) {
  test.describe(`a sleeping agent on a ${v.name}`, () => {
    test.use({ viewport: v.viewport, hasTouch: v.mobile, isMobile: v.mobile });

    test('two agents: its section says so, its sessions keep their actions, and sending wakes it', async ({ page }) => {
      await start(page, v.mobile ? undefined : S.svelte);
      await emitState(page, [beta('sleeping')]);
      await moveTo(page, 'agent-beta', [S.svelte, S.flaky]);
      const header = section(page, 'agent-beta');
      await expect(header.locator('[data-agent-state]')).toHaveText('Sleeping');
      await expect(list(page).getByText('Sleeping', { exact: true })).toHaveCount(1);
      await expect(header.locator('[data-session][data-cached]')).toHaveCount(2);
      await expect(header.locator(`[data-session="${S.svelte}"]`)).toContainText(', asleep');
      await expect(section(page, 'agent-alpha').locator('[data-cached]')).toHaveCount(0);
      // Its popover offers Wake, not Start.
      await header.getByRole('button', { name: 'Agent agent-beta: Sleeping' }).click();
      const pop = page.getByRole('dialog', { name: 'Agent agent-beta' });
      await expect(pop.getByRole('button', { name: 'Start agent-beta' })).toHaveCount(0);
      await pop.getByRole('button', { name: 'Wake agent-beta' }).click();
      await expect.poll(async () => (await calls(page, 'agent.start')).map((c) => c.params)).toEqual([{ agent: 'agent-beta' }]);

      // The open session: nothing waits on the agent, and the composer sends.
      if (v.mobile) await page.locator(`[data-session="${S.svelte}"]`).click();
      await expect(page.locator('[data-attention]', { hasText: 'agent-beta' })).toHaveCount(0);
      const composer = page.locator('[data-pane="composer"]');
      await composer.getByLabel('Message').fill('Still there?');
      await composer.getByRole('button', { name: /Send|Queue/ }).click();
      await expect.poll(async () => (await calls(page, 'session.prompt')).map((c) => (c.params as { id: string }).id)).toEqual([S.svelte]);
      // Waking: said once, above the composer; the section shows only its dot.
      await emitState(page, [beta('waking')]);
      await expect(page.locator('[data-waking]')).toHaveText('Waking agent-beta…');
      await expect(page.getByText(/Waking/).filter({ visible: true })).toHaveCount(1);
      if (!v.mobile) await expect(header.locator('[data-agent-state]')).toHaveCount(0);
      await emitState(page, [beta('running')]);
      await expect(page.locator('[data-waking]')).toHaveCount(0);
      await expect(page.locator('[data-cached]')).toHaveCount(0);
    });

    test('one agent: it sleeps quietly, and says so only in New session, Settings › Agents and on its page', async ({ page }) => {
      await start(page, v.mobile ? undefined : S.blog);
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-alpha', 'sleeping') }]);
      await expect(list(page).locator('[data-session]').first()).toBeVisible();
      await expect(page.locator('[data-cached]')).toHaveCount(0);
      await expect(page.locator('[data-agent-link]')).toHaveCount(0);
      await expect(page.locator('[data-agent-section]')).toHaveCount(0);
      await expect(page.getByText(/Sleeping|asleep|Waking/).filter({ visible: true })).toHaveCount(0);
      // New session takes it, and says it sleeps until then: creating wakes it.
      await page.getByRole('button', { name: 'New session', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'New session' });
      await expect(dialog.locator('[data-agent="agent-alpha"] [data-agent-note]')).toHaveText('Asleep until you start a session');
      await expect(dialog.getByRole('status')).toHaveCount(0);
      await expect(dialog.getByRole('button', { name: /Create$/ })).toBeEnabled();
      await page.keyboard.press('Escape');
      if (!v.mobile) {
        // Sending wakes it: the one line says so, without naming it.
        await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-alpha', 'waking') }]);
        await expect(page.locator('[data-waking]')).toHaveText('Waking the agent…');
        await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-alpha', 'sleeping') }]);
        await expect(page.locator('[data-waking]')).toHaveCount(0);
      }
      await page.getByRole('button', { name: 'Settings' }).first().click();
      const settings = page.getByRole('dialog', { name: 'Settings' });
      await settings.getByRole('tab', { name: 'Agents' }).click();
      await settings.getByRole('button', { name: 'Open the page of agent-alpha (Sleeping)', exact: true }).click();
      const agentPage = page.locator('[data-agent-page="agent-alpha"]');
      await expect(agentPage.locator('.state')).toHaveText('Sleeping');
      await expect(agentPage.locator('[data-idle-stop]')).toHaveText('Sleeps after 30 min idle');
      await expect(agentPage.locator('[data-idle-terminals]')).toHaveText('It never sleeps while a terminal is open: close terminals with ×.');
      await expect(agentPage.getByRole('button', { name: 'Start agent-alpha' })).toHaveCount(0);
      await expect(agentPage.getByText('Session settings', { exact: true })).toHaveCount(0);
      await agentPage.getByRole('button', { name: 'Wake agent-alpha' }).click();
      await expect.poll(async () => (await calls(page, 'agent.start')).map((c) => c.params)).toEqual([{ agent: 'agent-alpha' }]);
    });
  });
}

// A page load, a reload and a reconnect never wake a sleeping agent: its sessions aren't opened
// for the user, and an open one keeps what it shows until the user opens it, sends or loads its
// transcript (each wakes the agent). Against the real transport and a mocked server.
test.describe('a sleeping agent across reloads and reconnects', () => {
  // Every session but one is on the sleeping agent-alpha, listed first.
  const sessions = (fixture.snapshot.sessions as UiSessionSummary[]).map((s) => (s.id === S.blog ? { ...s, agent: 'agent-beta' } : s));
  const snapshot = { ...fixture.snapshot, sessions, agents: [agent('agent-alpha', 'sleeping'), agent('agent-beta', 'running')] };
  const subscribed = (server: Server) => server.calls.filter((c) => c.method === 'session.subscribe').map((c) => c.params.id);
  const wakes = (server: Server) => server.calls.filter((c) => c.method === 'agent.start');
  /** Waits for `method` on `id` (sent after anything the page did before). */
  const gate = (server: Server, method: string, id: string, after = 0) =>
    expect.poll(() => server.calls.slice(after).some((c) => c.method === method && c.params.id === id)).toBe(true);

  async function load(page: Page, server: Server, session?: string): Promise<void> {
    await server.install(page);
    await page.goto(`/?ws${session ? `#/s/${session}` : ''}`);
    await expect(list(page)).toBeVisible();
  }

  test('a page load opens the most urgent session of a running agent', async ({ page }) => {
    const server = new Server(snapshot);
    await load(page, server);
    await expect.poll(() => subscribed(server)).toEqual([S.blog]);
    await expect(page.locator(`[data-session="${S.blog}"]`)).toHaveAttribute('aria-selected', 'true');
    // Opening one of the sleeping agent's sessions is the user's: it wakes the agent.
    await page.locator(`[data-session="${S.flaky}"]`).click();
    await expect.poll(() => subscribed(server)).toEqual([S.blog, S.flaky]);
    expect(wakes(server)).toEqual([]);
  });

  test('reloading or reconnecting on its open session subscribes nothing until the user loads it', async ({ page }) => {
    const server = new Server(snapshot);
    // The open session is unread: its read mark follows anything the page subscribes on load.
    await load(page, server, S.svelte);
    await gate(server, 'session.mark_read', S.svelte);
    const loadButton = page.getByRole('button', { name: 'Load the transcript, waking agent-alpha' });
    await expect(loadButton).toHaveText('Load transcript');
    await page.reload();
    await expect(list(page)).toBeVisible();
    await gate(server, 'session.mark_read', S.svelte, server.calls.findIndex((c) => c.socket === 1));
    await expect(loadButton).toBeVisible();
    // A reconnect: the resync, then a read mark sent after it.
    const before = server.calls.length;
    server.drop();
    await expect.poll(() => server.sockets.length).toBe(3);
    await expect.poll(() => server.methods(2)).toContain('state.subscribe');
    await page.getByRole('button', { name: 'Settings' }).first().click();
    await expect.poll(() => server.methods(2)).toContain('models.list');
    await page.keyboard.press('Escape');
    expect(server.calls.length).toBeGreaterThan(before);
    expect(subscribed(server)).toEqual([]);
    expect(wakes(server)).toEqual([]);
    await expect(loadButton).toBeVisible();

    await loadButton.click();
    await expect.poll(() => subscribed(server)).toEqual([S.svelte]);
    await expect(loadButton).toHaveCount(0);
  });

  test('its open session subscribes once the agent runs again', async ({ page }) => {
    const server = new Server(snapshot);
    await load(page, server, S.svelte);
    await gate(server, 'session.mark_read', S.svelte);
    expect(subscribed(server)).toEqual([]);
    server.emitState([{ kind: 'agent_changed', agent: agent('agent-alpha', 'running') }]);
    await expect.poll(() => subscribed(server)).toEqual([S.svelte]);
    expect(wakes(server)).toEqual([]);
  });

  test('sending to its open session loads the transcript too', async ({ page }) => {
    const server = new Server(snapshot);
    await load(page, server, S.svelte);
    await gate(server, 'session.mark_read', S.svelte);
    expect(subscribed(server)).toEqual([]);
    const composer = page.locator('[data-pane="composer"]');
    await composer.getByLabel('Message').fill('Still there?');
    await composer.getByRole('button', { name: /Send|Queue/ }).click();
    await expect.poll(() => server.calls.filter((c) => c.method === 'session.prompt').map((c) => c.params.id)).toEqual([S.svelte]);
    await expect.poll(() => subscribed(server)).toEqual([S.svelte]);
  });
});
