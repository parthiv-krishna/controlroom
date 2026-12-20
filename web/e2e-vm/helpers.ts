import { existsSync, renameSync, writeFileSync } from 'node:fs';
import { expect, type Browser, type BrowserContext, type Locator, type Page } from '@playwright/test';

/** A required E2E_* setting. */
export function env(name: string): string {
  const value = process.env[name];
  if (value === undefined) throw new Error(`${name} is not set (the VM test sets it)`);
  return value;
}

/**
 * A step done outside the browser by the VM test script (nix/tests/e2e.py): writes
 * `<E2E_GATES>/<name>.reached` with `payload`, then waits until the script releases it.
 */
export async function step(name: string, payload: Record<string, unknown> = {}): Promise<void> {
  const gates = env('E2E_GATES');
  writeFileSync(`${gates}/${name}.tmp`, JSON.stringify(payload));
  renameSync(`${gates}/${name}.tmp`, `${gates}/${name}.reached`);
  const released = `${gates}/${name}.release`;
  await expect.poll(() => existsSync(released), { message: `step ${name} released`, timeout: 10 * 60_000, intervals: [250] }).toBe(true);
}

/** The mock OIDC provider's users (nix/tests/mock-idp.py): bob, an admin and a member of both agents, signs the scenarios in; alice is a user, a member of agent-alpha only. */
export type User = 'alice' | 'bob';

/** A new browser (its own device) signed in as `user`, named `device`. */
export async function signIn(browser: Browser, device: string, user: User = 'bob'): Promise<{ context: BrowserContext; page: Page }> {
  const context = await browser.newContext();
  const page = await context.newPage();
  await login(page, device, user);
  return { context, page };
}

/**
 * Signs `page` in as `user` through the mock OIDC provider (it signs in whoever the browser picked
 * there) and names its device on first load.
 */
export async function login(page: Page, device: string, user: User = 'bob'): Promise<void> {
  await page.goto(`${env('E2E_IDP')}/login?user=${user}`);
  await page.goto('/auth/login?return_to=/');
  await expect(page.getByRole('listbox', { name: 'Session list' })).toBeVisible();
  const naming = page.getByRole('region', { name: 'Name this device' });
  await naming.getByLabel('Device name').fill(device);
  await naming.getByRole('button', { name: 'Save' }).click();
  await expect(naming).toHaveCount(0);
}

/** Closes Settings. */
export async function closeSettings(page: Page): Promise<void> {
  await page.getByRole('button', { name: 'Close settings' }).click();
}

/** Picks `value` in an app dropdown labelled `label` (inside `scope`). */
export async function choose(scope: Locator, label: string, value: string | RegExp): Promise<void> {
  await scope.getByRole('button', { name: label, exact: true }).click();
  const option = scope.getByRole('listbox', { name: label, exact: true }).getByRole('option').filter({ has: scope.page().locator('.dd-l').getByText(value, { exact: true }) });
  await option.click();
}

/** A session's row in the session list. */
function sessionRow(page: Page, name: string): Locator {
  return page.getByRole('listbox', { name: 'Session list' }).getByRole('option').filter({ has: page.locator('.nm').getByText(name, { exact: true }) });
}

/** Opens a session from the list. */
export async function openSession(page: Page, name: string): Promise<void> {
  await sessionRow(page, name).click();
  await expect(header(page).locator('.et.heading')).toHaveText(name);
}

/**
 * Creates a session from the new-session dialog (on `agent`, else the dialog's choice: the first
 * running agent) and waits until it is open. Without a prompt nothing runs yet.
 */
export async function newSession(page: Page, opts: { name: string; prompt?: string; agent?: string }): Promise<void> {
  await page.getByRole('button', { name: 'New session', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'New session' });
  if (opts.agent) await choose(dialog, 'Agent', opts.agent);
  await dialog.getByLabel('Name').fill(opts.name);
  if (opts.prompt) await dialog.getByLabel('Prompt').fill(opts.prompt);
  await dialog.getByRole('button', { name: /Create$/ }).click();
  await expect(dialog).toHaveCount(0);
  await expect(header(page).locator('.et.heading')).toHaveText(opts.name);
}

/** The open session's id, from the address. */
export function openSessionId(page: Page): string {
  const id = /#\/s\/([0-9A-Z]{26})/.exec(page.url())?.[1];
  if (!id) throw new Error(`no session open at ${page.url()}`);
  return id;
}

/** The open session's header (title, status, badges, actions). */
export function header(page: Page): Locator {
  return page.locator('[data-pane="header"]');
}

/** Picks an action from the session header's ⋯ menu. */
export async function sessionAction(page: Page, name: string | RegExp): Promise<void> {
  await header(page).getByRole('button', { name: 'Session actions' }).click();
  // Some actions are toggles (Schedules is a menuitemcheckbox); match either role by name.
  const menu = header(page).getByRole('menu');
  await menu.getByRole('menuitem', { name }).or(menu.getByRole('menuitemcheckbox', { name })).click();
}

/** The open session's timeline. */
export function timeline(page: Page): Locator {
  return page.locator('[data-pane="session"][aria-label="Timeline"]');
}

/** The open session's request cards of a kind (a CSS suffix), in its timeline (open ones are answered there). */
export function requestCards(page: Page, kind: string): Locator {
  return timeline(page).locator(`.rq-${kind}`);
}

/** The open session's last agent message. */
export function lastReply(page: Page): Locator {
  return timeline(page).locator('.msg.r-agent').last();
}

/** The open session's tool calls whose title contains `title`. */
export function toolCalls(page: Page, title: string | RegExp): Locator {
  return timeline(page).locator('.tool').filter({ has: page.locator('.head .title').getByText(title) });
}

/** Sends a message from the open session's composer. */
export async function send(page: Page, text: string): Promise<void> {
  await page.getByLabel('Message').fill(text);
  await page.getByLabel('Message').press('Enter');
  await expect(page.getByLabel('Message')).toHaveValue('');
}

/** Waits until the open session's run has ended. */
export async function settled(page: Page): Promise<void> {
  await expect(header(page).locator('.status')).toHaveText('Complete', { timeout: 120_000 });
}
