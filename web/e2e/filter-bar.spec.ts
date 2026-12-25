import { expect, test, type Page } from '@playwright/test';
import { start } from './helpers';

// The session list's controls fit its pane: the filter bar (Search, Filter, Group by, +) stays on
// one line, and nothing sticks out of the pane, at its narrowest and default widths on typical
// laptop screens and on a phone, with sessions, with a filter on, and in a fresh deployment's
// empty state.
const LAPTOPS = [1280, 1366, 1440, 1920];
/** The list pane's narrowest width (dragging its edge stops there) and its default. */
const LIST_WIDTHS = [240, 360];

/** What sticks out of the list pane, or wraps in its filter bar (empty when it all fits). */
async function misfits(page: Page): Promise<string[]> {
  return page.locator('[data-pane="list"]').evaluate((pane) => {
    const box = pane.getBoundingClientRect();
    const out: string[] = [];
    const name = (el: Element) => el.getAttribute('aria-label') ?? el.textContent?.trim().slice(0, 30) ?? el.tagName;
    for (const el of pane.querySelectorAll('button, input, [data-agent]')) {
      const r = el.getBoundingClientRect();
      if (!r.width || getComputedStyle(el).visibility === 'hidden') continue;
      if (r.left < box.left - 0.5 || r.right > box.right + 0.5) out.push(`${name(el)} at ${Math.round(r.left)}–${Math.round(r.right)} outside ${Math.round(box.left)}–${Math.round(box.right)}`);
    }
    const bar = pane.querySelector('input[aria-label="Search sessions"]')!.parentElement!;
    if (bar.scrollWidth > bar.clientWidth) out.push(`the filter bar scrolls (${bar.scrollWidth} > ${bar.clientWidth})`);
    const tops = new Set([...bar.children].filter((c) => c.getAttribute('role') === null).map((c) => Math.round(c.getBoundingClientRect().top + c.getBoundingClientRect().height / 2)));
    if (tops.size > 1) out.push('the filter bar wraps');
    return out;
  });
}

async function expectFits(page: Page): Promise<void> {
  await expect(page.getByRole('button', { name: /^Group by / })).toBeVisible();
  expect(await misfits(page)).toEqual([]);
}

for (const width of LAPTOPS) {
  for (const list of LIST_WIDTHS) {
    test.describe(`a ${width} px screen, the list ${list} px wide`, () => {
      test.use({ viewport: { width, height: 800 } });
      test.beforeEach(async ({ page }) => {
        await page.addInitScript((listWidth) => localStorage.setItem('cr-prefs', JSON.stringify({ listWidth })), list);
      });

      test('the list pane fits its controls, with sessions and with a filter on', async ({ page }) => {
        await start(page);
        await expectFits(page);
        await page.getByRole('button', { name: 'Filter sessions' }).click();
        await page.getByRole('dialog', { name: 'Filter' }).getByRole('checkbox').first().check();
        await page.keyboard.press('Escape');
        await expect(page.getByRole('button', { name: 'Filter sessions, 1 on' })).toBeVisible();
        await expectFits(page);
      });

      test('the list pane fits its controls in the empty state', async ({ page }) => {
        await start(page, undefined, 'fresh&paused');
        await expect(page.locator('[data-no-sessions]')).toBeVisible();
        await expectFits(page);
      });
    });
  }
}

test.describe('a phone', () => {
  test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });

  test('the list fits its controls, with sessions and in the empty state', async ({ page }) => {
    await start(page);
    await expectFits(page);
    await start(page, undefined, 'fresh&paused');
    await expect(page.locator('[data-no-sessions]')).toBeVisible();
    await expectFits(page);
  });
});

test('Group by is an icon with its full name, and opens its menu', async ({ page }) => {
  await start(page);
  const group = page.getByRole('button', { name: 'Group by Task' });
  await expect(group).toHaveAttribute('title', 'Group by Task (gr)');
  await group.click();
  await page.getByRole('menu', { name: 'Group by' }).getByRole('menuitemradio', { name: 'State' }).click();
  await expect(page.getByRole('button', { name: 'Group by State' })).toBeVisible();
});
