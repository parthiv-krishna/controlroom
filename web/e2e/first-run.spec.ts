import { expect, test, type Page } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };
import type { Fixture } from '../src/lib/api/fixture';
import { FIRST_PROMPT, FRESH_ID, firstSession } from '../src/lib/api/fixture-fresh';
import { advance, agent, calls, emitState, start } from './helpers';

// A fresh deployment (`?fresh`): one declared agent, asleep (its VM never started), no sessions,
// signed in as an admin. The list says what to do: "No sessions yet", New session, and the agent
// with its state; New session shows the agent the session runs on (a line, not a picker); creating
// wakes the agent ("Waking…" while the call waits), then the session opens at its first reply.
// Once a session exists the list is quiet again.
const VIEWPORTS = [
  { name: 'desktop', viewport: { width: 1440, height: 900 }, mobile: false },
  { name: 'phone', viewport: { width: 390, height: 844 }, mobile: true },
] as const;

const empty = (page: Page) => page.locator('[data-no-sessions]');
const dialog = (page: Page) => page.getByRole('dialog', { name: 'New session' });
/** The first session as the server shows it once made: its prompt sent, its run under way. */
const created = { ...firstSession(fixture as unknown as Fixture), state: 'working' as const };

for (const v of VIEWPORTS) {
  test.describe(`a fresh deployment on a ${v.name}`, () => {
    test.use({ viewport: v.viewport, hasTouch: v.mobile, isMobile: v.mobile });

    test('the empty state names the sleeping agent, and its first session wakes it and opens at the reply', async ({ page }) => {
      await start(page, undefined, 'fresh&paused');
      await expect(empty(page).getByText('No sessions yet', { exact: true })).toBeVisible();
      const line = empty(page).locator('[data-agent="agent-alpha"]');
      await expect(line).toContainText('agent-alpha');
      await expect(line).toContainText('Asleep until you start a session');
      await expect(empty(page).getByRole('button', { name: 'Open Settings, Agents' })).toBeVisible();
      await expect(page.getByText(/Select a session|Nothing matches/)).toHaveCount(0);

      // New session: the agent is a line, not a picker.
      await empty(page).getByRole('button', { name: 'New session', exact: true }).click();
      const agentLine = dialog(page).locator('[data-agent="agent-alpha"]');
      await expect(agentLine).toContainText('agent-alpha');
      await expect(agentLine.locator('[data-agent-note]')).toHaveText('Asleep until you start a session');
      await expect(dialog(page).getByRole('button', { name: 'Agent', exact: true })).toHaveCount(0);
      await expect(dialog(page).getByRole('status')).toHaveCount(0);

      // Creating wakes it: the call waits for it meanwhile.
      await page.evaluate(() => window.__fixture?.hold('session.create'));
      await dialog(page).getByLabel('Prompt').fill(FIRST_PROMPT);
      const create = dialog(page).getByRole('button', { name: /Create$/ });
      await create.click();
      await expect(agentLine.locator('[data-agent-note]')).toHaveText('Waking…');
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-alpha', 'waking') }]);
      await expect(agentLine.locator('[data-agent-note]')).toHaveText('Waking…');
      await expect(create).toBeDisabled();
      const [call] = await calls(page, 'session.create');
      expect(call.params).toMatchObject({ agent: 'agent-alpha', prompt: { content: [{ kind: 'text', text: FIRST_PROMPT }] } });

      // Awake: the server makes the session and answers; the session opens at its first reply.
      await emitState(page, [
        { kind: 'agent_changed', agent: agent('agent-alpha', 'running') },
        { kind: 'session_upserted', session: created },
      ]);
      await page.evaluate((session) => window.__fixture?.reply('session.create', { session, prompt: { outcome: 'sent' } }), created);
      await expect(dialog(page)).toHaveCount(0);
      await expect.poll(async () => (await calls(page, 'session.subscribe')).map((c) => (c.params as { id: string }).id)).toContain(FRESH_ID);
      expect(await advance(page, FRESH_ID, 2)).toBe(2);
      const timeline = page.getByRole('main').getByLabel('Timeline');
      await expect(timeline.locator('[data-item="fresh-reply"]')).toContainText('What should we start on?');

      // Quiet once a session exists.
      await expect(empty(page)).toHaveCount(0);
      await expect(page.getByText(/Asleep|Sleeping|Waking/).filter({ visible: true })).toHaveCount(0);
    });

    test('a stopped agent: the filter bar says so once, with Start', async ({ page }) => {
      await start(page, undefined, 'fresh&paused');
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-alpha', 'stopped') }]);
      await expect(page.getByText('Agent stopped').filter({ visible: true })).toHaveCount(1);
      await expect(page.getByRole('button', { name: 'Start agent-alpha' })).toHaveCount(1);
      const line = empty(page).locator('[data-agent="agent-alpha"]');
      await expect(line).toHaveText('agent-alpha');
    });

    test('two agents: each with its state and its own New session', async ({ page }) => {
      await start(page, undefined, 'fresh&paused');
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-beta', 'running', ['openai-codex']) }]);
      await expect(empty(page).getByText('No sessions yet', { exact: true })).toBeVisible();
      await expect(empty(page).getByRole('button', { name: 'Agent agent-alpha: Sleeping' })).toBeVisible();
      await expect(empty(page).getByRole('button', { name: 'Agent agent-beta: Running' })).toBeVisible();
      await expect(empty(page).getByRole('button', { name: /^New session on / })).toHaveCount(2);
      await empty(page).getByRole('button', { name: 'New session on agent-beta' }).click();
      await expect(dialog(page).getByRole('button', { name: 'Agent', exact: true })).toContainText('agent-beta');
    });
  });
}

test('Settings › Agents, from the empty state: agents are declared in Nix (for an admin)', async ({ page }) => {
  await start(page, undefined, 'fresh&paused');
  await empty(page).getByRole('button', { name: 'Open Settings, Agents' }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await expect(settings.getByRole('tab', { name: 'Agents' })).toHaveAttribute('aria-selected', 'true');
  await expect(settings.getByRole('button', { name: 'Open the page of agent-alpha (Sleeping)', exact: true })).toBeVisible();
  await expect(settings.locator('[data-declared]')).toHaveText("Agents are declared in the server's NixOS configuration.");
  await expect(settings.getByRole('button', { name: /New agent/ })).toHaveCount(0);
});

test('a user who is not an admin: the empty state without the way to Settings', async ({ page }) => {
  await start(page, undefined, 'fresh&paused&member');
  await expect(empty(page).getByRole('button', { name: 'New session', exact: true })).toBeVisible();
  await expect(empty(page).getByRole('button', { name: 'Open Settings, Agents' })).toHaveCount(0);
  await page.getByRole('button', { name: 'Settings' }).first().click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await expect(settings.getByRole('button', { name: 'Open the page of agent-alpha (Sleeping)', exact: true })).toBeVisible();
  await expect(settings.locator('[data-declared]')).toHaveCount(0);
});
