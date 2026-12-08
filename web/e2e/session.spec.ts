import { expect, test } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };
import type { FeedSession } from '../src/lib/protocol';
import { S, calls, emitState, start } from './helpers';

test('request card: Allow once records request.respond on the session', async ({ page }) => {
  await start(page, S.auth);
  const card = page.getByRole('main').locator('[data-request="req-2"]');
  await expect(card.getByText('Edit src/auth/refresh.rs')).toBeVisible();
  await card.getByRole('button', { name: 'Allow once' }).click();
  await expect.poll(async () => (await calls(page, 'request.respond')).map((c) => c.params)).toContainEqual(
    expect.objectContaining({ id: S.auth, request_id: 'req-2', response: { kind: 'choice', option_id: 'allow_once' } }),
  );
});

test('request card: Reject & steer denies and sends the text', async ({ page }) => {
  await start(page, S.auth);
  const card = page.getByRole('main').locator('[data-request="req-2"]');
  await card.getByRole('button', { name: 'Reject & steer…' }).click();
  await card.getByLabel('Steer').fill('Use a mutex instead');
  await card.getByLabel('Steer').press('Enter');
  const [call] = await calls(page, 'request.respond');
  expect(call.params).toMatchObject({ response: { kind: 'choice', option_id: 'reject' }, then: [{ kind: 'text', text: 'Use a mutex instead' }] });
});

test('a subagent request rolled up to the parent is answered on the child', async ({ page }) => {
  await start(page, S.coord);
  const card = page.getByRole('main').locator('[data-request="req-3"]');
  await expect(card.getByText('from subagent')).toBeVisible();
  await card.getByRole('button', { name: 'Allow once' }).click();
  const [call] = await calls(page, 'request.respond');
  expect(call.params).toMatchObject({ id: '01JAS000000000000000000012', request_id: 'req-3' });
});

test('composer: Enter queues while busy, Esc stops; queue items show sending and send now', async ({ page }) => {
  await start(page, S.flaky);
  const queue = page.getByLabel('Queue');
  await expect(queue.getByText('sending')).toBeVisible();
  // Row actions show on hover.
  const row = queue.locator('.item').filter({ hasNotText: 'sending' }).first();
  await row.hover();
  await row.getByRole('button', { name: '⚡ Send now' }).click();
  const composer = page.getByLabel('Message');
  await composer.fill('Also check the retry logic');
  await expect(page.getByRole('button', { name: '↵ Queue' })).toBeVisible();
  await composer.press('Enter');
  await composer.press('Escape');
  const methods = (await calls(page)).map((c) => c.method);
  expect(methods).toEqual(expect.arrayContaining(['queue.send_now', 'session.prompt', 'session.cancel']));
  const [prompt] = await calls(page, 'session.prompt');
  expect(prompt.params).toMatchObject({ content: [{ kind: 'text', text: 'Also check the retry logic' }], if_busy: 'queue', origin: { kind: 'user' } });
});

test('scripted feed: the in-flight queue item is echoed and leaves the queue', async ({ page }) => {
  await start(page, S.flaky);
  const queue = page.getByLabel('Queue');
  await expect(queue.getByText('Re-run only the failing spec')).toBeVisible();
  await page.evaluate(() => {
    window.__fixture?.step();
    window.__fixture?.step();
  });
  await expect(queue.getByText('Re-run only the failing spec')).toHaveCount(0);
  await expect(page.getByRole('option', { name: /flaky e2e tests/ })).toContainText('Re-running the failing spec');
});

test('todo panel and auto-continue; a running job from the strip', async ({ page }) => {
  await start(page, S.jobs);
  // Folded below the transcript, as a one-line summary with the auto-continue switch beside it.
  const summary = page.getByRole('button', { name: 'Todo, 1 of 3 done' });
  await expect(summary).toHaveAttribute('aria-expanded', 'false');
  await expect(page.getByLabel('Todo', { exact: true })).toHaveCount(0);
  const auto = page.getByRole('switch', { name: 'Auto-continue' });
  await expect(auto).toBeChecked();
  await expect(auto).toHaveAccessibleDescription('waiting on job tests');
  await summary.click();
  const todo = page.getByLabel('Todo', { exact: true });
  await todo.getByLabel('Add todo').fill('Write the regression test');
  await todo.getByLabel('Add todo').press('Enter');
  await auto.click();
  await expect.poll(async () => (await calls(page, 'session.update')).at(-1)?.params).toMatchObject({ id: S.jobs, auto_continue: false });
  await page.getByLabel('Running jobs').getByRole('button', { name: /^Job tests/ }).click();
  const sheet = page.getByRole('dialog', { name: 'Jobs' });
  await expect(sheet.getByLabel('Log tail')).toContainText('FAIL e2e/queue.spec.ts');
  await expect(sheet.getByText(/wake in \d+s/)).toBeVisible();
  await sheet.getByRole('button', { name: 'Unfollow' }).click();
  await sheet.getByRole('button', { name: 'Kill job tests' }).click();
  const methods = (await calls(page)).map((c) => c.method);
  expect(methods).toEqual(expect.arrayContaining(['todo.add', 'session.update', 'job.logs', 'job.unfollow', 'job.kill']));
});

test('notifications: tiers, one entry per session and thing; an entry opens its request, answered there', async ({ page }) => {
  await start(page);
  await page.locator('body').press(']');
  const panel = page.getByRole('complementary', { name: 'Notifications' });
  await expect(panel.getByText('Needs you')).toBeVisible();
  await expect(panel.getByText('Questions', { exact: true })).toBeVisible();
  await expect(panel.getByText('Alerts', { exact: true })).toBeVisible();
  await expect(panel.getByText('Finished')).toBeVisible();
  // A problem says what it is, never the session's preview.
  await expect(panel.locator('.card.k-problem').filter({ hasText: 'nightly data pipeline' }).locator('.what')).toContainText('Interrupted');
  // An unreachable machine no session is blocked on isn't listed here.
  await expect(panel.locator('[data-blocked-machine]')).toHaveCount(0);
  // A session's three blocking requests are one entry: the oldest and "+2".
  const legacy = panel.locator('.card.k-blocking').filter({ hasText: 'legacy deploy scripts' });
  await expect(legacy).toHaveCount(1);
  await expect(legacy.locator('.tx')).toHaveText('Run unsandboxed on devbox: systemctl restart nginx');
  await expect(legacy.locator('.more')).toHaveText('+2');
  // The entry opens the session at the request, where Dismiss answers "declined".
  await panel.locator('.card.k-questions').filter({ hasText: 'blog: deep dive' }).locator('.ch b').click();
  const card = page.getByRole('main').locator('[data-request="req-12"]');
  await expect(card).toBeInViewport();
  await card.getByRole('button', { name: 'Dismiss' }).click();
  const [call] = await calls(page, 'request.respond');
  expect(call.params).toMatchObject({ id: S.blog, response: { kind: 'dismiss' } });
});

test('schedules panel: add a schedule', async ({ page }) => {
  await start(page, '01JAS000000000000000000018');
  const summary = page.getByRole('button', { name: 'Schedules (1)' });
  await expect(summary).toContainText('1 schedule');
  await expect(summary).toContainText(/next \w{3} \d\d:\d\d/);
  await summary.click();
  const panel = page.getByLabel('Schedules', { exact: true });
  await expect(panel.getByText('Weekdays 09:00')).toBeVisible();
  await panel.getByRole('button', { name: '+ Schedule' }).click();
  await panel.getByLabel('Schedule name').fill('Evening sweep');
  await panel.getByLabel('Cron expression').fill('0 18 * * *');
  await panel.getByLabel('Schedule message').fill('Summarize the day');
  await panel.getByRole('button', { name: 'Save' }).click();
  const [call] = await calls(page, 'schedules.create');
  expect(call.params).toMatchObject({ name: 'Evening sweep', spec: { kind: 'cron', expr: '0 18 * * *' }, message: 'Summarize the day' });
});

test('schedules panel: recent runs and run now', async ({ page }) => {
  await start(page, '01JAS000000000000000000018');
  await page.getByRole('button', { name: 'Schedules (1)' }).click();
  const row = page.getByLabel('Schedules', { exact: true }).locator('[data-schedule="01JAC000000000000000000001"]');
  await row.getByRole('button', { name: 'fired' }).click();
  await expect(row.locator('.hist')).toContainText('missed \u00d73');
  await expect(row.locator('.hist')).toContainText('devbox unreachable');
  await row.getByRole('button', { name: 'Run now' }).click();
  const [call] = await calls(page, 'schedules.run_now');
  expect(call.params).toEqual({ schedule_id: '01JAC000000000000000000001' });
});

test('a question with several parts is answered in one go', async ({ page }) => {
  await start(page, S.blog);
  const card = page.getByRole('main').locator('[data-request="req-12"]');
  await expect(card.getByText('Which sections should it cover?')).toBeVisible();
  await card.getByRole('button', { name: 'Operators' }).click();
  await card.getByRole('button', { name: 'Setup' }).click();
  await card.getByRole('button', { name: 'Benchmarks' }).click();
  await card.getByRole('button', { name: 'Answer' }).click();
  const [call] = await calls(page, 'request.respond');
  expect(call.params).toMatchObject({
    id: S.blog,
    request_id: 'req-12',
    response: {
      kind: 'answers',
      answers: [
        { question_id: 'q1', selected: ['Operators'], text: null },
        { question_id: 'q2', selected: ['Setup', 'Benchmarks'], text: null },
      ],
    },
  });
});

// The workspaces chip and its popover: e2e/workspaces.spec.ts.
test('a workspace on an unreachable machine: the session keeps its state, the workspace waits', async ({ page }) => {
  await start(page, S.dedupe);
  // Reachability shows on the workspace, where Retry is; no banner while nothing waits for it.
  await expect(page.locator('[data-machine-banner]')).toHaveCount(0);
  await page.getByRole('banner').getByRole('button', { name: '2 workspaces, 1 unavailable' }).click();
  const row = page.getByRole('dialog', { name: 'Session workspaces' }).locator('[data-workspace]').first();
  await expect(row).toContainText(/gpubox:~\/data\/dedupe\s*primary\s*unreachable since/);
  await row.getByRole('button', { name: 'Retry connecting to gpubox' }).click();
  await expect.poll(async () => (await calls(page, 'machines.reconnect')).map((c) => c.params)).toEqual([{ machine_id: '01JAM000000000000000000003' }]);
  await expect(page.getByRole('banner').getByText('Needs approval')).toBeVisible();
  // A tool call waits for gpubox: the attention line names it, with Retry.
  // SAFETY: JSON imports widen string unions; fixture.test.ts checks the fixture's consistency.
  const dedupe = fixture.snapshot.sessions.find((s) => s.id === S.dedupe) as unknown as FeedSession;
  await emitState(page, [{ kind: 'session_upserted', session: { ...dedupe, live_work: { ...dedupe.live_work, host_calls: 1 } } }]);
  await page.locator('[data-attention] .lead').click();
  const item = page.getByRole('dialog', { name: 'Needs attention' }).locator('[data-machine-banner="gpubox"]');
  await expect(item).toContainText('gpubox unreachable');
  await expect(item).toHaveAttribute('title', /Tool calls there wait up to 10m\.$/);
  await expect(item.getByRole('button', { name: 'Retry connecting to gpubox' })).toBeEnabled();
});

test('agent options follow agent_live: editable after a failed turn, locked while asleep', async ({ page }) => {
  // Failed, but the agent is still attached and ready.
  await start(page, '01JAS000000000000000000007');
  const model = page.getByRole('banner').getByRole('button', { name: 'Model' });
  await expect(model).toBeEnabled();
  await model.click();
  await page.getByRole('listbox', { name: 'Model' }).getByRole('option', { name: 'Small' }).click();
  await expect.poll(async () => (await calls(page, 'session.set_option')).at(-1)?.params).toMatchObject({
    id: '01JAS000000000000000000007', option_id: 'model', value: 'small',
  });
  // Asleep (no agent attached): locked.
  await start(page, '01JAS000000000000000000010');
  await expect(page.getByRole('banner').getByRole('button', { name: 'Model' })).toBeDisabled();
});

test('a command waiting for terminal input names its shell; a privileged command says it runs unsandboxed', async ({ page }) => {
  await start(page, S.jobs);
  const input = page.locator('[data-request="req-term-1"]').first();
  await expect(input).toContainText('git rebase -i HEAD~3');
  await expect(input.locator('[data-shell="buildbox"]')).toHaveText('Type in terminal buildbox');

  await start(page, S.deploy);
  const privileged = page.locator('[data-request="req-priv-1"]').first();
  await expect(privileged).toContainText('sudo systemctl restart nginx');
  await expect(privileged).toContainText('unsandboxed on devbox');
  await privileged.getByRole('button', { name: 'Allow once' }).click();
  const [call] = await calls(page, 'request.respond');
  expect(call.params).toMatchObject({ id: S.deploy, request_id: 'req-priv-1', response: { kind: 'choice', option_id: 'allow-once' } });
});
