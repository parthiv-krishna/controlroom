import { expect, test, type Page } from '@playwright/test';
import { S, calls, start } from './helpers';

// Open requests act in the transcript, where they occur; the attention line above it names the
// most urgent and counts the rest. A subagent's (rolled up, no item of its own in the parent's
// timeline) follows the parent's last row.
const timeline = (page: Page) => page.getByRole('main').getByLabel('Timeline');
const line = (page: Page) => page.locator('[data-attention]');

test("requests: in the transcript, oldest first; one attention line counts them; a subagent's too", async ({ page }) => {
  await start(page, S.deploy);
  const cards = timeline(page).locator('[data-request^="req-deploy"]');
  await expect(cards).toHaveCount(2);
  await expect(line(page)).toHaveCount(1);
  await expect(line(page).locator('.what')).toHaveText('Run ./deploy.sh --apply?');
  await expect(line(page).locator('.more')).toHaveText('+1');
  // Nothing is pinned: the cards scroll with the transcript, the composer follows it.
  await expect(page.getByRole('region', { name: 'Requests' })).toHaveCount(0);
  // "Show" jumps to the card and focuses its first control.
  await line(page).getByRole('button', { name: 'Show the request “Run ./deploy.sh --apply?”' }).click();
  await expect(timeline(page).locator('[data-request="req-deploy"]').getByRole('button', { name: 'Allow once' })).toBeFocused();
  // A subagent's request is answered on the subagent, from the parent's transcript.
  await start(page, S.coord);
  const sub = timeline(page).locator('[data-request="req-3"]');
  await expect(sub).toContainText('from subagent');
  await sub.getByRole('button', { name: 'Allow once' }).click();
  await expect.poll(async () => (await calls(page, 'request.respond')).at(-1)?.params).toMatchObject({ id: '01JAS000000000000000000012', request_id: 'req-3' });

  // One request: no count.
  await start(page, S.auth);
  await expect(timeline(page).locator('[data-request]')).toHaveCount(1);
  await expect(line(page).locator('.more')).toHaveCount(0);
});

test('requests: on a phone the attention line is one row and the composer stays on screen', async ({ browser }) => {
  const page = await browser.newPage({ viewport: { width: 390, height: 700 }, hasTouch: true, isMobile: true });
  await page.goto(`/?paused#/s/${S.deploy}`);
  await expect(timeline(page).locator('[data-request^="req-deploy"]')).toHaveCount(2);
  await expect(page.getByLabel('Message')).toBeInViewport();
  const box = await line(page).boundingBox();
  expect(box!.height).toBeLessThanOrEqual(40);
  await page.close();
});
