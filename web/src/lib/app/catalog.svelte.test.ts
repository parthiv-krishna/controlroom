// The catalog behind the model pickers: a picker's effect calls `ensure` on every change of its
// session's summary, and a stopped agent leaves the catalog partial. It is asked again only when
// the running agents change (or after a reconnect), never once per summary change.
import { flushSync } from 'svelte';
import { describe, expect, it } from 'vitest';
import type { Agent, ModelsState } from '../protocol';
import type { Client } from '../state/client.svelte';
import { Catalog } from './catalog.svelte';

const agent = (name: string, state: Agent['state']): Agent => ({
  name,
  state,
  config_changed: false,
  error: null,
  declaration: { memory: 2048, vcpus: 2, accounts: [], routes: [], egress_allow: [] },
});

function world() {
  const feed = $state({ agentList: [agent('agent-alpha', 'running'), agent('agent-beta', 'stopped')] });
  const conn = $state({ online: true });
  const asked: string[] = [];
  const client = {
    get online() {
      return conn.online;
    },
    feed,
    request: async (method: string): Promise<ModelsState> => {
      asked.push(method);
      const missing = feed.agentList.filter((a) => a.state !== 'running').map((a) => a.name);
      return { providers: [], models: [], models_error: missing.length ? `${missing.join(', ')} not running` : null, defaults: { provider: null, model: null, thinking: null } };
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
