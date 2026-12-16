import { expect, test } from '@playwright/test';
import { S, calls, start } from './helpers';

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

test('todo panel and auto-continue', async ({ page }) => {
  await start(page, S.flake);
  // Folded below the transcript, as a one-line summary with the auto-continue switch beside it.
  const summary = page.getByRole('button', { name: 'Todo, 1 of 3 done' });
  await expect(summary).toHaveAttribute('aria-expanded', 'false');
  await expect(page.getByLabel('Todo', { exact: true })).toHaveCount(0);
  const auto = page.getByRole('switch', { name: 'Auto-continue' });
  await expect(auto).toBeChecked();
  await summary.click();
  const todo = page.getByLabel('Todo', { exact: true });
  await todo.getByLabel('Add todo').fill('Write the regression test');
  await todo.getByLabel('Add todo').press('Enter');
  await auto.click();
  await expect.poll(async () => (await calls(page, 'session.update')).at(-1)?.params).toMatchObject({ id: S.flake, auto_continue: false });
  const methods = (await calls(page)).map((c) => c.method);
  expect(methods).toEqual(expect.arrayContaining(['todo.add', 'session.update']));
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
  // A session's two blocking requests are one entry: the oldest and "+1".
  const deploy = panel.locator('.card.k-blocking').filter({ hasText: 'deploy scripts' });
  await expect(deploy).toHaveCount(1);
  await expect(deploy.locator('.tx')).toHaveText('Run ./deploy.sh --apply?');
  await expect(deploy.locator('.more')).toHaveText('+1');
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
  await expect(row.locator('.hist')).toContainText('the server was down');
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

test('agent options follow agent_live: editable after a failed turn, locked while asleep', async ({ page }) => {
  // Failed, but the agent is still attached and ready.
  await start(page, '01JAS000000000000000000007');
  const model = page.getByRole('banner').getByRole('button', { name: 'Model' });
  await expect(model).toBeEnabled();
  await model.click();
  await page.getByRole('listbox', { name: 'Model' }).getByRole('option', { name: 'Mock Haiku' }).click();
  await expect.poll(async () => (await calls(page, 'session.set_option')).at(-1)?.params).toMatchObject({
    id: '01JAS000000000000000000007', option_id: 'model', value: 'anthropic/mock-haiku',
  });
  // Asleep (no agent attached): locked.
  await start(page, '01JAS000000000000000000010');
  await expect(page.getByRole('banner').getByRole('button', { name: 'Model' })).toBeDisabled();
});
