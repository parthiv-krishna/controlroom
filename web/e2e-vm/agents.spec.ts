import { expect, test, type Page } from '@playwright/test';
import { header, lastReply, login, newSession, openSession, openSessionId, send, step, toolCalls } from './helpers';

// Two agents, each a microVM: the session list is grouped by agent, a session on each is answered
// by its own agent's pi; neither agent knows the other's session (the test script looks inside both
// VMs). agent-beta never started (no autostart): it sleeps and offers Wake, and its first session
// wakes it, the call waiting until it is back. A CONNECT the egress refused (the script makes one in agent-alpha's VM) is on the Agent
// page's egress log. Stopping agent-beta leaves agent-alpha working, and a call to agent-beta says
// it is stopped and offers Start; started again, it answers. A changed configuration of agent-beta
// (the script switches the host) waits while its session runs a command, and restarts the agent
// once nothing is busy.

/** The session list's section of `agent`. */
const section = (page: Page, agent: string) => page.locator(`[data-agent-section="${agent}"]`);

/** Opens the popover of `agent`'s group header. */
async function agentMenu(page: Page, agent: string) {
  await section(page, agent).getByRole('button', { name: new RegExp(`^Agent ${agent}: `) }).click();
  return page.getByRole('dialog', { name: `Agent ${agent}` });
}

test('two agents: their own sessions, a never-started one woken by its first session, one stopped and started, a changed configuration applied at a safe point', async ({ page }) => {
  await login(page, 'Laptop');
  await expect(page.locator('[data-agent-section]')).toHaveCount(2);
  await expect(page.locator('[data-agent-link]')).toHaveCount(0);

  await newSession(page, { name: 'on-alpha', prompt: 'Hello alpha', agent: 'agent-alpha' });
  await expect(lastReply(page)).toHaveText('Alpha here.');
  await expect(header(page).getByLabel('Agent agent-alpha')).toBeVisible();
  const alpha = openSessionId(page);
  await expect(section(page, 'agent-beta').locator('[data-agent-state]')).toHaveText('Sleeping');
  await expect((await agentMenu(page, 'agent-beta')).getByRole('button', { name: 'Wake agent-beta' })).toBeVisible();
  await page.keyboard.press('Escape');
  await newSession(page, { name: 'on-beta', prompt: 'Hello beta', agent: 'agent-beta' });
  await expect(lastReply(page)).toHaveText('Beta here.');
  await expect(header(page).getByLabel('Agent agent-beta')).toBeVisible();
  const beta = openSessionId(page);
  await expect(section(page, 'agent-beta').locator(`[data-session="${beta}"]`)).toBeVisible();
  await step('isolation', { alpha, beta });

  // The egress refused a CONNECT from agent-alpha's VM: its Agent page lists it.
  await step('egress');
  await (await agentMenu(page, 'agent-alpha')).getByRole('button', { name: 'Open the page of agent-alpha' }).click();
  const agentPage = page.locator('[data-agent-page="agent-alpha"]');
  await agentPage.getByLabel('Denied only').check();
  await agentPage.getByRole('button', { name: 'Refresh the egress log' }).click();
  const denied = agentPage.getByRole('table', { name: 'Egress log' }).locator('[data-egress-entry="denied"]', { hasText: 'example.net' });
  await expect(denied.first()).toContainText('CONNECT');
  await agentPage.getByRole('button', { name: 'Close the agent page' }).click();

  // Stopped, agent-beta says so in its group's header; agent-alpha keeps working.
  await openSession(page, 'on-beta');
  await (await agentMenu(page, 'agent-beta')).getByRole('button', { name: 'Stop agent-beta' }).click();
  await expect(section(page, 'agent-beta').locator('[data-agent-state]')).toHaveText('Stopped', { timeout: 120_000 });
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

  // Started again from its group's header, agent-beta answers.
  await (await agentMenu(page, 'agent-beta')).getByRole('button', { name: 'Start agent-beta' }).click();
  await expect(section(page, 'agent-beta').locator('[data-agent-state]')).toHaveCount(0, { timeout: 120_000 });
  await openSession(page, 'on-beta');
  await send(page, 'Back?');
  await expect(lastReply(page)).toHaveText('Beta is back.');

  // A new configuration of agent-beta, while its session runs a command: it waits.
  await send(page, 'Wait for the gate');
  const wait = toolCalls(page, '# wait');
  await expect(wait).toHaveClass(/s-running/);
  await step('configured');
  await expect((await agentMenu(page, 'agent-beta')).getByText('Update waiting')).toBeVisible();
  await page.keyboard.press('Escape');
  await step('busy');
  // Once the command is done and nothing is busy, the agent restarts on its new configuration.
  await expect(wait).toHaveClass(/s-completed/, { timeout: 120_000 });
  await expect(lastReply(page)).toHaveText('Done waiting.');
  await step('restarted');
  await expect(section(page, 'agent-beta').getByRole('button', { name: 'Agent agent-beta: Running' })).toBeVisible({ timeout: 120_000 });
  await expect((await agentMenu(page, 'agent-beta')).getByText('Update waiting')).toHaveCount(0);
  await page.keyboard.press('Escape');
  await send(page, 'After the restart?');
  await expect(lastReply(page)).toHaveText('Beta after the restart.');
});
