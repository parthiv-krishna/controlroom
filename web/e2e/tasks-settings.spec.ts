import { expect, test } from '@playwright/test';
import type { Agent } from '../src/lib/protocol';
import { S, calls, emitState, start } from './helpers';

test('tasks board: drag a card to another column', async ({ page }) => {
  await start(page);
  await page.locator('body').press('t');
  const board = page.getByRole('region', { name: 'Tasks' });
  const card = board.locator('[data-task="01JAT000000000000000000006"]');
  await card.dragTo(board.getByRole('region', { name: 'Review' }));
  await expect.poll(async () => (await calls(page, 'tasks.move')).map((c) => c.params)).toContainEqual(
    expect.objectContaining({ task_id: '01JAT000000000000000000006', status: 'review' }),
  );
});

test('tasks: the detail pane and the new-task dialog (everything in one go)', async ({ page }) => {
  await start(page);
  await page.locator('body').press('t');
  const board = page.getByRole('region', { name: 'Tasks' });
  await board.locator('[data-task="01JAT000000000000000000001"]').getByText('Fix random logouts').click();
  const detail = page.getByLabel('Task details');
  await expect(detail.locator('.sec-h', { hasText: 'Sessions' })).toBeVisible();
  await detail.getByLabel('Add checklist item').fill('Ship it');
  await detail.getByLabel('Add checklist item').press('Enter');
  await board.getByRole('button', { name: '+ Task' }).click();
  const dialog = page.getByRole('dialog', { name: 'New task' });
  await dialog.getByPlaceholder('What needs doing?').fill('Write the changelog');
  await dialog.getByLabel('Add checklist item').fill('Collect PRs');
  await dialog.getByLabel('Add checklist item').press('Enter');
  await dialog.getByRole('button', { name: '↵ Create' }).click();
  const [create] = await calls(page, 'tasks.create');
  expect(create.params).toMatchObject({ title: 'Write the changelog', status: 'todo', priority: 'p2', checklist: ['Collect PRs'] });
  const [add] = await calls(page, 'tasks.checklist_add');
  expect(add.params).toMatchObject({ task_id: '01JAT000000000000000000001', text: 'Ship it' });
});

test('new session dialog: name, tasks and the first message in one create call', async ({ page }) => {
  await start(page);
  await page.getByRole('button', { name: 'New session', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'New session' });
  await dialog.getByLabel('Name').fill('try the fix');
  await dialog.getByLabel('Prompt').fill('reproduce the bug');
  await dialog.getByRole('button', { name: '↵ Create' }).click();
  const [create] = await calls(page, 'session.create');
  expect(create.params).toMatchObject({ name: 'try the fix', task_ids: [] });
  // The first message travels in the create call (the server links tasks and sends it once).
  expect((create.params as { prompt: { content: unknown } }).prompt.content).toEqual([{ kind: 'text', text: 'reproduce the bug' }]);
  expect(await calls(page, 'session.prompt')).toEqual([]);
});

const alpha = (state: Agent['state']): Agent => ({ name: 'agent-alpha', state, config_changed: false, error: null });

test('new session dialog: a typed directory, and no create while the agent is away', async ({ page }) => {
  await start(page);
  const line = page.locator('[data-agent-link]');
  await expect(line).toHaveCount(0);
  await emitState(page, [{ kind: 'agent_changed', agent: alpha('starting') }]);
  await expect(line).toHaveText("Can't reach the agent");
  await page.getByRole('button', { name: 'New session', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'New session' });
  await expect(dialog.getByRole('button', { name: '↵ Create' })).toBeDisabled();
  // With one agent, nothing names it.
  await expect(dialog.getByLabel('Agent')).toHaveCount(0);
  await emitState(page, [{ kind: 'agent_changed', agent: alpha('running') }]);
  await expect(line).toHaveCount(0);
  await dialog.getByLabel('Working directory').fill('~/src/app');
  await dialog.getByRole('button', { name: '↵ Create' }).click();
  const [create] = await calls(page, 'session.create');
  expect(create.params).toMatchObject({ agent: 'agent-alpha', workdir: '~/src/app' });
});

test('a stopped agent: its line offers Start', async ({ page }) => {
  await start(page, S.blog);
  await emitState(page, [{ kind: 'agent_changed', agent: alpha('stopped') }]);
  const line = page.locator('[data-agent-link]');
  await expect(line).toContainText('Agent stopped');
  await line.getByRole('button', { name: 'Start agent-alpha' }).click();
  await expect.poll(async () => (await calls(page, 'agent.start')).map((c) => c.params)).toEqual([{ agent: 'agent-alpha' }]);
});

test('two agents: New session picks one, sessions name theirs, Settings › General starts and stops them', async ({ page }) => {
  await start(page, S.blog);
  const header = page.locator('[data-pane="header"]');
  await expect(header.getByLabel('Agent agent-alpha')).toHaveCount(0);
  await emitState(page, [{ kind: 'agent_changed', agent: { name: 'agent-beta', state: 'stopped', config_changed: false, error: null } }]);
  await expect(header.getByLabel('Agent agent-alpha')).toBeVisible();
  await expect(page.locator('[data-agent-link]')).toContainText('agent-beta is stopped');

  await page.getByRole('button', { name: 'New session', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'New session' });
  const picker = dialog.getByLabel('Agent', { exact: true });
  await expect(picker).toContainText('agent-alpha');
  await picker.click();
  await page.getByRole('option', { name: /agent-beta/ }).click();
  await expect(dialog.getByRole('button', { name: '↵ Create' })).toBeDisabled();
  await expect(dialog.getByRole('status')).toContainText('agent-beta is stopped');
  await page.keyboard.press('Escape');

  await page.getByRole('button', { name: 'Settings' }).first().click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('tab', { name: 'General' }).click();
  await settings.getByRole('button', { name: 'Start agent-beta' }).click();
  await settings.getByRole('button', { name: 'Stop agent-alpha' }).click();
  await expect.poll(async () => [...(await calls(page, 'agent.start')), ...(await calls(page, 'agent.stop'))].map((c) => [c.method, c.params])).toEqual([
    ['agent.start', { agent: 'agent-beta' }],
    ['agent.stop', { agent: 'agent-alpha' }],
  ]);
});

test('new session from a task: the task is pre-filled', async ({ page }) => {
  await start(page);
  const group = page.locator('[data-group^="t:"]').filter({ hasText: 'Write onboarding guide' });
  await group.hover();
  await group.getByRole('button', { name: 'New session for this task' }).click();
  const dialog = page.getByRole('dialog', { name: 'New session' });
  await expect(dialog.locator('.field').filter({ hasText: 'Tasks' })).toContainText('Write onboarding guide');
  await expect(dialog.getByLabel('Prompt')).toHaveValue(/Write onboarding guide/);
});

test('settings: tabs, devices, contact grants and the agents check', async ({ page }) => {
  await start(page);
  await page.getByRole('button', { name: 'Settings' }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  for (const tab of ['Notifications', 'General', 'Models']) {
    await settings.getByRole('tab', { name: tab }).click();
    await expect(settings.getByRole('tab', { name: tab })).toHaveAttribute('aria-selected', 'true');
  }
  await settings.getByRole('tab', { name: 'Notifications' }).click();
  await expect(settings.locator('[data-device="device-phone"]')).toContainText('push on');

  await settings.getByRole('tab', { name: 'General' }).click();
  await expect(settings.getByRole('button', { name: '✓ healthy' })).toBeVisible();
  await settings.getByRole('button', { name: 'Revoke' }).first().click();
  const [revoke] = await calls(page, 'contact_grants.revoke');
  expect(revoke.params).toEqual({ contact_grant_id: '01JAG000000000000000000001' });
  await settings.getByRole('radio', { name: 'Dark' }).click();
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  await settings.getByRole('button', { name: 'Expand to full page' }).click();
  await expect(page.getByRole('dialog', { name: 'Settings' })).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Navigation' })).toBeVisible();
});
