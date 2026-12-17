import { expect, test, type Page } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };
import { S } from './helpers';
import { Server } from './server';

// The real WebSocket transport (`?ws`) against a mocked server socket: a dropped connection shows
// the one offline indicator, never a "Connection lost" toast, and resyncs quietly (cut-off calls
// that are safe to repeat go out again); a page coming back reconnects at once.

const indicator = (page: Page) => page.getByRole('status').filter({ hasText: "Can't reach server" });
const toasts = (page: Page) => page.locator('.toasts > *');

async function open(page: Page, server: Server, query: string, session?: string): Promise<void> {
  await server.install(page);
  await page.goto(`/?${query}${session ? `#/s/${session}` : ''}`);
  await expect(page.getByRole('listbox', { name: 'Session list' })).toBeVisible();
}

test('a dropped connection: one offline indicator, no toasts, then a quiet resync', async ({ page }) => {
  const server = new Server();
  await open(page, server, 'ws', S.blog);
  await expect.poll(() => server.methods(0)).toContain('session.subscribe');

  // In flight when the connection drops: a prompt (an op_id command) and a read.
  server.held = new Set(['session.prompt', 'models.list']);
  const composer = page.getByRole('textbox', { name: 'Message' });
  await composer.fill('ship it');
  await composer.press('Enter');
  await page.getByRole('button', { name: 'Settings' }).click();
  await page.getByRole('dialog', { name: 'Settings' }).getByRole('tab', { name: 'Models' }).click();
  await expect.poll(() => server.methods(0)).toEqual(expect.arrayContaining(['session.prompt', 'models.list']));
  const prompt = server.calls.find((c) => c.method === 'session.prompt')!;

  server.up = false;
  server.drop();
  await expect(indicator(page)).toHaveCount(1);
  await expect(indicator(page)).toBeVisible();
  // A few reconnect attempts fail meanwhile: still only the indicator.
  await expect.poll(() => server.refused, { timeout: 10_000 }).toBeGreaterThanOrEqual(2);
  await expect(toasts(page)).toHaveCount(0);

  server.held.clear();
  server.up = true;
  await expect(indicator(page)).toHaveCount(0, { timeout: 10_000 });
  // The resync: hello first, the feeds from their cursors, and the cut-off calls again (the
  // prompt under its op_id, so the server applies it once).
  await expect.poll(() => server.methods(1)).toEqual(expect.arrayContaining(['hello', 'devices.register', 'state.subscribe', 'session.subscribe', 'session.prompt', 'models.list']));
  expect(server.methods(1)[0]).toBe('hello');
  const again = server.calls.find((c) => c.socket === 1 && c.method === 'session.prompt')!;
  expect(again.params.op_id).toBe(prompt.params.op_id);
  expect(server.calls.find((c) => c.socket === 1 && c.method === 'state.subscribe')!.params.since).toEqual(fixture.cursor);
  await expect(toasts(page)).toHaveCount(0);
  await expect(page.getByText('Connection lost')).toHaveCount(0);
});

test('a page coming back reconnects at once instead of waiting out the backoff', async ({ page }) => {
  const server = new Server();
  // A minute's backoff: only the page's return can reconnect within the test.
  await open(page, server, 'ws&backoff=60000');
  server.drop();
  await expect(indicator(page)).toBeVisible();

  await page.evaluate(() => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });
    document.dispatchEvent(new Event('visibilitychange'));
    window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));
  });
  await expect(indicator(page)).toHaveCount(0);
  expect(server.sockets).toHaveLength(2);
  await expect.poll(() => server.methods(1)).toEqual(expect.arrayContaining(['hello', 'state.subscribe']));
  await expect(toasts(page)).toHaveCount(0);
});
