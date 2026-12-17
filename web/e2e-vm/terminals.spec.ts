import { expect, test, type Page } from '@playwright/test';
import { login, openSession, sessionAction, step } from './helpers';

// A terminal into agent-alpha's VM from the session "build": a login shell as `agent` in the
// session's directory; after a reload its output is replayed. Its stream goes only through its
// own agent: through agent-beta's route (agent-beta sleeps) the server refuses it, without waking
// agent-beta. Closed from its tab while a command runs in it, it ends in the VM, the command too
// (the test script checks the VM's side at each step).

const dock = (page: Page) => page.getByRole('region', { name: 'Terminals' });
const screen = (page: Page) => page.locator('[data-terminal] .xterm-rows');

/** `text` as a regular expression that matches it literally. */
const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

async function typeLine(page: Page, line: string) {
  await page.locator('[data-terminal] textarea').focus();
  await page.keyboard.type(line);
  await page.keyboard.press('Enter');
}

/** Whether a terminal stream at `path` opens (the server refuses an upgrade it doesn't serve). */
function streamOpens(page: Page, path: string): Promise<boolean> {
  return page.evaluate(
    (path) =>
      new Promise<boolean>((resolve) => {
        const ws = new WebSocket(new URL(path, location.href.replace(/^http/, 'ws')));
        ws.onopen = () => {
          ws.close();
          resolve(true);
        };
        ws.onerror = () => resolve(false);
      }),
    path,
  );
}

test("a terminal in agent-alpha's VM: the agent's shell in the session's directory, replayed after a reload", async ({ page }) => {
  const streams: string[] = [];
  page.on('websocket', (ws) => {
    if (ws.url().includes('/api/stream/terminal/')) streams.push(new URL(ws.url()).pathname);
  });
  await login(page, 'Laptop');
  await openSession(page, 'build');
  await expect(dock(page)).toHaveCount(0);
  await sessionAction(page, 'Terminal');
  const tab = dock(page).getByRole('tab', { selected: true });
  await expect(tab).toHaveText(/^build-/);
  const cwd = await tab.getAttribute('title');
  expect(cwd).toMatch(/^~\/work\/build-/);
  const dir = cwd!.replace(/^~/, '/home/agent');
  await typeLine(page, 'id -un');
  await expect(screen(page)).toContainText(/id -un\s*agent/);
  await typeLine(page, 'pwd');
  await expect(screen(page)).toContainText(new RegExp(`pwd\\s*${escaped(dir)}`));
  const path = streams.at(-1)!;
  const [, , , , agent, id] = path.split('/');
  expect(agent).toBe('agent-alpha');
  await step('terminal', { id, dir });

  // Never through another agent's route; through its own, yes.
  expect(await streamOpens(page, `/api/stream/terminal/agent-beta/${id}`)).toBe(false);
  expect(await streamOpens(page, path)).toBe(true);

  // A reload lists it again; its output is replayed.
  await page.reload();
  await expect(page.getByLabel('Message')).toBeVisible();
  await dock(page).getByRole('tab', { name: /^build-/ }).click();
  await expect(screen(page)).toContainText(/id -un\s*agent/);
  await expect(screen(page)).toContainText(new RegExp(`pwd\\s*${escaped(dir)}`));

  // Closed from its tab while a command runs in it: gone here and in the VM, the command too.
  await typeLine(page, 'sleep 1000');
  await step('terminal-sleeping', { id });
  await dock(page).getByRole('button', { name: /^Close terminal build-/ }).click();
  await expect(dock(page)).toHaveCount(0);
  await step('terminal-closed', { id });
});
