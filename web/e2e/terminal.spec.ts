import { expect, test, type Page } from '@playwright/test';
import { S, calls, start } from './helpers';

// Fixture sessions (web/fixtures/controlroom.json): "benchmark coordinator" has agent shells on
// two workspaces (devbox idle, buildbox running an agent command) and two terminals of the
// user's own (a sandboxed one on devbox, an unsandboxed one on buildbox); "e2e flake hunt" has a
// shell that waits for input, with its terminal_input request. The agent's shells are
// read-only except while one of its commands waits for input.
const coord = S.coord;
const waiting = S.jobs;

/** What the fixture's terminal streams received. */
async function terminalLog(page: Page) {
  return page.evaluate(() => window.__fixture?.terminals.log ?? []);
}

const inTerminal = (page: Page) => page.evaluate(() => !!document.activeElement?.closest('.xt'));

test('dock: tabs per shell grouped by workspace; xterm loads on open; typing and resize reach the stream', async ({ page }) => {
  const scripts: string[] = [];
  page.on('request', (r) => scripts.push(r.url()));
  await start(page, coord);
  const dock = page.getByRole('region', { name: 'Terminals' });
  const tabs = dock.getByRole('tablist', { name: 'Shells' });
  await expect(tabs).toContainText('devbox:~/src/bench');
  await expect(tabs).toContainText('buildbox:~/src/bench');
  await expect(tabs.getByRole('tab', { name: /^buildbox/ })).toContainText('agent');
  expect(scripts.some((u) => /xterm/.test(u))).toBe(false);

  await tabs.getByRole('tab', { name: /^devbox/ }).click();
  const rows = dock.locator('.xterm-rows');
  await expect(rows).toContainText('cargo test -q');
  await expect(dock.locator('.xt-agent')).toHaveCount(1);
  expect(scripts.some((u) => /xterm/.test(u))).toBe(true);

  // Your own terminal takes typing.
  await tabs.getByRole('tab', { name: 'you devbox' }).click();
  await expect(rows).toContainText('cargo test -q');
  await dock.locator('.xterm').click();
  await page.keyboard.type('echo hi');
  await page.keyboard.press('Enter');
  await expect(rows).toContainText('echo: ran in the fixture');
  const log = await terminalLog(page);
  expect(log.map((l) => l.target)).toEqual([
    { session: coord, shell: 'devbox' },
    { session: coord, shell: 'you@devbox' },
  ]);
  expect(log[1].inputs.join('')).toBe('echo hi\r');
  expect(log[1].resizes.length).toBeGreaterThan(0);

  // Another tab is another stream; closing the dock ends them.
  await tabs.getByRole('tab', { name: /^buildbox/ }).click();
  await expect.poll(async () => (await terminalLog(page)).map((l) => [l.target.shell, l.closed])).toEqual([
    ['devbox', true],
    ['you@devbox', true],
    ['buildbox', false],
  ]);
  await dock.getByRole('button', { name: 'Close terminals' }).click();
  await expect(rows).toHaveCount(0);
  await expect.poll(async () => (await terminalLog(page)).every((l) => l.closed)).toBe(true);
});

test("the agent's shells are read-only: typing sends nothing and hints once; Ctrl-C interrupts its running command", async ({ page }) => {
  await start(page, coord);
  const dock = page.getByRole('region', { name: 'Terminals' });
  const tabs = dock.getByRole('tablist', { name: 'Shells' });
  // The agent's tabs are marked read-only (with a tooltip); yours aren't.
  for (const name of ['devbox read-only', 'buildbox read-only agent']) {
    const tab = tabs.getByRole('tab', { name, exact: true });
    await expect(tab).toBeVisible();
    await expect(tab.locator('.ro')).toHaveAttribute('title', /^Read-only: the agent's shell/);
  }
  await expect(tabs.getByRole('img', { name: 'read-only' })).toHaveCount(2);

  await tabs.getByRole('tab', { name: /^devbox/ }).click();
  const rows = dock.locator('.xterm-rows');
  await expect(rows).toContainText('cargo test -q');
  await expect(dock.locator('.xt.ro')).toHaveCount(1);
  await dock.locator('.xterm').click();
  await page.keyboard.type('ls');
  await page.keyboard.press('Enter');
  const hint = dock.getByRole('status').filter({ hasText: "The agent's shell. Use + for your own terminal." });
  await expect(hint).toBeVisible();
  expect((await terminalLog(page))[0].inputs).toEqual([]);

  // While its command runs, Ctrl-C goes through; other keys don't, and the hint doesn't come back.
  await tabs.getByRole('tab', { name: /^buildbox/ }).click();
  await expect(hint).toHaveCount(0);
  await expect(rows).toContainText('cargo test -q');
  await dock.locator('.xterm').click();
  await page.keyboard.type('q');
  await page.keyboard.press('Control+c');
  await expect.poll(async () => (await terminalLog(page))[1]?.inputs).toEqual(['\x03']);
  await expect(hint).toHaveCount(0);

  // Your own terminal types as before.
  await tabs.getByRole('tab', { name: 'you devbox' }).click();
  await expect(dock.locator('.xt.ro')).toHaveCount(0);
  await dock.locator('.xterm').click();
  await page.keyboard.type('pwd');
  await expect.poll(async () => (await terminalLog(page))[2]?.inputs.join('')).toBe('pwd');
});

test('keys: Ctrl-h/j/k/l navigate unless a pass-through program is in the foreground; Ctrl-\\ sends the next key', async ({ page }) => {
  await start(page, coord);
  const dock = page.getByRole('region', { name: 'Terminals' });
  await dock.getByRole('tab', { name: 'you devbox' }).click();
  await expect(dock.locator('.xterm-rows')).toContainText('cargo test -q');
  await dock.locator('.xterm').click();
  expect(await inTerminal(page)).toBe(true);

  // At the shell prompt the navigator moves focus out of the terminal.
  await page.keyboard.press('Control+k');
  await expect.poll(() => inTerminal(page)).toBe(false);

  await dock.locator('.xterm').click();
  await page.keyboard.type('vim');
  await page.keyboard.press('Enter');
  await expect(dock.locator('.meta.pass')).toHaveText('Ctrl-h/j/k/l go to vim');
  await page.keyboard.press('Control+k');
  expect(await inTerminal(page)).toBe(true);
  await page.keyboard.type(':q');
  await page.keyboard.press('Enter');
  await expect(dock.locator('.meta')).toHaveCount(0);

  // The escape hatch: Ctrl-\ then Ctrl-l clears the shell's screen instead of moving focus.
  await page.keyboard.press('Control+\\');
  await expect(dock.locator('.xt-prefix')).toBeVisible();
  await page.keyboard.press('Control+l');
  expect(await inTerminal(page)).toBe(true);
  const [log] = await terminalLog(page);
  expect(log.inputs).toContain('\x0b');
  expect(log.inputs).toContain('\x0c');
});

test('a terminal_input request opens and focuses the waiting shell, which takes typing', async ({ page }) => {
  await start(page, waiting);
  const card = page.locator('[data-request="req-term-1"]');
  await card.getByRole('button', { name: 'Open terminal “buildbox”' }).click();
  const dock = page.getByRole('region', { name: 'Terminals' });
  const tab = dock.getByRole('tab', { name: /^buildbox/ });
  await expect(tab).toHaveAttribute('aria-selected', 'true');
  await expect(tab.getByRole('img', { name: 'read-only' })).toHaveCount(0);
  await expect(dock.getByRole('status').filter({ hasText: 'Waiting for input' })).toBeVisible();
  await expect(dock.locator('.xt.ro')).toHaveCount(0);
  await expect.poll(() => inTerminal(page)).toBe(true);
  await page.keyboard.type('sudo true');
  await page.keyboard.press('Enter');
  await page.keyboard.type('s3cret');
  await page.keyboard.press('Enter');
  await expect(dock.locator('.xterm-rows')).toContainText('authenticated');
  await expect(dock.locator('.xterm-rows')).not.toContainText('s3cret');
});

test('phone: the terminal opens full screen with an extra-keys row, except for a read-only shell', async ({ browser }) => {
  const ctx = await browser.newContext({ viewport: { width: 393, height: 851 }, isMobile: true, hasTouch: true });
  const page = await ctx.newPage();
  await page.goto(`/?paused#/s/${coord}`);
  const dock = page.getByRole('region', { name: 'Terminals' });
  const keys = page.getByRole('toolbar', { name: 'Extra keys' });
  await dock.getByRole('tab', { name: /^devbox/ }).click();
  await expect(page.locator('.dock.phone.open')).toBeVisible();
  await expect(dock.locator('.xterm-rows')).toContainText('cargo test -q');
  await expect(keys).toHaveCount(0);
  await dock.getByRole('button', { name: 'Back' }).click();

  await dock.getByRole('tab', { name: 'you devbox' }).click();
  await expect(page.locator('.dock.phone.open')).toBeVisible();
  await expect(dock.locator('.xterm-rows')).toContainText('cargo test -q');
  for (const k of ['Esc', 'Tab', 'Ctrl', '↑']) await expect(keys.getByRole('button', { name: k, exact: true })).toBeVisible();
  await keys.getByRole('button', { name: '↑', exact: true }).click();
  await keys.getByRole('button', { name: 'Ctrl', exact: true }).click();
  await dock.locator('.xterm').click();
  await page.keyboard.type('c');
  await expect.poll(async () => (await terminalLog(page))[1]?.inputs).toEqual(['\x1b[A', '\x03']);
  await dock.getByRole('button', { name: 'Back' }).click();
  await expect(page.locator('.dock.phone.open')).toHaveCount(0);
  await ctx.close();
});

const BENCH_DEVBOX = '01JAW000000000000000000012';
const BENCH_BUILDBOX = '01JAW000000000000000000013';

test('your terminals: "+" opens one sandboxed, or unsandboxed after a confirm; theirs are marked; closing ends one', async ({ page }) => {
  await start(page, coord);
  const dock = page.getByRole('region', { name: 'Terminals' });
  const tabs = dock.getByRole('tablist', { name: 'Shells' });
  // Your tabs say "you" (or "unsandboxed", in red); the agent's have no such badge.
  await expect(tabs.getByRole('tab', { name: 'you devbox' })).toBeVisible();
  const raw = tabs.getByRole('tab', { name: 'unsandboxed buildbox' });
  await expect(raw).toBeVisible();
  await expect(tabs.locator('.tabw.raw')).toHaveCount(1);
  // Each tab's text starts with its badge or name.
  await expect(tabs.getByRole('tab')).toHaveText([/^devbox\s*$/, /^you devbox\s*$/, /^buildbox\s+agent\s*$/, /^unsandboxed buildbox\s*$/]);
  await expect(tabs.locator('.tabw.mine')).toHaveCount(2);

  // "+" lists every workspace, sandboxed and unsandboxed.
  await dock.getByRole('button', { name: 'New terminal' }).click();
  const menu = page.getByRole('menu', { name: 'New terminal' });
  await expect(menu.getByRole('menuitem')).toHaveText(['devbox:~/src/bench', 'Unsandboxed…', 'buildbox:~/src/bench', 'Unsandboxed…']);
  await menu.getByRole('menuitem', { name: 'devbox:~/src/bench', exact: true }).click();
  await expect(menu).toHaveCount(0);
  await expect.poll(async () => (await calls(page, 'session.terminal_open')).map((c) => c.params)).toEqual([
    expect.objectContaining({ id: coord, workspace_id: BENCH_DEVBOX, sandbox: 'workspace', confirm: false }),
  ]);
  // The new terminal is selected; it shows once the summary lists it.
  await expect(dock.getByRole('status').filter({ hasText: 'Opening terminal…' })).toBeVisible();

  // Unsandboxed asks first, in one line; cancelling opens nothing.
  await dock.getByRole('button', { name: 'New terminal' }).click();
  await menu.getByRole('menuitem', { name: 'Unsandboxed… buildbox:~/src/bench' }).click();
  const confirm = page.getByRole('alertdialog', { name: 'Open an unsandboxed terminal?' });
  await expect(confirm).toContainText('Runs as alice on buildbox without the sandbox.');
  await confirm.getByRole('button', { name: 'Cancel' }).click();
  expect(await calls(page, 'session.terminal_open')).toHaveLength(1);
  await dock.getByRole('button', { name: 'New terminal' }).click();
  await menu.getByRole('menuitem', { name: 'Unsandboxed… buildbox:~/src/bench' }).click();
  await confirm.getByRole('button', { name: 'Open unsandboxed' }).click();
  await expect.poll(async () => (await calls(page, 'session.terminal_open'))[1]?.params).toEqual(
    expect.objectContaining({ workspace_id: BENCH_BUILDBOX, sandbox: 'unsandboxed', confirm: true }),
  );

  // The unsandboxed terminal is red above the terminal too.
  await raw.click();
  await expect(dock.getByRole('status').filter({ hasText: 'UNSANDBOXED' })).toContainText('as alice on buildbox');
  await expect(dock).toHaveClass(/\braw\b/);
  await expect(dock.locator('.xterm-rows')).toContainText('$');
  const last = (await terminalLog(page)).at(-1);
  expect(last?.target).toEqual({ session: coord, shell: 'you@buildbox' });

  // Closing your idle terminal ends it at once; a busy one asks first.
  await tabs.getByRole('button', { name: 'End terminal devbox' }).click();
  await expect.poll(async () => (await calls(page, 'session.terminal_close')).map((c) => c.params)).toEqual([expect.objectContaining({ id: coord, name: 'you@devbox' })]);
  await dock.locator('.xterm').click();
  await page.keyboard.type('vim');
  await page.keyboard.press('Enter');
  await expect(dock.locator('.meta')).toContainText('vim');
  await tabs.getByRole('button', { name: 'End terminal buildbox' }).click();
  const ask = page.getByRole('alertdialog', { name: 'End terminal buildbox?' });
  await expect(ask).toContainText('vim is still running in it.');
  await ask.getByRole('button', { name: 'End terminal' }).click();
  await expect.poll(async () => (await calls(page, 'session.terminal_close')).map((c) => (c.params as { name: string }).name)).toEqual(['you@devbox', 'you@buildbox']);
  // The agent's tabs have no close button.
  await expect(tabs.getByRole('button', { name: /^End terminal/ })).toHaveCount(2);
});

test('phone: "+" is full screen, and an unsandboxed terminal is red full screen', async ({ browser }) => {
  const ctx = await browser.newContext({ viewport: { width: 393, height: 851 }, isMobile: true, hasTouch: true });
  const page = await ctx.newPage();
  await page.goto(`/?paused#/s/${coord}`);
  const dock = page.getByRole('region', { name: 'Terminals' });
  await dock.getByRole('button', { name: 'New terminal' }).click();
  const menu = page.getByRole('menu', { name: 'New terminal' });
  await expect(menu).toHaveClass(/\bphone\b/);
  const box = await menu.boundingBox();
  expect(box && box.width >= 393 && box.height >= 851).toBe(true);
  await menu.getByRole('menuitem', { name: 'Unsandboxed… devbox:~/src/bench' }).click();
  await page.getByRole('alertdialog', { name: 'Open an unsandboxed terminal?' }).getByRole('button', { name: 'Open unsandboxed' }).click();
  await expect.poll(async () => (await calls(page, 'session.terminal_open'))[0]?.params).toEqual(
    expect.objectContaining({ workspace_id: BENCH_DEVBOX, sandbox: 'unsandboxed', confirm: true }),
  );
  await dock.getByRole('button', { name: 'Back' }).click();
  await dock.getByRole('tab', { name: 'unsandboxed buildbox' }).click();
  await expect(page.locator('.dock.phone.open.raw')).toBeVisible();
  await expect(dock.getByRole('status').filter({ hasText: 'UNSANDBOXED' })).toBeVisible();
  await ctx.close();
});
