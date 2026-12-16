import { expect, test, type Page } from '@playwright/test';
import { closeSettings, header, lastReply, login, newSession, openSession, openSessionId, send, step, toolCalls } from './helpers';

// Two agents, each a microVM: a session on each, answered by its own agent's pi; neither agent
// knows the other's session (the test script looks inside both VMs). Stopping agent-beta leaves
// agent-alpha working, and a call to agent-beta says it is stopped and offers Start; started
// again, it answers. A changed configuration of agent-beta (the script switches the host) waits
// while its session runs a command, and restarts the agent once nothing is busy.

/** Settings › General's row of `agent`. */
async function agentRow(page: Page, agent: string) {
  await page.getByRole('button', { name: 'Settings' }).first().click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('tab', { name: 'General' }).click();
  return settings.locator(`[data-agent="${agent}"]`);
}

test('two agents: their own sessions, one stopped and started, a changed configuration applied at a safe point', async ({ page }) => {
  await login(page, 'Laptop');
  const away = page.locator('[data-agent-link]');
  await expect(away).toHaveCount(0);

  await newSession(page, { name: 'on-alpha', prompt: 'Hello alpha', agent: 'agent-alpha' });
  await expect(lastReply(page)).toHaveText('Alpha here.');
  await expect(header(page).getByLabel('Agent agent-alpha')).toBeVisible();
  const alpha = openSessionId(page);
  await newSession(page, { name: 'on-beta', prompt: 'Hello beta', agent: 'agent-beta' });
  await expect(lastReply(page)).toHaveText('Beta here.');
  await expect(header(page).getByLabel('Agent agent-beta')).toBeVisible();
  const beta = openSessionId(page);
  await step('isolation', { alpha, beta });

  // Stopped, agent-beta says so where it is used; agent-alpha keeps working.
  const row = await agentRow(page, 'agent-beta');
  await row.getByRole('button', { name: 'Stop agent-beta' }).click();
  await expect(row.locator('.state')).toHaveText('Stopped', { timeout: 120_000 });
  await closeSettings(page);
  await expect(away).toContainText('agent-beta is stopped');
  // The prompt isn't sent (it stays in the composer), and the toast offers Start.
  await page.getByLabel('Message').fill('Still there?');
  await page.getByLabel('Message').press('Enter');
  const toast = page.locator('.toasts .toast').filter({ hasText: 'agent-beta is stopped' });
  await expect(toast.getByRole('button', { name: 'Start agent-beta' })).toBeVisible();
  await expect(page.getByLabel('Message')).toHaveValue('Still there?');
  await page.getByLabel('Message').fill('');
  await openSession(page, 'on-alpha');
  await send(page, 'Still there?');
  await expect(lastReply(page)).toHaveText('Alpha is still here.');
  await step('stopped');

  // Started again from the line that says it is stopped, agent-beta answers.
  await away.getByRole('button', { name: 'Start agent-beta' }).click();
  await expect(away).toHaveCount(0, { timeout: 120_000 });
  await openSession(page, 'on-beta');
  await send(page, 'Back?');
  await expect(lastReply(page)).toHaveText('Beta is back.');

  // A new configuration of agent-beta, while its session runs a command: it waits.
  await send(page, 'Wait for the gate');
  const wait = toolCalls(page, '# wait');
  await expect(wait).toHaveClass(/s-running/);
  await step('configured');
  const waiting = await agentRow(page, 'agent-beta');
  await expect(waiting.getByText('Update waiting')).toBeVisible();
  await closeSettings(page);
  await step('busy');
  // Once the command is done and nothing is busy, the agent restarts on its new configuration.
  await expect(wait).toHaveClass(/s-completed/, { timeout: 120_000 });
  await expect(lastReply(page)).toHaveText('Done waiting.');
  await step('restarted');
  const restarted = await agentRow(page, 'agent-beta');
  await expect(restarted.getByText('Update waiting')).toHaveCount(0);
  await expect(restarted.locator('.state')).toHaveText('Running', { timeout: 120_000 });
  await closeSettings(page);
  await send(page, 'After the restart?');
  await expect(lastReply(page)).toHaveText('Beta after the restart.');
});
