import { expect, test, type Page } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };
import { calls, S, start } from './helpers';

// The terminal dock (spec §15): no terminal UI until one is opened (⋯ › Terminal, or Terminal on
// the Agent page); a terminal opens in the session's directory, takes typing (Ctrl-h/j/k/l
// included; Ctrl-\ then h/j/k/l leaves it), reattaches with its replay after the link drops,
// and closes from its tab. On a phone it is full screen, with the extra keys.

const AGENT = 'agent-alpha';
const workdir = (id: string) => fixture.snapshot.sessions.find((s) => s.id === id)!.workdir;
const dock = (page: Page) => page.getByRole('region', { name: 'Terminals' });
const screen = (page: Page) => page.locator('[data-terminal] .xterm-rows');
/** What the fixture's streams of the first terminal received. */
const typed = (page: Page) => page.evaluate(() => window.__fixture!.terminals.log.flatMap((l) => l.inputs).join(''));

async function openFromMenu(page: Page) {
  await page.locator('[data-pane="header"]').getByRole('button', { name: 'Session actions' }).click();
  await page.locator('[data-pane="header"]').getByRole('menu').getByRole('menuitem', { name: 'Terminal' }).click();
}

/** Types into the terminal shown (its textarea has the keyboard). */
async function typeLine(page: Page, line: string) {
  await page.locator('[data-terminal] textarea').focus();
  await page.keyboard.type(line);
  await page.keyboard.press('Enter');
}

test.describe('desktop', () => {
  test('a terminal opens in the session directory, takes typing and closes', async ({ page }) => {
    await start(page, S.auth);
    await expect(dock(page)).toHaveCount(0);
    await openFromMenu(page);
    await expect.poll(async () => (await calls(page, 'terminal.open')).map((c) => c.params)).toEqual([{ agent: AGENT, cwd: workdir(S.auth) }]);
    const name = workdir(S.auth).split('/').pop()!;
    const tab = dock(page).getByRole('tab', { name, exact: true });
    await expect(tab).toHaveAttribute('aria-selected', 'true');
    await expect(screen(page)).toContainText('agent@agent-alpha');
    await typeLine(page, 'pwd');
    await expect(screen(page)).toContainText(`/home/agent/work/${name}`);
    await typeLine(page, 'id -un');
    await expect(screen(page)).toContainText(/\$ id -un\s*agent/);

    // Another one from "+": named apart. Closing its tab closes it on the agent.
    await dock(page).getByRole('button', { name: 'New terminal' }).click();
    const second = dock(page).getByRole('tab', { name: `${name}-2`, exact: true });
    await expect(second).toHaveAttribute('aria-selected', 'true');
    // A long name is cut in the middle: the end that tells the tabs apart stays in view.
    expect(await second.locator('.head').evaluate((e) => e.scrollWidth > e.clientWidth)).toBe(true);
    const tail = second.locator('.tail');
    await expect(tail).toHaveText(/-2$/);
    const [tabBox, tailBox] = [(await second.boundingBox())!, (await tail.boundingBox())!];
    expect(tailBox.x + tailBox.width).toBeLessThanOrEqual(tabBox.x + tabBox.width);
    await dock(page).getByRole('button', { name: `Close terminal ${name}-2`, exact: true }).click();
    await expect.poll(async () => (await calls(page, 'terminal.close')).length).toBe(1);
    await expect(dock(page).getByRole('tab')).toHaveCount(1);

    // Folded, the dock is one line of tabs.
    await dock(page).getByRole('button', { name: 'Fold the terminals' }).click();
    await expect(screen(page)).toHaveCount(0);
    expect((await dock(page).boundingBox())!.height).toBeLessThanOrEqual(40);
    await tab.click();
    await expect(screen(page)).toContainText(`/home/agent/work/${name}`);
  });

  test('the shell takes Ctrl-h/j/k/l; Ctrl-\\ then k leaves the terminal', async ({ page }) => {
    await start(page, S.auth);
    await openFromMenu(page);
    await expect(screen(page)).toContainText('agent@agent-alpha');
    await page.locator('[data-terminal] textarea').focus();
    await page.keyboard.press('Control+l');
    await page.keyboard.press('Control+h');
    await expect.poll(() => typed(page)).toContain('\x0c\x08');
    expect(await page.evaluate(() => !!document.activeElement?.closest('[data-terminal]'))).toBe(true);
    await page.keyboard.press('Control+\\');
    await expect(page.getByRole('status').filter({ hasText: 'Ctrl-\\: h/j/k/l moves the focus' })).toBeVisible();
    await page.keyboard.press('k');
    await expect.poll(() => page.evaluate(() => !!document.activeElement?.closest('[data-terminal]'))).toBe(false);
    expect(await typed(page)).not.toContain('k');
  });

  test("a lost link reattaches with the replay; the agent's other sessions show the terminal", async ({ page }) => {
    await start(page, S.auth);
    await openFromMenu(page);
    await typeLine(page, 'echo before');
    await expect(screen(page)).toContainText('echo: ran in the fixture');
    const [opened] = await calls(page, 'terminal.open');
    const id = await page.evaluate(() => window.__fixture!.terminals.log[0].target.id);
    await page.evaluate((id) => window.__fixture!.terminals.drop(id), id);
    await expect(dock(page).getByRole('status')).toHaveText("Agent-alpha can't be reached");
    await expect(dock(page).getByRole('status')).toHaveCount(0);
    await expect(screen(page)).toContainText('echo: ran in the fixture');
    expect(opened.params).toMatchObject({ agent: AGENT });

    // Another session of the agent shows the same terminal (it is the agent's).
    await page.getByRole('option', { name: /flaky e2e tests/ }).click();
    await expect(dock(page).getByRole('tab')).toHaveCount(1);
  });

  test('the Agent page opens a terminal in the home directory', async ({ page }) => {
    await page.goto(`/?paused#/a/${AGENT}`);
    const agentPage = page.getByRole('region', { name: `Agent ${AGENT}` });
    await expect(agentPage).toBeVisible();
    await expect(dock(page)).toHaveCount(0);
    await page.getByRole('button', { name: `New terminal in ${AGENT}` }).click();
    await expect.poll(async () => (await calls(page, 'terminal.open')).map((c) => c.params)).toEqual([{ agent: AGENT, cwd: '~' }]);
    await expect(dock(page).getByRole('tab', { name: '~', exact: true })).toBeVisible();
    await typeLine(page, 'pwd');
    await expect(screen(page)).toContainText('/home/agent');
  });
});

test.describe('phone', () => {
  test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });

  test('a terminal is full screen with the extra keys; back leaves its tab below the composer', async ({ page }) => {
    await page.goto(`/?paused#/s/${S.auth}`);
    await expect(page.getByLabel('Message')).toBeVisible();
    await openFromMenu(page);
    await expect(screen(page)).toContainText('agent@agent-alpha');
    const box = (await dock(page).boundingBox())!;
    expect(box.height).toBeGreaterThanOrEqual(800);
    const keys = page.getByRole('toolbar', { name: 'Extra keys' });
    await keys.getByRole('button', { name: 'Up' }).click();
    await keys.getByRole('button', { name: 'Tab' }).click();
    await keys.getByRole('button', { name: 'Control' }).click();
    await expect(keys.getByRole('button', { name: 'Control' })).toHaveAttribute('aria-pressed', 'true');
    await page.locator('[data-terminal] textarea').focus();
    await page.keyboard.type('c');
    await expect.poll(() => typed(page)).toBe('\x1b[A\t\x03');
    await expect(keys.getByRole('button', { name: 'Control' })).toHaveAttribute('aria-pressed', 'false');

    await dock(page).getByRole('button', { name: 'Back to the session' }).click();
    await expect(keys).toHaveCount(0);
    await expect(page.getByLabel('Message')).toBeVisible();
    const name = workdir(S.auth).split('/').pop()!;
    await dock(page).getByRole('tab', { name, exact: true }).click();
    await expect(keys).toBeVisible();
  });
});
