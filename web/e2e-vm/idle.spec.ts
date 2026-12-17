import { expect, test, type Page } from '@playwright/test';
import { lastReply, login, openSession, sessionAction, step } from './helpers';

// agent-beta, stopped after a minute without work, sleeps (the test script checks its VM unit
// stopped): its section says so. A prompt from its open session wakes it and is answered in that
// one action, the waking said once above the composer. Asleep again, a schedule's due time wakes
// it and is answered.

/** The session list's section of `agent`. */
const section = (page: Page, agent: string) => page.locator(`[data-agent-section="${agent}"]`);

/** How long an idle minute, the manager's next look and the VM's stop may take together. */
const ASLEEP = { timeout: 300_000 };
/** How long a cold boot, the link and the run may take together. */
const ANSWERED = { timeout: 180_000 };

test('an idle agent sleeps, and a prompt or a due schedule wakes it', async ({ page }) => {
  test.setTimeout(15 * 60_000);
  await login(page, 'Laptop');
  await openSession(page, 'on-beta');
  const beta = section(page, 'agent-beta');
  await expect(beta.locator('[data-agent-state]')).toHaveText('Sleeping', ASLEEP);
  await expect(beta.locator('[data-session][data-cached]').first()).toBeVisible();
  await step('asleep');

  // One action: the prompt wakes it, waits for it, and is answered.
  const message = page.getByLabel('Message');
  await message.fill('Awake?');
  await message.press('Enter');
  await expect(page.locator('[data-waking]')).toHaveText('Waking agent-beta…');
  await expect(page.getByText('Waking agent-beta…')).toHaveCount(1);
  await expect(message).toHaveValue('', ANSWERED);
  await expect(lastReply(page)).toHaveText('Awake again.', ANSWERED);
  await expect(page.locator('[data-waking]')).toHaveCount(0);
  await expect(beta.locator('[data-agent-state]')).toHaveCount(0);
  await step('woken');

  // Asleep again: a schedule due every minute wakes it.
  await expect(beta.locator('[data-agent-state]')).toHaveText('Sleeping', ASLEEP);
  await step('asleep-again');
  await sessionAction(page, /^Schedules/);
  const panel = page.locator('[data-pane="schedules"]');
  await panel.getByRole('button', { name: '+ Schedule' }).click();
  await panel.getByLabel('Schedule name').fill('Wake');
  await panel.getByLabel('Cron expression').fill('* * * * *');
  await panel.getByLabel('Schedule message').fill('Wake up and report');
  await panel.getByRole('button', { name: 'Save' }).click();
  await expect(lastReply(page)).toHaveText('Woken by the schedule.', ANSWERED);
  const row = panel.locator('[data-schedule]').filter({ hasText: 'Wake' });
  await row.getByLabel('Enable Wake').uncheck();
  await expect(row).toHaveClass(/\boff\b/);
  await step('scheduled');
});
