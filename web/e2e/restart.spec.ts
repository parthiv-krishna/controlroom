import { expect, test, type Page } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };
import timelines from '../fixtures/timelines.json' with { type: 'json' };
import type { FeedSession, TimelineItem } from '../src/lib/protocol';
import { S, calls, emitSession, emitState, start } from './helpers';

// Restarting a session's agent (⋯ › Restart agent; a running turn stops after a one-line
// confirm; the fixture's state doesn't change, the calls are checked), what the agent daemon's
// own restarts show (one timeline line with details; "Can't reach the model provider" on the
// attention line when they can't help), and the credential problem that sends the user to
// Settings › Models.
const header = (page: Page) => page.locator('[data-pane="header"]');
const line = (page: Page) => page.locator('[data-attention]');
const restarts = async (page: Page) => (await calls(page, 'session.restart')).map((c) => (c.params as { id: string }).id);
// SAFETY: JSON imports widen string unions; fixture.test.ts checks the fixture's consistency.
const session = (id: string) => fixture.snapshot.sessions.find((s) => s.id === id) as unknown as FeedSession;

async function restartFromMenu(page: Page) {
  await header(page).getByRole('button', { name: 'Session actions' }).click();
  await header(page).getByRole('menu').getByRole('menuitem', { name: 'Restart agent' }).click();
}

test('⋯ › Restart agent: at once when idle, after a confirm while a turn runs', async ({ page }) => {
  await start(page, S.blog);
  await restartFromMenu(page);
  await expect.poll(() => restarts(page)).toEqual([S.blog]);
  await expect(page.getByRole('alertdialog')).toHaveCount(0);

  // A running session (the page stays: the calls so far are kept).
  await page.getByRole('option', { name: /flaky e2e tests/ }).click();
  await restartFromMenu(page);
  const confirm = page.getByRole('alertdialog', { name: 'Stop the turn and restart the agent?' });
  await confirm.getByRole('button', { name: 'Cancel' }).click();
  expect(await restarts(page)).toEqual([S.blog]);
  await restartFromMenu(page);
  await confirm.getByRole('button', { name: 'Restart' }).click();
  await expect.poll(() => restarts(page)).toEqual([S.blog, S.flaky]);
});

test("the model unreachable: the failed state's attention item, with the proxy's warning, and no restart hint", async ({ page }) => {
  await start(page, S.blog);
  const failure = page.locator('[data-model-unreachable]');
  await expect(failure).toHaveCount(0);
  const problem = { error: 'Connection error.', proxy_log: 'tls_intercept: handshake failed for example.com:443', at: 1767592800000 };
  const failed = { ...session(S.blog), state: 'failed', last_outcome: 'failed', last_error: 'Connection error.', unread: true, model_unreachable: problem } as FeedSession;
  await emitState(page, [{ kind: 'session_upserted', session: failed }]);
  // It leads the line (above the blog session's open question), its details in the tooltip.
  await expect(line(page)).toHaveAttribute('data-model-unreachable', 'true');
  await expect(line(page).locator('.what')).toHaveText("Can't reach the model provider");
  await expect(line(page).locator('.lead')).toHaveAttribute('title', 'Connection error.\nSandbox proxy: tls_intercept: handshake failed for example.com:443');
  // Shown once: not also as "Turn failed", and credential changes need no restart hint.
  await expect(page.getByText('Turn failed')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Restart agent' })).toHaveCount(0);
  await line(page).getByRole('button', { name: 'Dismiss the failure' }).click();
  await expect.poll(async () => (await calls(page, 'session.mark_read')).map((c) => (c.params as { id: string }).id)).toContain(S.blog);
  await emitState(page, [{ kind: 'session_upserted', session: { ...failed, state: 'idle', last_outcome: 'completed', last_error: null, unread: false, model_unreachable: undefined } }]);
  await expect(failure).toHaveCount(0);
});

test('an automatic restart: one line in the timeline, its details on click', async ({ page }) => {
  await start(page, S.blog);
  const timeline = page.getByRole('main').getByLabel('Timeline');
  const detail = 'The run failed after the agent\'s own retries: Connection error.\nIts prompt is sent again to the restarted agent.';
  // At the end of the recorded timeline, where the agent daemon puts it.
  // SAFETY: JSON imports widen string unions; fixture.test.ts checks the fixture's consistency.
  const head = (timelines as unknown as Record<string, { items: TimelineItem[] }>)[S.blog].items.reduce((max, i) => Math.max(max, i.seq_to), 0);
  const item = (id: string, ts: number) =>
    ({ id, seq_from: head, seq_to: head, actor: 'root', ts, streaming: false, kind: 'notice', level: 'info', text: 'Agent restarted: the model was unreachable', detail }) as TimelineItem;
  await emitSession(page, S.blog, [{ op: 'upsert', item: item('heal-1', 1767592800000) }]);
  const line = timeline.getByRole('button', { name: 'Agent restarted: the model was unreachable: show details' });
  await expect(line).toBeVisible();
  await expect(timeline.getByText('Its prompt is sent again')).toHaveCount(0);
  await line.click();
  await expect(timeline.getByText(/Its prompt is sent again to the restarted agent/)).toBeVisible();
  await expect(timeline.getByRole('button', { name: 'Agent restarted: the model was unreachable: hide details' })).toHaveAttribute('aria-expanded', 'true');
  // A later restart is its own line, never folded into the first.
  await emitSession(page, S.blog, [{ op: 'upsert', item: item('heal-2', 1767600000000) }]);
  await expect(timeline.locator('[data-notice-detail]')).toHaveCount(2);
});

test('a credential problem leads the attention line and opens Settings › Models', async ({ page }) => {
  await start(page, S.blog);
  const notice = line(page);
  await expect(notice.locator('.what')).toHaveText('Which audience should the post target?');
  const problem = { provider: 'openai-codex', label: 'ChatGPT (Codex)', sign_in: true, reason: 'refreshing openai-codex failed: invalid_grant', at: 1767592800000 };
  await emitState(page, [{ kind: 'session_upserted', session: { ...session(S.blog), credential_problem: problem } }]);
  await expect(notice.locator('.what')).toHaveText('ChatGPT (Codex) sign-in needs attention');
  await expect(notice.locator('.lead')).toHaveAttribute('title', problem.reason);
  await expect(page.getByText('fetch failed')).toHaveCount(0);
  await notice.getByRole('button', { name: 'Open Settings › Models to fix the ChatGPT (Codex) sign-in' }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await expect(settings.getByRole('tab', { name: 'Models' })).toHaveAttribute('aria-selected', 'true');
  await page.keyboard.press('Escape');
  await emitState(page, [{ kind: 'session_upserted', session: { ...session(S.blog), credential_problem: undefined } }]);
  await expect(notice.locator('.what')).toHaveText('Which audience should the post target?');
});
