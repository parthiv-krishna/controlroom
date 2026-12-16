import { expect, type Page, test } from '@playwright/test';
import { lastReply, login, openSession, requestCards, send, signIn, step, timeline } from './helpers';

// The agent's warning (`notify_user`) reaches two tabs. Pushes wait while a tab is in use (the
// test script checks nothing reaches the mock push service), and the notice is pushed to the
// iPhone (push.spec.ts) once both tabs are hidden. Then the agent asks a question (`ask_user`):
// the answer from one tab shows in both and wakes the agent.
test('a notice is pushed once both tabs are hidden; an answer wakes the agent', async ({ page, browser }) => {
  await login(page, 'Laptop');
  await openSession(page, 'build');
  const { context, page: other } = await signIn(browser, 'Desktop');
  await openSession(other, 'build');

  await send(page, 'Check the nightly build');
  for (const p of [page, other]) await expect(timeline(p).locator('[data-notice]').last()).toContainText('The nightly build failed.');
  await expect(lastReply(page)).toHaveText('Told you.');
  await step('push-held');
  for (const p of [page, other]) await setHidden(p, true);
  await step('push-released');
  for (const p of [page, other]) await setHidden(p, false);

  await send(other, 'Pick a branch');
  const card = (p: Page) => requestCards(p, 'question').last();
  for (const p of [page, other]) await expect(card(p)).toHaveClass(/\bpending\b/);
  await card(page).getByRole('button', { name: 'main' }).click();
  for (const p of [page, other]) await expect(card(p).locator('.res')).toHaveText('→ main by Laptop');
  await expect(lastReply(page)).toHaveText('Using main.');
  await context.close();
});

/** Makes a tab look hidden (or visible again): it reports that it isn't shown. */
async function setHidden(page: Page, hidden: boolean): Promise<void> {
  await page.evaluate((hidden) => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => (hidden ? 'hidden' : 'visible') });
    document.dispatchEvent(new Event('visibilitychange'));
  }, hidden);
}
