import { expect, test, type Page } from '@playwright/test';
import { BUSY_ID } from '../src/lib/api/fixture-busy';
import type { AutoContinueInfo } from '../src/lib/protocol';
import { calls, patchDetail, S, start } from './helpers';

// Auto-continue is one switch in the panel bar, next to the todo summary, folded or not. A pause
// shows as off, its reason in the tooltip and the accessible description, never as text; turning
// it on resumes (session.update), off disables it. It shows only when it matters: the session
// has todos, or auto-continue isn't on.
const VIEWPORTS = [
  { name: 'desktop', viewport: { width: 1440, height: 900 }, mobile: false },
  { name: 'phone', viewport: { width: 390, height: 844 }, mobile: true },
] as const;

const ON: AutoContinueInfo = { status: 'on', reason: null, runs_used: 0, budget: 10 };
const toggle = (page: Page) => page.getByRole('switch', { name: 'Auto-continue' });
const bar = (page: Page) => page.getByLabel('Session panels');

for (const v of VIEWPORTS) {
  test.describe(`on a ${v.name}`, () => {
    test.use({ viewport: v.viewport, hasTouch: v.mobile, isMobile: v.mobile });

    test('a paused auto-continue is the switch, off, its reason in the tooltip; turning it on resumes', async ({ page }) => {
      await page.goto(`/?paused&busy#/s/${BUSY_ID}`);
      const todo = page.getByRole('button', { name: 'Todo, 4 of 4 done' });
      await expect(todo).toHaveAttribute('aria-expanded', 'false');
      // Beside the folded todo summary, in the same row.
      const sw = bar(page).getByRole('switch', { name: 'Auto-continue' });
      await expect(sw).toBeVisible();
      const [t, s] = [(await todo.boundingBox())!, (await sw.boundingBox())!];
      expect(Math.abs(t.y + t.height / 2 - (s.y + s.height / 2))).toBeLessThan(4);
      expect(s.x).toBeGreaterThan(t.x);
      if (v.mobile) expect(s.height).toBeGreaterThanOrEqual(32);
      await expect(sw).not.toBeChecked();
      await expect(sw).toHaveAttribute('title', /Paused: Paused by a cancel/);
      await expect(sw).toHaveAccessibleDescription('Paused: Paused by a cancel');
      // Nowhere as text: not on the attention line, its list, or the opened todo panel.
      await expect(page.getByText(/Auto-continue paused|Resume auto-continue/)).toHaveCount(0);
      await page.locator('[data-attention] .lead').click();
      await expect(page.getByRole('dialog', { name: 'Needs attention' }).locator('[data-attention-item]')).toHaveCount(6);
      await expect(page.getByText(/Auto-continue/)).toHaveCount(0);
      await expect(page.getByRole('button', { name: /Resume auto-continue/ })).toHaveCount(0);
      await page.keyboard.press('Escape');
      await todo.click();
      await expect(page.getByLabel('Todo', { exact: true })).toBeVisible();
      await expect(page.getByText(/Auto-continue (paused|on|off)|Resume/)).toHaveCount(0);
      // Still beside the summary while the panel is open.
      await expect(sw).toBeVisible();

      await sw.click();
      await expect.poll(async () => (await calls(page, 'session.update')).at(-1)?.params).toMatchObject({ id: BUSY_ID, auto_continue: true });
      await patchDetail(page, BUSY_ID, { auto_continue: ON });
      await expect(sw).toBeChecked();
      await expect(sw).toHaveAttribute('title', 'Auto-continue on');
      await sw.click();
      await expect.poll(async () => (await calls(page, 'session.update')).at(-1)?.params).toMatchObject({ id: BUSY_ID, auto_continue: false });
    });
  });
}

test('the switch shows only when it matters; no "Todo 0/0", the todo panel from ⋯', async ({ page }) => {
  // auth token refresh race: no todos, auto-continue off.
  await start(page, S.auth);
  await expect(toggle(page)).toBeVisible();
  await expect(toggle(page)).not.toBeChecked();
  await expect(bar(page).getByRole('button', { name: /^Todo/ })).toHaveCount(0);
  // On (the default) without todos: nothing to show.
  await patchDetail(page, S.auth, { auto_continue: ON });
  await expect(toggle(page)).toHaveCount(0);
  await expect(bar(page)).toHaveCount(0);
  // ⋯ › Todo opens the empty list, where a todo is added.
  await page.getByRole('button', { name: 'Session actions' }).click();
  await page.getByRole('menuitemcheckbox', { name: 'Todo' }).click();
  await expect(bar(page).getByRole('button', { name: 'Todo list' })).toHaveAttribute('aria-expanded', 'true');
  const add = page.getByLabel('Todo', { exact: true }).getByLabel('Add todo');
  await add.fill('Write the regression test');
  await add.press('Enter');
  await expect.poll(async () => (await calls(page, 'todo.add')).at(-1)?.params).toMatchObject({ id: S.auth, texts: ['Write the regression test'] });
  await expect(toggle(page)).toHaveCount(0);
});
