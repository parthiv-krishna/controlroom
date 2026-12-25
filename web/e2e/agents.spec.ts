import { expect, test, type Page } from '@playwright/test';
import { ALPHA, S, agent, calls, emitState, moveTo, start } from './helpers';

// Agents in the UI: with one agent nothing names it; with two or more the session list is grouped
// by agent (its state once, in its header), a stopped agent's sessions are dimmed, the Agent page
// shows the declaration and the egress log, zero agents is an empty state, the attention line names
// the agent only when a session waits on it, and a session's model choices are its agent's.
const VIEWPORTS = [
  { name: 'desktop', viewport: { width: 1440, height: 900 }, mobile: false },
  { name: 'phone', viewport: { width: 390, height: 844 }, mobile: true },
] as const;

const list = (page: Page) => page.getByRole('listbox', { name: 'Session list' });
const section = (page: Page, name: string) => page.locator(`[data-agent-section="${name}"]`);

/** Two agents: beta (on ChatGPT only) runs the svelte and flaky sessions. */
async function twoAgents(page: Page, beta: 'running' | 'stopped' = 'running') {
  await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-beta', beta, ['openai-codex']) }]);
  await moveTo(page, 'agent-beta', [S.svelte, S.flaky]);
}

async function openSettings(page: Page, tab: string) {
  await page.getByRole('button', { name: 'Settings' }).first().click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('tab', { name: tab }).click();
  return settings;
}

for (const v of VIEWPORTS) {
  test.describe(`agents on a ${v.name}`, () => {
    test.use({ viewport: v.viewport, hasTouch: v.mobile, isMobile: v.mobile });

    test('one agent: nothing names it', async ({ page }) => {
      await start(page, v.mobile ? undefined : S.blog);
      await expect(list(page).locator('[data-session]').first()).toBeVisible();
      await expect(page.locator('[data-agent-section]')).toHaveCount(0);
      await expect(page.locator('[data-agent-link]')).toHaveCount(0);
      await expect(page.locator('[data-cached]')).toHaveCount(0);
      await expect(page.getByText('agent-alpha')).toHaveCount(0);
      if (!v.mobile) await expect(page.locator('[data-pane="header"]').getByLabel('Agent agent-alpha')).toHaveCount(0);
      await page.getByRole('button', { name: 'New session', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'New session' });
      await expect(dialog.getByLabel('Agent', { exact: true })).toHaveCount(0);
      await page.keyboard.press('Escape');
      const settings = await openSettings(page, 'Models');
      await expect(settings.locator('[data-provider]').first()).toBeVisible();
      await expect(settings.locator('[data-used-by]')).toHaveCount(0);
    });

    test('two agents: the list is grouped by agent, each with its state and actions', async ({ page }) => {
      await start(page);
      await twoAgents(page);
      await expect(page.locator('[data-agent-section]')).toHaveCount(2);
      await expect(section(page, 'agent-beta').locator('[data-session]')).toHaveCount(2);
      await expect(section(page, 'agent-alpha').locator(`[data-session="${S.svelte}"]`)).toHaveCount(0);
      // Running agents show no state text; the header's popover has it, with the actions.
      await expect(page.locator('[data-agent-state]')).toHaveCount(0);
      await section(page, 'agent-beta').getByRole('button', { name: 'Agent agent-beta: Running' }).click();
      const pop = page.getByRole('dialog', { name: 'Agent agent-beta' });
      await expect(pop.locator('b')).toHaveText('Running');
      await pop.getByRole('button', { name: 'Restart agent-beta' }).click();
      await expect.poll(async () => (await calls(page, 'agent.restart')).map((c) => c.params)).toEqual([{ agent: 'agent-beta' }]);
      // A config change waits, and the header folds its sessions.
      await emitState(page, [{ kind: 'agent_changed', agent: { ...agent('agent-beta', 'running', ['openai-codex']), config_changed: true } }]);
      await section(page, 'agent-beta').getByRole('button', { name: 'Agent agent-beta: Running' }).click();
      await expect(page.getByRole('dialog', { name: 'Agent agent-beta' }).getByText('Update waiting', { exact: true })).toBeVisible();
      await page.getByRole('dialog', { name: 'Agent agent-beta' }).getByRole('button', { name: 'Open the page of agent-beta' }).click();
      await expect(page.locator('[data-agent-page="agent-beta"]')).toBeVisible();
      await expect(page).toHaveURL(/#\/a\/agent-beta$/);
      if (!v.mobile) {
        // New session from the Agent page starts on its agent.
        await page.getByRole('button', { name: 'New session', exact: true }).click();
        await expect(page.getByRole('dialog', { name: 'New session' }).getByLabel('Agent', { exact: true })).toContainText('agent-beta');
        await page.keyboard.press('Escape');
      }
      if (v.mobile) await page.getByRole('button', { name: '‹ Sessions' }).click();
      else await page.getByRole('button', { name: 'Close the agent page' }).click();
      await section(page, 'agent-beta').getByRole('button', { name: 'Hide the sessions of agent-beta' }).click();
      await expect(section(page, 'agent-beta').locator('[data-session]')).toHaveCount(0);
      // Settings › Models names the agents of each account.
      const settings = await openSettings(page, 'Models');
      await expect(settings.locator('[data-provider="openai-codex"] [data-used-by]')).toHaveText('Used by agent-alpha, agent-beta');
      await expect(settings.locator('[data-provider="anthropic"] [data-used-by]')).toHaveText('Used by agent-alpha');
      await expect(settings.locator('[data-provider="openai"] [data-used-by]')).toHaveText('No agent uses it');
      // Settings › Agents: a row's name says its state and a waiting update.
      await settings.getByRole('tab', { name: 'Agents' }).click();
      await expect(settings.getByRole('button', { name: 'Open the page of agent-alpha (Running)', exact: true })).toBeVisible();
      await expect(settings.getByRole('button', { name: 'Open the page of agent-beta (Running, Update waiting)', exact: true })).toBeVisible();
    });

    test("a cached session: nothing moves, and it offers only what works", async ({ page }) => {
      await start(page, v.mobile ? undefined : S.flaky);
      await twoAgents(page, 'stopped');
      const row = page.locator(`[data-session="${S.flaky}"]`);
      await expect(row.locator('.si-paused')).toHaveCount(1);
      await expect(row.locator('.orb')).toHaveCount(0);
      if (v.mobile) await row.click();
      const status = page.locator('[data-pane="header"] .status');
      const composer = page.locator('[data-pane="composer"]');
      const queue = page.getByLabel('Queue', { exact: true });
      const restart = async () => {
        await page.getByRole('button', { name: 'Session actions' }).click();
        const item = page.getByRole('menuitem', { name: 'Restart agent' });
        await expect(item).toBeVisible();
        return item;
      };
      // Busy when its agent stopped: paused, the agent's state as the tooltip.
      await expect(status).toHaveText('Paused');
      await expect(status).toHaveAttribute('title', 'Its sessions wait until it is started');
      await expect(page.locator('[data-attention] .lead')).toHaveText('agent-beta is stopped');
      await expect(queue.locator('.item')).toHaveCount(3);
      await expect(queue.getByText('sending')).toHaveCount(0);
      await expect(queue.locator('button', { hasText: 'Send now' })).toHaveCount(0);
      await expect(composer.getByRole('button', { name: /Stop/ })).toHaveCount(0);
      let item = await restart();
      await expect(item).toBeDisabled();
      await expect(item).toHaveAttribute('title', 'Start the agent first');
      await page.keyboard.press('Escape');
      // Its agent out of reach: the last state, still.
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-beta', 'starting', ['openai-codex']) }]);
      await expect(status).toHaveText('Working');
      await expect(status).toHaveAttribute('title', "Its sessions keep running; it can't take commands until it is back");
      await expect(status.locator('.orb.still')).toHaveCount(1);
      await expect(queue.getByText('sending')).toHaveCount(0);
      await expect(composer.getByRole('button', { name: /Stop/ })).toHaveCount(0);
      item = await restart();
      await expect(item).toBeDisabled();
      await expect(item).toHaveAttribute('title', 'Wait for the agent');
      await page.keyboard.press('Escape');
      // Running again: live.
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-beta', 'running', ['openai-codex']) }]);
      await expect(status.locator('.orb:not(.still)')).toHaveCount(1);
      await expect(queue.getByText('sending')).toHaveCount(1);
      await expect(queue.locator('button', { hasText: 'Send now' })).toHaveCount(2);
      await expect(composer.getByRole('button', { name: /Stop/ })).toBeVisible();
      await expect(await restart()).toBeEnabled();
    });

    test("a stopped agent: its sessions stay, dimmed, and its header says it once", async ({ page }) => {
      await start(page);
      await twoAgents(page, 'stopped');
      const beta = section(page, 'agent-beta');
      await expect(beta.locator('[data-session][data-cached]')).toHaveCount(2);
      await expect(section(page, 'agent-alpha').locator('[data-cached]')).toHaveCount(0);
      await expect(beta.locator('[data-agent-state]')).toHaveText('Stopped');
      await expect(list(page).getByText('Stopped', { exact: true })).toHaveCount(1);
      await expect(page.locator('[data-agent-link]')).toHaveCount(0);
      await beta.getByRole('button', { name: 'Agent agent-beta: Stopped' }).click();
      const pop = page.getByRole('dialog', { name: 'Agent agent-beta' });
      await expect(pop.getByRole('button', { name: 'Stop agent-beta' })).toHaveCount(0);
      await pop.getByRole('button', { name: 'Start agent-beta' }).click();
      await expect.poll(async () => (await calls(page, 'agent.start')).map((c) => c.params)).toEqual([{ agent: 'agent-beta' }]);
      // New session from beta's group starts on beta, and waits for it.
      if (!v.mobile) {
        await page.locator(`[data-session="${S.svelte}"]`).click();
        await page.getByRole('button', { name: 'New session', exact: true }).click();
        const dialog = page.getByRole('dialog', { name: 'New session' });
        await expect(dialog.getByLabel('Agent', { exact: true })).toContainText('agent-beta');
        await expect(dialog.getByRole('status')).toHaveText(/agent-beta is stopped/);
        await expect(dialog.getByRole('button', { name: '↵ Create' })).toBeDisabled();
      }
    });

    test('the Agent page: the declaration and the egress log, denied only', async ({ page }) => {
      await start(page);
      const settings = await openSettings(page, 'Agents');
      await settings.getByRole('button', { name: 'Open the page of agent-alpha' }).click();
      const agentPage = page.locator('[data-agent-page="agent-alpha"]');
      await expect(agentPage.getByRole('heading', { name: 'agent-alpha' })).toBeVisible();
      await expect(agentPage.locator('[data-memory]')).toHaveText(`${ALPHA.declaration.memory} MiB`);
      await expect(agentPage.locator('[data-vcpus]')).toHaveText(`${ALPHA.declaration.vcpus} vCPUs`);
      await expect(agentPage.locator('[data-accounts] .tag')).toHaveText(ALPHA.declaration.accounts);
      // An account it declares that isn't set up in Settings › Models says so, with the way there.
      await expect(agentPage.locator('[data-unset]')).toHaveCount(1);
      await expect(agentPage.locator('[data-unset="anthropic"]').getByRole('button', { name: 'anthropic is not set up: open Settings › Models' })).toHaveText('Not set up');
      await expect(agentPage.getByRole('table', { name: 'Routes' }).getByRole('row')).toHaveText(['forgeforge.internal', 'cachecache.internal']);
      await expect(agentPage.locator('[data-allow] .tag')).toHaveText(ALPHA.declaration.egress_allow);
      await expect(agentPage.getByRole('button', { name: '✓ healthy' })).toBeVisible();
      await expect(agentPage.getByText('Session settings', { exact: true })).toBeVisible();
      // A table on desktop; on a phone, two lines an entry, the decision and reason on the second.
      const log = agentPage.getByLabel('Egress log', { exact: true });
      await expect(log).toHaveRole(v.mobile ? 'list' : 'table');
      await expect(log.locator('[data-egress-entry]')).toHaveCount(6);
      await expect(log.locator('[data-egress-entry="denied"]')).toHaveCount(3);
      const refused = log.locator('[data-egress-entry]', { hasText: 'example.net' });
      await expect(refused).toContainText('not on the allowlist');
      await expect(refused.getByText('denied', { exact: true })).toBeVisible();
      await expect(refused.getByText('not on the allowlist', { exact: true })).toBeVisible();
      await expect(refused).not.toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
      await expect(log.locator('[data-egress-entry="allowed"]').first()).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
      expect((await calls(page, 'agent.egress_log')).map((c) => c.params)).toEqual([{ agent: 'agent-alpha', before: null, limit: 100, filter: 'all' }]);
      // Denied only asks for the refusals.
      await page.evaluate(() => {
        const f = window.__fixture!;
        const all = (f as unknown as { fixture: { responses: { 'agent.egress_log': { entries: { decision: string }[] } } } }).fixture.responses['agent.egress_log'];
        f.respond('agent.egress_log', (p) => (p.filter === 'denied' ? { entries: all.entries.filter((e) => e.decision === 'denied'), next_before: null } : all) as never);
      });
      await agentPage.getByLabel('Denied only').check();
      await expect(log.locator('[data-egress-entry]')).toHaveCount(3);
      await expect(log.locator('[data-egress-entry="allowed"]')).toHaveCount(0);
      await agentPage.getByRole('button', { name: 'Refresh the egress log' }).click();
      await expect.poll(async () => (await calls(page, 'agent.egress_log')).map((c) => (c.params as { filter: string }).filter)).toEqual(['all', 'denied', 'denied']);
      await expect(page).toHaveURL(/#\/a\/agent-alpha$/);
    });

    test('the egress log drops the reply of a page asked for before the filter changed', async ({ page }) => {
      await start(page);
      await page.evaluate(() => {
        const f = window.__fixture!;
        const all = (f as unknown as { fixture: { responses: { 'agent.egress_log': { entries: { decision: string; host: string }[] } } } }).fixture.responses['agent.egress_log'];
        const older = { entries: [{ ...all.entries[0], ts: 1, host: 'stale.example.com' }], next_before: 1 };
        let release = () => {};
        const gate = new Promise<void>((r) => (release = r));
        (window as unknown as { releaseOlder: () => void }).releaseOlder = release;
        f.respond('agent.egress_log', (p) =>
          (p.before !== null ? gate.then(() => older) : p.filter === 'denied' ? { entries: all.entries.filter((e) => e.decision === 'denied'), next_before: null } : { ...all, next_before: 2 }) as never,
        );
      });
      const settings = await openSettings(page, 'Agents');
      await settings.getByRole('button', { name: 'Open the page of agent-alpha' }).click();
      const agentPage = page.locator('[data-agent-page="agent-alpha"]');
      const log = agentPage.getByLabel('Egress log', { exact: true });
      await expect(log.locator('[data-egress-entry]')).toHaveCount(6);
      await agentPage.getByRole('button', { name: 'Older egress log entries' }).click();
      await expect.poll(async () => (await calls(page, 'agent.egress_log')).length).toBe(2);
      await agentPage.getByLabel('Denied only').check();
      await expect(log.locator('[data-egress-entry]')).toHaveCount(3);
      // The older page of all entries answers last: it is dropped.
      await page.evaluate(async () => {
        (window as unknown as { releaseOlder: () => void }).releaseOlder();
        await new Promise((r) => setTimeout(r, 0));
      });
      await expect(log.locator('[data-egress-entry]')).toHaveCount(3);
      await expect(log.getByText('stale.example.com')).toHaveCount(0);
      await expect(agentPage.getByRole('button', { name: 'Older egress log entries' })).toHaveCount(0);
    });

    test('zero agents: an empty state, and no new session', async ({ page }) => {
      await start(page);
      await emitState(page, [{ kind: 'agent_removed', name: 'agent-alpha' }]);
      const empty = list(page).locator('[data-no-agent]');
      await expect(empty).toContainText('No agents');
      await expect(empty).toContainText("Declare an agent in the server's NixOS configuration");
      await expect(page.getByRole('button', { name: 'New session', exact: true })).toBeDisabled();
      if (!v.mobile) {
        await page.locator('body').press('n');
        await expect(page.getByRole('dialog', { name: 'New session' })).toHaveCount(0);
      }
      const settings = await openSettings(page, 'Agents');
      await expect(settings.locator('[data-no-agent]')).toHaveText("Declare an agent in the server's NixOS configuration");
    });

    test('the attention line names a stopped agent only when the session waits on it', async ({ page }) => {
      const lead = page.locator('[data-attention] .lead');
      // Something queued while the agent is stopped: the agent leads, with Start.
      await start(page);
      await page.locator(`[data-session="${S.flaky}"]`).click();
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-alpha', 'stopped') }]);
      await expect(lead).toHaveText('Agent stopped');
      await page.locator('[data-attention]').getByRole('button', { name: 'Start agent-alpha' }).click();
      await expect.poll(async () => (await calls(page, 'agent.start')).map((c) => c.params)).toEqual([{ agent: 'agent-alpha' }]);
      // Failed: Restart, the reason as its tooltip.
      await emitState(page, [{ kind: 'agent_changed', agent: { ...agent('agent-alpha', 'failed'), error: "its VM's unit failed" } }]);
      await expect(lead).toHaveText('Agent failed');
      await expect(lead).toHaveAttribute('title', "its VM's unit failed");
      await expect(page.locator('[data-attention]').getByRole('button', { name: 'Restart agent-alpha' })).toBeVisible();
      // On desktop the line under the filters doesn't say it again.
      if (!v.mobile) await expect(page.locator('[data-agent-link]')).toHaveCount(0);
      // Asleep: the agent leads, with Start, not a Wake that can't work.
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-alpha', 'stopped') }]);
      if (v.mobile) await page.getByRole('button', { name: '‹ Sessions' }).click();
      await page.locator(`[data-session="${S.lint}"]`).click();
      await expect(lead).toHaveText('Agent stopped +1');
      await expect(page.locator('[data-attention] > .acts')).toHaveText('Start');
      // Nothing queued and no request open: no agent on the line.
      await start(page);
      await page.locator(`[data-session="${S.svelte}"]`).click();
      await expect(page.getByRole('button', { name: 'Model', exact: true })).toBeVisible();
      await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-alpha', 'stopped') }]);
      if (!v.mobile) await expect(page.locator(`[data-session="${S.svelte}"][data-cached]`)).toHaveCount(1);
      await expect(page.locator('[data-attention]')).toHaveCount(0);
      // The line under the filters says it then.
      if (!v.mobile) await expect(page.locator('[data-agent-link]')).toHaveText('Agent stopped Start');
    });

    test("a session's model choices are its agent's catalog", async ({ page }) => {
      await start(page, v.mobile ? undefined : S.svelte);
      await twoAgents(page);
      if (v.mobile) await page.locator(`[data-session="${S.svelte}"]`).click();
      const model = page.getByRole('button', { name: 'Model', exact: true });
      await model.click();
      // Beta may use ChatGPT only: its model, and the session's current one.
      await expect(page.getByRole('listbox', { name: 'Model' }).getByRole('option')).toHaveText(['Mock Sonnet', 'Mock Codex']);
      await page.getByRole('option', { name: 'Mock Codex' }).click();
      await expect.poll(async () => (await calls(page, 'session.set_option')).map((c) => c.params)).toEqual([
        expect.objectContaining({ id: S.svelte, option_id: 'model', value: 'openai-codex/mock-codex' }),
      ]);
      expect((await calls(page, 'models.list')).length).toBe(1);
    });
  });
}

test("a cached busy session doesn't move on the task board, in the task detail or in the notifications", async ({ page }) => {
  await start(page);
  await twoAgents(page, 'stopped');
  await moveTo(page, 'agent-beta', [S.auth]);
  await page.locator('body').press('t');
  const card = page.getByRole('region', { name: 'Tasks' }).locator('[data-task="01JAT000000000000000000001"]');
  const linked = card.getByRole('button', { name: 'auth token refresh race' });
  await expect(linked.locator('.si-paused')).toHaveCount(1);
  // Its sibling on the same task runs on alpha: unchanged.
  await expect(card.getByRole('button', { name: 'upgrade tokio to 1.47' }).locator('.si-attention')).toHaveCount(1);
  await card.getByText('Fix random logouts').click();
  const detail = page.getByLabel('Task details');
  await expect(detail.locator('.s', { hasText: 'auth token refresh race' }).locator('.si-paused')).toHaveCount(1);
  await page.locator('body').press(']');
  const panel = page.getByRole('complementary', { name: 'Notifications' });
  await expect(panel.locator('.ch', { hasText: 'auth token refresh race' }).first().locator('.si-paused')).toHaveCount(1);

  // Its agent starting: the last state, still.
  await emitState(page, [{ kind: 'agent_changed', agent: agent('agent-beta', 'starting', ['openai-codex']) }]);
  await expect(linked.locator('.si-attention')).toHaveCount(1);
  await moveTo(page, 'agent-beta', [S.flaky]);
  const flaky = page.getByRole('region', { name: 'Tasks' }).locator('[data-task="01JAT000000000000000000002"]').getByRole('button', { name: 'flaky e2e tests' });
  await expect(flaky.locator('.orb.still')).toHaveCount(1);
});
