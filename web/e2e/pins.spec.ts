import { expect, test, type Page } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };
import { BUSY_ID } from '../src/lib/api/fixture-busy';
import { emitState } from './helpers';

// The tasks board's pin (desktop): hovering the top tab peeks the board and the tab becomes the
// pin. A pinned board stays while the pointer reads the transcript and after a reload; unpinning
// from the tab closes it for good (it doesn't peek right back under the pointer), also after a
// reload. A board without tasks peeks as one line, as it is pinned.
const board = (page: Page) => page.getByRole('region', { name: 'Tasks' });

async function hoverTab(page: Page) {
  const tab = (await page.locator('.tab.t').boundingBox())!;
  await page.mouse.move(tab.x + tab.width / 2, tab.y + tab.height / 2, { steps: 3 });
}

/** Moves the pointer into the transcript and waits out the peek's close delay (300 ms). */
async function readTranscript(page: Page) {
  const reply = (await page.locator('[data-item="busy-reply"]').boundingBox())!;
  await page.mouse.move(reply.x + 40, reply.y + 20, { steps: 5 });
  await page.waitForTimeout(400);
}

test('the tasks board: pin, unpin, and each survives a reload', async ({ page }) => {
  await page.goto(`/?paused&busy#/s/${BUSY_ID}`);
  await expect(page.locator('[data-item="busy-reply"]')).toBeVisible();
  await expect(board(page)).toHaveCount(0);

  // Pin from the peek.
  await hoverTab(page);
  await expect(board(page)).toBeVisible();
  await page.getByRole('button', { name: 'Pin tasks' }).click();
  await readTranscript(page);
  await expect(board(page)).toBeVisible();
  await expect(board(page)).not.toHaveClass(/overlay/);
  await page.reload();
  await expect(board(page)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Unpin tasks' })).toBeVisible();

  // Unpin: gone, even with the pointer still on the tab and then over the transcript.
  await page.getByRole('button', { name: 'Unpin tasks' }).click();
  await hoverTab(page);
  await expect(board(page)).toHaveCount(0);
  await readTranscript(page);
  await expect(board(page)).toHaveCount(0);
  await page.reload();
  await expect(page.locator('[data-item="busy-reply"]')).toBeVisible();
  await expect(board(page)).toHaveCount(0);
  expect(await page.evaluate(() => JSON.parse(localStorage.getItem('cr-prefs') ?? '{}').topPin)).toBe(false);

  // The tab peeks again once the pointer has left it.
  await hoverTab(page);
  await expect(board(page)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Pin tasks' })).toBeVisible();
});

test('unpinning from the tab holds the peek until the pointer leaves it', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('cr-prefs', JSON.stringify({ topPin: true })));
  await page.goto(`/?paused&busy#/s/${BUSY_ID}`);
  const unpin = page.getByRole('button', { name: 'Unpin tasks' });
  const b = (await unpin.boundingBox())!;
  await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
  await page.mouse.down();
  await page.mouse.up();
  await page.mouse.move(b.x + b.width / 2 + 2, b.y + b.height / 2 + 1, { steps: 2 });
  await expect(board(page)).toHaveCount(0);
  // Away and back: it peeks.
  await page.mouse.move(b.x, 400, { steps: 3 });
  await hoverTab(page);
  await expect(board(page)).toBeVisible();
});

test('a board without tasks peeks as one line', async ({ page }) => {
  await page.goto(`/?paused&busy#/s/${BUSY_ID}`);
  await expect(page.locator('[data-item="busy-reply"]')).toBeVisible();
  await emitState(page, fixture.snapshot.tasks.map((t) => ({ kind: 'task_removed' as const, task_id: t.id })));
  await hoverTab(page);
  await expect(board(page)).toContainText('No tasks');
  expect((await board(page).boundingBox())!.height).toBeLessThanOrEqual(90);
  // The pointer on the transcript below the line closes it.
  await readTranscript(page);
  await expect(board(page)).toHaveCount(0);
});
