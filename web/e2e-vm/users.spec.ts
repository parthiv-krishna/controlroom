import { expect, test, type Page } from '@playwright/test';
import { lastReply, newSession, openSession, openSessionId, signIn, step } from './helpers';

// Two users, each in a browser of their own, signed in through the mock OIDC provider: bob, an
// admin in the group `users`, and alice, a user in it. agent-alpha is the group's, agent-beta
// bob's alone. A session bob starts on agent-alpha shows in alice's list as it is made, and its
// reply reaches her; agent-beta and its sessions aren't in alice's feed at all, and a call about
// one of its sessions is refused as about a session that doesn't exist, never reaching agent-beta.
// Settings › Models is the admins': alice has no Models tab, and the server refuses her models.list.

/** A session's row in `page`'s list. */
const row = (page: Page, name: string) =>
  page.getByRole('listbox', { name: 'Session list' }).getByRole('option').filter({ has: page.locator('.nm').getByText(name, { exact: true }) });

/** Calls `method` on a UI connection of `page`'s own (its login): the whole JSON-RPC response. */
async function call(page: Page, method: string, params: object): Promise<{ result?: unknown; error?: { data: { kind: string } } }> {
  return page.evaluate(
    async ({ method, params }) => {
      const ws = new WebSocket(`${location.origin.replace(/^http/, 'ws')}/api/ws`);
      await new Promise((resolve, reject) => {
        ws.onopen = resolve;
        ws.onerror = reject;
      });
      const answers = new Map<number, (m: unknown) => void>();
      ws.onmessage = (e) => {
        const m = JSON.parse(e.data as string) as { id?: number };
        if (typeof m.id === 'number') answers.get(m.id)?.(m);
      };
      let next = 0;
      const request = (method: string, params: object) =>
        new Promise<unknown>((resolve) => {
          const id = ++next;
          answers.set(id, resolve);
          ws.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
        });
      await request('hello', { protocol_version: { major: 1, minor: 0 } });
      const answer = await request(method, params);
      ws.close();
      return answer as { result?: unknown; error?: { data: { kind: string } } };
    },
    { method, params },
  );
}

test("two users: a shared agent's session is both users', live; another user's agent is unknown; Models is the admins'", async ({ browser }) => {
  const bob = await signIn(browser, 'Desktop', 'bob');
  const alice = await signIn(browser, 'Tablet', 'alice');

  // Bob has both agents (a section each); alice one, which her list doesn't name.
  await expect(bob.page.locator('[data-agent-section]')).toHaveCount(2);
  await expect(alice.page.locator('[data-agent-section]')).toHaveCount(0);
  await expect(row(alice.page, 'on-alpha')).toBeVisible();
  await expect(row(alice.page, 'on-beta')).toHaveCount(0);
  await openSession(bob.page, 'on-beta');
  const beta = openSessionId(bob.page);

  // A session bob starts on agent-alpha is alice's too, from the moment it is made.
  await expect(row(alice.page, 'together')).toHaveCount(0);
  await newSession(bob.page, { name: 'together', prompt: 'Hello both', agent: 'agent-alpha' });
  await expect(row(alice.page, 'together')).toBeVisible();
  await expect(lastReply(bob.page)).toHaveText('Hello both.');
  await openSession(alice.page, 'together');
  await expect(lastReply(alice.page)).toHaveText('Hello both.');

  // Agent-beta's session, asked for directly, doesn't exist for alice, and her call never reaches
  // agent-beta (the test script counts its daemon's session.subscribe calls around it); it does
  // exist for bob.
  await step('refusing');
  const refused = await call(alice.page, 'session.subscribe', { id: beta, since_seq: 0, timeline: true });
  expect(refused.error?.data.kind).toBe('unknown_session');
  const unknown = await call(alice.page, 'session.subscribe', { id: '01JAS0000000000000000000ZZ', since_seq: 0, timeline: true });
  expect(unknown.error?.data.kind).toBe('unknown_session');
  await step('refused');
  expect((await call(bob.page, 'session.subscribe', { id: beta, since_seq: 0, timeline: true })).error).toBeUndefined();

  // Settings › Models: refused to alice by the server, and not in her Settings.
  expect((await call(alice.page, 'models.list', {})).error?.data.kind).toBe('forbidden');
  expect((await call(bob.page, 'models.list', {})).error).toBeUndefined();
  await alice.page.getByRole('button', { name: 'Settings' }).first().click();
  await expect(alice.page.getByRole('dialog', { name: 'Settings' }).getByRole('tab')).toHaveText(['Agents', 'Notifications', 'General']);
  await bob.page.getByRole('button', { name: 'Settings' }).first().click();
  await expect(bob.page.getByRole('dialog', { name: 'Settings' }).getByRole('tab')).toHaveText(['Models', 'Agents', 'Notifications', 'General']);

  await alice.context.close();
  await bob.context.close();
});
