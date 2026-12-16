import { expect, test, type Page } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };
import { BUSY_ID } from '../src/lib/api/fixture-busy';
import { agent, calls, emitState, shownCount } from './helpers';

// The space budget of a session (the busy-session scenario, `?busy`: three open requests, two
// pinned warnings, a credential problem, a done todo list with auto-continue paused, a schedule, a
// long reply): the transcript is prime space,
// above it only the header and one attention line, and each fact shows once (the paused
// auto-continue is the switch in the panel bar, not an attention item).
const VIEWPORTS = [
  { name: 'desktop', viewport: { width: 1440, height: 900 }, mobile: false, share: 0.6 },
  { name: 'phone', viewport: { width: 390, height: 844 }, mobile: true, share: 0.5 },
] as const;

const timeline = (page: Page) => page.getByRole('main').getByLabel('Timeline');
const line = (page: Page) => page.locator('[data-attention]');

async function openBusy(page: Page) {
  await page.goto(`/?paused&busy#/s/${BUSY_ID}`);
  await expect(timeline(page).locator('[data-item="busy-reply"]')).toBeVisible();
}

for (const v of VIEWPORTS) {
  test.describe(`busy session on a ${v.name}`, () => {
    test.use({ viewport: v.viewport, hasTouch: v.mobile, isMobile: v.mobile });

    test('opens at the reply, with most of the screen for the transcript', async ({ page }) => {
      await openBusy(page);
      const reply = timeline(page).locator('[data-item="busy-reply"]');
      await expect
        .poll(async () => {
          const [r, t] = [await reply.boundingBox(), await timeline(page).boundingBox()];
          return !!r && !!t && r.y >= t.y - 1 && r.y < t.y + t.height - 40;
        })
        .toBe(true);
      const t = await timeline(page).boundingBox();
      expect(t!.height).toBeGreaterThanOrEqual(v.viewport.height * v.share);
      // Panels are folded below the transcript; the board isn't open; usage is behind a disclosure.
      await expect(page.getByLabel('Todo', { exact: true })).toHaveCount(0);
      await expect(page.getByRole('button', { name: 'Todo, 4 of 4 done' })).toBeVisible();
      await expect(page.getByRole('switch', { name: 'Auto-continue' })).toBeVisible();
      await expect(page.getByRole('button', { name: 'Schedules (1)' })).toContainText('1 schedule');
      await expect(page.getByLabel('Schedules', { exact: true })).toHaveCount(0);
      await expect(page.getByRole('region', { name: 'Tasks' })).toHaveCount(0);
      await expect(page.locator('[data-pane="header"]').getByRole('button', { name: 'Session usage' })).toHaveText('14.5%/1.0M');
    });

    test('keeps the budget with two agents (the header names the agent)', async ({ page }) => {
      await openBusy(page);
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-beta', 'running') }]);
      await expect(page.getByRole('button', { name: 'Agent agent-alpha', exact: true })).toBeVisible();
      const t = await timeline(page).boundingBox();
      expect(t!.height).toBeGreaterThanOrEqual(v.viewport.height * v.share);
    });

    test('keeps the budget with a folded terminal dock', async ({ page }) => {
      await openBusy(page);
      await page.locator('[data-pane="header"]').getByRole('button', { name: 'Session actions' }).click();
      await page.locator('[data-pane="header"]').getByRole('menu').getByRole('menuitem', { name: 'Terminal' }).click();
      const dock = page.getByRole('region', { name: 'Terminals' });
      await expect(dock.locator('[data-terminal]')).toBeVisible();
      await dock.getByRole('button', { name: v.mobile ? 'Back to the session' : 'Fold the terminals' }).click();
      await expect(dock.locator('[data-terminal]')).toHaveCount(0);
      expect((await dock.boundingBox())!.height).toBeLessThanOrEqual(44);
      const t = await timeline(page).boundingBox();
      expect(t!.height).toBeGreaterThanOrEqual(v.viewport.height * v.share);
    });

    test('each fact shows once', async ({ page }) => {
      await openBusy(page);
      expect(await shownCount(page, 'The integration suite failed once tonight')).toBeLessThanOrEqual(1);
      expect(await shownCount(page, 'The certificate for example.com expires')).toBeLessThanOrEqual(1);
      // Scrolled to the notices: each shows once, in the transcript.
      await timeline(page).locator('[data-notice="busy-notice-1"]').scrollIntoViewIfNeeded();
      expect(await shownCount(page, 'The integration suite failed once tonight')).toBe(1);
      expect(await shownCount(page, 'The certificate for example.com expires')).toBe(1);
    });

    test('one attention line counts everything; expanded, each item acts', async ({ page }) => {
      await openBusy(page);
      await expect(line(page)).toHaveCount(1);
      await expect(line(page).locator('.what')).toHaveText('Run the database migration?');
      await expect(line(page).locator('.more')).toHaveText('+5');
      expect((await line(page).boundingBox())!.height).toBeLessThanOrEqual(40);
      await line(page).locator('.lead').click();
      const items = page.getByRole('dialog', { name: 'Needs attention' }).locator('[data-attention-item]');
      await expect(items).toHaveCount(6);
      expect(await items.evaluateAll((els) => els.map((e) => (e as HTMLElement).dataset.attentionItem))).toEqual([
        'request', 'request', 'credential', 'request', 'notice', 'notice',
      ]);
      for (const item of await items.all()) {
        await item.scrollIntoViewIfNeeded();
        await expect(item.getByRole('button').first()).toBeEnabled();
      }
      await items.filter({ hasText: 'The integration suite failed' }).getByRole('button', { name: 'Dismiss warning notice' }).click();
      await expect.poll(async () => (await calls(page)).map((c) => c.method)).toEqual(expect.arrayContaining(['notice.dismiss']));
      // A request item points to its card in the transcript, where it is answered.
      await items.first().getByRole('button', { name: /^Show the request/ }).click();
      const card = timeline(page).locator('[data-request="busy-approval"]');
      await expect(card.getByRole('button', { name: 'Allow once' })).toBeFocused();
      await expect(card).toBeInViewport();
      await card.getByRole('button', { name: 'Allow once' }).click();
      await expect.poll(async () => (await calls(page, 'request.respond')).at(-1)?.params).toMatchObject({ id: BUSY_ID, request_id: 'busy-approval' });
    });
  });
}

test('busy session with the notifications and tasks panes pinned: each fact once', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('cr-prefs', JSON.stringify({ topPin: true, notesPin: true })));
  await openBusy(page);
  const panel = page.getByRole('complementary', { name: 'Notifications' });
  // The open session's entries say only how many requests, or a notice's level.
  await expect(panel.locator('.card.k-blocking').filter({ hasText: 'nightly release check' }).locator('.tx')).toHaveText('2 requests');
  expect(await shownCount(page, 'Run the database migration?')).toBe(1);
  const notices = panel.locator('.card').filter({ hasText: 'nightly release check' }).locator('[data-notice]');
  await expect(notices).toHaveCount(2);
  await expect(notices).toHaveText([/Agent warning/, /Agent warning/]);
  await timeline(page).locator('[data-notice="busy-notice-2"]').scrollIntoViewIfNeeded();
  expect(await shownCount(page, 'The certificate for example.com expires')).toBe(1);
});

test('a pinned tasks board without tasks is one line', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('cr-prefs', JSON.stringify({ topPin: true })));
  await openBusy(page);
  const board = page.getByRole('region', { name: 'Tasks' });
  await expect(board.locator('[data-column]')).not.toHaveCount(0);
  await emitState(page, fixture.snapshot.tasks.map((t) => ({ kind: 'task_removed' as const, task_id: t.id })));
  await expect(board.locator('[data-column]')).toHaveCount(0);
  await expect(board).toContainText('No tasks');
  expect((await board.boundingBox())!.height).toBeLessThanOrEqual(90);
  await board.getByRole('button', { name: '+ Task' }).click();
  await expect(page.getByRole('dialog', { name: 'New task' })).toBeVisible();
});
