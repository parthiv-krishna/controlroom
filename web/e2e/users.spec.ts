import { expect, test, type Page } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };
import type { UiSessionSummary } from '../src/lib/protocol';
import { ALPHA, S, calls, emitState, start } from './helpers';

// Users and sharing: the model accounts (Settings › Models) are an admin's, so a user who isn't
// one has no Models tab, no "Not set up", no "Used by" and no way there from a credential problem
// (it says to ask an admin), and their model pickers ask for the models alone; an agent that may
// have more than one user says who on its page, once; a user with no agent is told none is shared
// with them. The fixture's user is an admin unless `?member`.
const VIEWPORTS = [
  { name: 'desktop', viewport: { width: 1440, height: 900 }, mobile: false },
  { name: 'phone', viewport: { width: 390, height: 844 }, mobile: true },
] as const;

const list = (page: Page) => page.getByRole('listbox', { name: 'Session list' });

async function openSettings(page: Page) {
  await page.getByRole('button', { name: 'Settings' }).first().click();
  return page.getByRole('dialog', { name: 'Settings' });
}

/** Opens alpha's Agent page from Settings › Agents. */
async function agentPage(page: Page) {
  const settings = await openSettings(page);
  await settings.getByRole('tab', { name: 'Agents' }).click();
  await settings.getByRole('button', { name: 'Open the page of agent-alpha' }).click();
  const agentPage = page.locator('[data-agent-page="agent-alpha"]');
  await expect(agentPage.getByRole('heading', { name: 'agent-alpha' })).toBeVisible();
  return agentPage;
}

const session = (id: string) => (fixture.snapshot.sessions as UiSessionSummary[]).find((s) => s.id === id)!;
const problem = { provider: 'openai-codex', label: 'ChatGPT (Codex)', sign_in: true, reason: 'refreshing openai-codex failed: invalid_grant', at: 1767592800000 };

for (const v of VIEWPORTS) {
  test.describe(`users on a ${v.name}`, () => {
    test.use({ viewport: v.viewport, hasTouch: v.mobile, isMobile: v.mobile });

    test('a user who is no admin: no Models tab, no account setup, and a credential problem says to ask an admin', async ({ page }) => {
      await start(page, v.mobile ? undefined : S.blog, 'paused&member');
      if (v.mobile) await list(page).locator(`[data-session="${S.blog}"]`).click();
      // The model picker asks for the models of the user's agents alone.
      await expect.poll(async () => (await calls(page, 'models.catalog')).length).toBeGreaterThan(0);
      // A credential problem is an admin's to fix.
      await emitState(page, [{ kind: 'session_upserted', session: { ...session(S.blog), credential_problem: problem } }]);
      const line = page.locator('[data-attention]');
      await expect(line.locator('.what')).toHaveText('Ask an admin to fix the ChatGPT (Codex) sign-in');
      await expect(line.getByRole('button', { name: /Settings › Models/ })).toHaveCount(0);

      if (v.mobile) await page.getByRole('button', { name: '‹ Sessions' }).click();
      const settings = await openSettings(page);
      await expect(settings.getByRole('tab')).toHaveText(['Agents', 'Notifications', 'General']);
      await expect(settings.getByRole('tab', { name: 'Agents' })).toHaveAttribute('aria-selected', 'true');
      await page.keyboard.press('Escape');
      const agent = await agentPage(page);
      await expect(agent.locator('[data-accounts] .tag')).toHaveText(ALPHA.declaration.accounts);
      await expect(agent.locator('[data-unset]')).toHaveCount(0);
      expect(await calls(page, 'models.list')).toEqual([]);
      expect(await calls(page, 'models.accounts')).toEqual([]);
    });

    test('an admin keeps Models and its way there', async ({ page }) => {
      await start(page);
      const settings = await openSettings(page);
      await expect(settings.getByRole('tab')).toHaveText(['Models', 'Agents', 'Notifications', 'General']);
      await expect(settings.getByRole('tab', { name: 'Models' })).toHaveAttribute('aria-selected', 'true');
    });

    test('an agent that may have more users says whom it is shared with, once', async ({ page }) => {
      await start(page);
      let agent = await agentPage(page);
      await expect(agent.locator('[data-shared-with]')).toHaveCount(0);
      const shared = { ...ALPHA, declaration: { ...ALPHA.declaration, access: { users: ['alice', 'bob'], groups: ['staff'] } } };
      await emitState(page, [{ kind: 'agent_changed', agent: shared }]);
      agent = page.locator('[data-agent-page="agent-alpha"]');
      await expect(agent.locator('[data-shared-with]')).toHaveText('Shared with alice, bob, staff (group)');
      await expect(page.getByText(/Shared with/).filter({ visible: true })).toHaveCount(1);
    });

    test('a user with no agent: none is shared with them', async ({ page }) => {
      await start(page, undefined, 'paused&member');
      await emitState(page, [{ kind: 'agent_removed', name: 'agent-alpha' }]);
      const empty = list(page).locator('[data-no-agent]');
      await expect(empty).toHaveText('No agents shared with you');
      await expect(page.getByRole('button', { name: 'New session', exact: true })).toBeDisabled();
      const settings = await openSettings(page);
      await expect(settings.locator('[data-no-agent]')).toHaveText('No agents shared with you');
    });
  });
}
