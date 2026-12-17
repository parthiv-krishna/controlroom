import { expect, test, type Page } from '@playwright/test';
import { S, agent, calls, emitState, moveTo, start } from './helpers';

// Idle agents: a sleeping agent's sessions keep their actions (sending wakes it). With two or more
// agents its section says "Sleeping" and its rows are dimmed as asleep; with one agent nothing does
// (Settings › Agents and the Agent page say it, with Wake). Waking shows once, above the open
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

    test('one agent: it sleeps quietly, and says so only in Settings › Agents and on its page', async ({ page }) => {
      await start(page, v.mobile ? undefined : S.blog);
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-alpha', 'sleeping') }]);
      await expect(list(page).locator('[data-session]').first()).toBeVisible();
      await expect(page.locator('[data-cached]')).toHaveCount(0);
      await expect(page.locator('[data-agent-link]')).toHaveCount(0);
      await expect(page.locator('[data-agent-section]')).toHaveCount(0);
      await expect(page.getByText(/Sleeping|asleep|Waking/).filter({ visible: true })).toHaveCount(0);
      // New session takes it: creating wakes it.
      await page.getByRole('button', { name: 'New session', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'New session' });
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
      await expect(agentPage.getByRole('button', { name: 'Start agent-alpha' })).toHaveCount(0);
      await expect(agentPage.getByText('Session settings', { exact: true })).toHaveCount(0);
      await agentPage.getByRole('button', { name: 'Wake agent-alpha' }).click();
      await expect.poll(async () => (await calls(page, 'agent.start')).map((c) => c.params)).toEqual([{ agent: 'agent-alpha' }]);
    });
  });
}
