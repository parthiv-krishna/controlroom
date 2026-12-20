// The catalog behind the model pickers: a picker's effect calls `ensure` on every change of its
// session's summary, and a stopped agent leaves the catalog partial. It is asked again when the
// running agents change, after a reconnect, and after a growing wait while partial; never once
// per summary change. An admin's comes with Settings › Models' state (`models.list`), anyone else's
// is the models alone (`models.catalog`).
import { flushSync } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Agent, ModelsState } from '../protocol';
import type { Client } from '../state/client.svelte';
import { Catalog } from './catalog.svelte';

const agent = (name: string, state: Agent['state']): Agent => ({
  name,
  state,
  config_changed: false,
  error: null,
  declaration: { memory: 2048, vcpus: 2, accounts: [], routes: [], egress_allow: [], idle_stop_s: null, access: { users: [], groups: [] } },
});

function world(admin = true) {
  const feed = $state({ agentList: [agent('agent-alpha', 'running'), agent('agent-beta', 'stopped')] });
  const conn = $state({ online: true });
  const asked: string[] = [];
  const client = {
    get online() {
      return conn.online;
    },
    feed,
    hello: { user: { admin } },
    request: async (method: string): Promise<ModelsState> => {
      asked.push(method);
      const missing = feed.agentList.filter((a) => a.state !== 'running').map((a) => a.name);
      return { providers: [], models: [], models_error: missing.length ? `${missing.join(', ')} not running` : null, no_catalog: false, defaults: { provider: null, model: null, thinking: null } };
    },
  } as unknown as Client;
  const catalog = new Catalog(client);
  // A picker: its effect reruns on every change of the session's summary.
  const summary = $state({ rev: 0 });
  const stop = $effect.root(() => {
    $effect(() => {
      void summary.rev;
      catalog.ensure();
    });
  });
  /** Changes the summary `n` times, letting each request answer. */
  const churn = async (n: number) => {
    for (let i = 0; i < n; i++) {
      summary.rev++;
      flushSync();
      await Promise.resolve();
      await new Promise((r) => setTimeout(r, 0));
    }
  };
  return { feed, conn, asked, catalog, churn, stop };
}

describe('Catalog', () => {
  it("asks for an admin's with the accounts, anyone else's without", async () => {
    for (const [admin, method] of [[true, 'models.list'], [false, 'models.catalog']] as const) {
      const w = world(admin);
      flushSync();
      await w.churn(1);
      expect(w.asked).toEqual([method]);
      expect(w.catalog.providers).toEqual([]);
      w.stop();
    }
  });

  it('asks again only when the running agents change, not on every summary change', async () => {
    const w = world();
    flushSync();
    await w.churn(10);
    expect(w.asked).toEqual(['models.list']);
    expect(w.catalog.ready).toBe(true);
    // The stopped agent starts: its catalog may be there now.
    w.feed.agentList = [agent('agent-alpha', 'running'), agent('agent-beta', 'running')];
    flushSync();
    await w.churn(10);
    expect(w.asked).toHaveLength(2);
    // Complete: never asked again, whatever changes.
    w.feed.agentList = [agent('agent-alpha', 'running'), agent('agent-beta', 'stopped')];
    flushSync();
    await w.churn(5);
    expect(w.asked).toHaveLength(2);
    w.stop();
  });

  it('asks again after a reconnect while partial', async () => {
    const w = world();
    flushSync();
    await w.churn(3);
    expect(w.asked).toHaveLength(1);
    w.conn.online = false;
    flushSync();
    w.conn.online = true;
    flushSync();
    await w.churn(3);
    expect(w.asked).toHaveLength(2);
    w.stop();
  });
});

describe('Catalog retries', () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  /** Lets the timers run for `ms`, answering requests and rerunning effects. */
  const wait = async (ms: number) => {
    await vi.advanceTimersByTimeAsync(ms);
    flushSync();
    await vi.advanceTimersByTimeAsync(0);
  };

  it('asks again while partial: after 1 s, then twice as long each time, up to 30 s', async () => {
    const w = world();
    flushSync();
    await wait(0);
    expect(w.asked).toHaveLength(1);
    const waits = [1000, 2000, 4000, 8000, 16000, 30000, 30000];
    for (const [i, ms] of waits.entries()) {
      await wait(ms - 1);
      expect(w.asked, `before retry ${i + 1}`).toHaveLength(i + 1);
      await wait(1);
      expect(w.asked, `retry ${i + 1}`).toHaveLength(i + 2);
    }
    w.stop();
  });

  it('starts the waits over when the running agents change, and stops once complete', async () => {
    const w = world();
    flushSync();
    await wait(0);
    await wait(1000);
    await wait(2000);
    expect(w.asked).toHaveLength(3);
    // Another agent runs (beta still doesn't): asked at once, then again after 1 s.
    w.feed.agentList = [agent('agent-alpha', 'running'), agent('agent-beta', 'stopped'), agent('agent-gamma', 'running')];
    flushSync();
    await wait(0);
    expect(w.asked).toHaveLength(4);
    await wait(1000);
    expect(w.asked).toHaveLength(5);
    // Complete: no more retries.
    w.feed.agentList = [agent('agent-alpha', 'running'), agent('agent-beta', 'running')];
    flushSync();
    await wait(0);
    expect(w.asked).toHaveLength(6);
    await wait(120_000);
    expect(w.asked).toHaveLength(6);
    w.stop();
  });

  it('waits while offline', async () => {
    const w = world();
    flushSync();
    await wait(0);
    w.conn.online = false;
    flushSync();
    await wait(120_000);
    expect(w.asked).toHaveLength(1);
    w.conn.online = true;
    flushSync();
    await wait(0);
    expect(w.asked).toHaveLength(2);
    await wait(1000);
    expect(w.asked).toHaveLength(3);
    w.stop();
  });
});
