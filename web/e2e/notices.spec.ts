import { expect, test, type Page } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };
import timelines from '../fixtures/timelines.json' with { type: 'json' };
import type { TimelineItem, UiSessionSummary } from '../src/lib/protocol';
import { S, calls, emitSession, emitState, shownCount, start } from './helpers';

// The agent's warning and error notices (`notify_user`) live in the transcript, compact (one line,
// "more" for long text) with Dismiss, until the user dismisses them; the attention line counts
// them and the notifications panel links to them. Info notices only show in the timeline.
const timeline = (page: Page) => page.getByRole('main').getByLabel('Timeline');
const line = (page: Page) => page.locator('[data-attention]');
// SAFETY: JSON imports widen string unions; fixture.test.ts checks the fixture's consistency.
const inbox = fixture.snapshot.sessions.find((s) => s.id === S.inbox) as unknown as UiSessionSummary;

/** What the server sends once the user dismissed `itemId` (the summary and the item). */
async function dismissed(page: Page, itemId: string) {
  const notices = inbox.notices.filter((n) => n.item_id !== itemId);
  await emitState(page, [{ kind: 'session_upserted', session: { ...inbox, notices, attention: notices.length ? 'notice' : null } }]);
  // SAFETY: as above.
  const recorded = timelines as unknown as Record<string, { items: TimelineItem[] }>;
  const open = recorded[S.inbox].items.find((i) => i.id === itemId)!;
  const item = { ...open, dismissed: { by: { device_id: 'device-laptop', label: 'Laptop (Firefox on Linux)' }, at: open.ts + 1000 } } as TimelineItem;
  await emitSession(page, S.inbox, [{ op: 'upsert', item }]);
}

test('agent notices: one line in the transcript with Dismiss, counted by the attention line; info and dismissed ones in full', async ({ page }) => {
  await start(page, S.inbox);
  const open = timeline(page).locator('[data-notice]');
  await expect(open).toHaveCount(2);
  await expect(open.first()).toContainText('The server has a failed service');
  await expect(open.nth(1).getByRole('img', { name: 'Error' })).toBeVisible();
  // The line names the most urgent (the error) by its level only: its text is in the transcript.
  await expect(line(page).locator('.what')).toHaveText('Agent error');
  await expect(line(page).locator('.more')).toHaveText('+1');
  expect(await shownCount(page, 'The disk is 97% full.')).toBe(1);
  await line(page).getByRole('button', { name: 'Show the error notice' }).click();
  await expect(open.nth(1).getByRole('button', { name: 'Dismiss error notice' })).toBeFocused();
  // Info and the dismissed one show in full.
  await expect(timeline(page).getByText('Checked 4 services.')).toBeVisible();
  await expect(timeline(page).locator('[title="Dismissed on Phone"]')).toContainText('The server rebooted overnight');
  // The session list shows the notice state.
  await expect(page.locator(`[data-session="${S.inbox}"] [title^="Agent notice"]`)).toBeVisible();

  await open.first().getByRole('button', { name: 'Dismiss warning notice' }).click();
  await expect.poll(async () => (await calls(page, 'notice.dismiss')).at(-1)?.params).toMatchObject({ id: S.inbox, item_id: 'an.warning' });
  await dismissed(page, 'an.warning');
  await expect(open).toHaveCount(1);
  await expect(line(page).locator('.more')).toHaveCount(0);
  await expect(timeline(page).locator('[title="Dismissed on Laptop (Firefox on Linux)"]')).toContainText('The server has a failed service');
});

test('agent notices: the notifications panel links to them and dismisses them; their text shows once', async ({ page }) => {
  await start(page, S.inbox);
  await page.locator('body').press(']');
  const panel = page.getByRole('complementary', { name: 'Notifications' });
  await expect(panel.getByText('Alerts', { exact: true })).toBeVisible();
  const cards = panel.locator('[data-notice]');
  await expect(cards).toHaveCount(2);
  // Newest first; the open session's notices say only their level (the transcript has the text).
  await expect(cards.first()).toHaveText(/Agent error/);
  expect(await shownCount(page, 'The disk is 97% full.')).toBe(1);
  await cards.first().getByRole('button', { name: 'Dismiss error notice' }).click();
  await expect.poll(async () => (await calls(page, 'notice.dismiss')).at(-1)?.params).toMatchObject({ id: S.inbox, item_id: 'an.error' });
  await dismissed(page, 'an.error');
  await expect(cards).toHaveCount(1);
  await expect(timeline(page).locator('[data-notice]')).toHaveCount(1);
  await expect(timeline(page).locator('[data-notice="an.error"]')).toHaveCount(0);

  // Another session open: the panel shows the notice's first line, and opens the session at it.
  await page.getByRole('option', { name: /flaky e2e tests/ }).click();
  await expect(cards.first()).toContainText('The server has a failed service');
  await panel.locator('.card').filter({ has: page.locator('[data-notice="an.warning"]') }).locator('.ch b').click();
  await expect(page.locator('[data-pane="header"] .et.heading')).toHaveText('inbox triage');
  await expect(timeline(page).locator('[data-notice="an.warning"]')).toBeInViewport();
});

test('agent notices: on a phone the notice and the composer stay on screen', async ({ browser }) => {
  const page = await browser.newPage({ viewport: { width: 390, height: 700 }, hasTouch: true, isMobile: true });
  await page.goto(`/?paused#/s/${S.inbox}`);
  await expect(timeline(page).locator('[data-notice]')).toHaveCount(2);
  await expect(page.getByLabel('Message')).toBeInViewport();
  const dismiss = timeline(page).getByRole('button', { name: 'Dismiss warning notice' });
  await expect(dismiss).toBeInViewport();
  await dismiss.tap();
  await expect.poll(async () => (await calls(page, 'notice.dismiss')).length).toBe(1);
  await page.close();
});

test('Settings › Notifications: which agent notices push', async ({ page }) => {
  await start(page);
  await page.getByRole('button', { name: 'Settings' }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('tab', { name: 'Notifications' }).click();
  const picker = settings.getByRole('button', { name: 'Push agent notices' });
  await expect(picker).toHaveText(/Warning and error/);
  await picker.click();
  const options = settings.getByRole('listbox', { name: 'Push agent notices' }).getByRole('option');
  await expect(options).toHaveText(['Warning and error', 'Errors only', 'Off']);
  await options.filter({ hasText: 'Errors only' }).click();
  await expect.poll(async () => (await calls(page, 'notifications.set_preferences')).map((c) => c.params)).toEqual([{ agent_notices: 'error' }]);
});

test("agent notices: a pinned notice's detail shows on expand", async ({ page }) => {
  await start(page, S.inbox);
  // SAFETY: as above.
  const recorded = timelines as unknown as Record<string, { items: TimelineItem[] }>;
  const open = recorded[S.inbox].items.find((i) => i.id === 'an.warning')!;
  await emitSession(page, S.inbox, [{ op: 'upsert', item: { ...open, detail: 'Unit log: exit code 1 at 03:00.' } as TimelineItem }]);
  const notice = timeline(page).locator('[data-notice="an.warning"]');
  await expect(notice.locator('[data-notice-detail]')).toHaveCount(0);
  await notice.getByRole('button', { name: 'Show all of the warning notice' }).click();
  await expect(notice.locator('[data-notice-detail]')).toHaveText('Unit log: exit code 1 at 03:00.');
});
