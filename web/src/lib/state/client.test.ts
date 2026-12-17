import { describe, expect, it } from 'vitest';
import { ConnectionError } from '../api/errors';
import { Listeners, NotificationHub, type AuthState, type CallOptions, type ConnState, type Params, type Result, type Transport } from '../api/transport';
import { WAKE_MS, timeoutFor } from '../api/timeouts';
import type { StateSubscribeResult, UiMethod, UiNotificationName, UiNotifications } from '../protocol';
import { loadFixture } from '../../test/fixture';
import { Client } from './client.svelte';

/** A scriptable transport: records calls and answers from `answers`. */
class FakeTransport implements Transport {
  state: ConnState = 'connecting';
  auth: AuthState = { status: 'ok' };
  readonly calls: { method: UiMethod; params: unknown; options?: CallOptions }[] = [];
  readonly hub = new NotificationHub();
  readonly states = new Listeners<ConnState>();
  subscribeResult: () => StateSubscribeResult = () => {
    throw new Error('unset');
  };
  /** Fails the next calls (of any method) with this error. */
  failWith: Error | null = null;

  request<M extends UiMethod>(method: M, params: Params<M>, options?: CallOptions): Promise<Result<M>> {
    this.calls.push({ method, params, options });
    if (this.failWith) return Promise.reject(this.failWith);
    if (this.state !== 'open') return Promise.reject(new Error('offline'));
    const f = loadFixture();
    const answers: Partial<Record<UiMethod, () => unknown>> = {
      hello: () => f.hello,
      'devices.register': () => f.snapshot.devices[0],
      'state.subscribe': () => this.subscribeResult(),
      unsubscribe: () => ({}),
    };
    return Promise.resolve(answers[method]?.() as Result<M>);
  }
  subscribe<N extends UiNotificationName>(name: N, handler: (p: UiNotifications[N]) => void) {
    return this.hub.subscribe(name, handler);
  }
  onState(h: (s: ConnState) => void) {
    return this.states.add(h);
  }
  onAuth() {
    return () => {};
  }
  set(state: ConnState) {
    this.state = state;
    this.states.emit(state);
  }
  async logout() {}
  openTerminal(): never {
    throw new Error('no terminals here');
  }
  close() {}
}

const settle = () => new Promise((r) => setTimeout(r, 0));
const device = { id: 'dev-1', label: 'Firefox on Linux', named: false };

describe('Client sync', () => {
  it('says hello, registers the device and loads the snapshot on open', async () => {
    const f = loadFixture();
    const t = new FakeTransport();
    t.subscribeResult = () => ({ subscription_id: 'sub-1', cursor: f.cursor, snapshot: f.snapshot });
    const client = new Client(t, device);
    t.set('open');
    await settle();
    expect(t.calls.map((c) => c.method)).toEqual(['hello', 'devices.register', 'state.subscribe']);
    expect(t.calls[0].params).toMatchObject({ protocol_version: { major: 1 }, device_id: 'dev-1' });
    expect(client.everConnected).toBe(true);
    expect(client.online).toBe(true);
    expect(client.feed.sessions.size).toBe(f.snapshot.sessions.length);
    expect(client.feed.taskList.map((x) => x.id)).toEqual(f.snapshot.tasks.map((x) => x.id));
  });

  it('resubscribes from the last cursor after a reconnect and drops stale subscriptions', async () => {
    const f = loadFixture();
    const t = new FakeTransport();
    let n = 0;
    t.subscribeResult = () => (++n === 1 ? { subscription_id: 'sub-1', cursor: f.cursor, snapshot: f.snapshot } : { subscription_id: 'sub-2', cursor: f.cursor, snapshot: null });
    const client = new Client(t, device);
    t.set('open');
    await settle();
    t.set('closed');
    expect(client.online).toBe(false);
    expect(client.offlineSince).not.toBeNull();
    t.set('open');
    await settle();
    const subscribes = t.calls.filter((c) => c.method === 'state.subscribe');
    expect(subscribes[1].params).toEqual({ since: f.cursor });
    expect(client.feed.sessions.size).toBe(f.snapshot.sessions.length);
    // events of the old subscription are ignored; the new one applies
    const task = f.snapshot.tasks[0];
    t.hub.emit('state.events', { subscription_id: 'sub-1', changes: [{ rev: f.cursor.rev + 1, kind: 'task_removed', task_id: task.id }] });
    expect(client.feed.tasks.has(task.id)).toBe(true);
    t.hub.emit('state.events', { subscription_id: 'sub-2', changes: [{ rev: f.cursor.rev + 1, kind: 'task_removed', task_id: task.id }] });
    expect(client.feed.tasks.has(task.id)).toBe(false);
  });

  it('resubscribes when the feed skips a revision', async () => {
    const f = loadFixture();
    const t = new FakeTransport();
    t.subscribeResult = () => ({ subscription_id: 'sub-1', cursor: f.cursor, snapshot: f.snapshot });
    new Client(t, device);
    t.set('open');
    await settle();
    t.hub.emit('state.events', { subscription_id: 'sub-1', changes: [{ rev: f.cursor.rev + 5, kind: 'unknown' }] });
    await settle();
    expect(t.calls.filter((c) => c.method === 'state.subscribe')).toHaveLength(2);
  });

  it('reports failed calls once and resolves them to undefined', async () => {
    const t = new FakeTransport();
    const client = new Client(t, device);
    const errors: string[] = [];
    client.onError = (m) => errors.push(m);
    await expect(client.call('agents.list', { agent: 'agent-alpha' })).resolves.toBeUndefined();
    expect(errors).toEqual(['offline']);
  });

  it('leaves the lost connection to the offline indicator: reads, sign-outs and reports are silent', async () => {
    const t = new FakeTransport();
    const client = new Client(t, device);
    const errors: string[] = [];
    client.onError = (m) => errors.push(m);
    t.failWith = new ConnectionError('offline');
    await client.call('models.list', {});
    client.fire('client.focus', { device_id: 'dev-1', session_id: null, visible: true });
    t.failWith = new ConnectionError('closed');
    await client.call('tasks.delete', { task_id: 't1' });
    await settle();
    expect(errors).toEqual([]);
    // A user's action that may not have gone through is reported, once per call.
    t.failWith = new ConnectionError('lost');
    await client.call('tasks.delete', { task_id: 't1' });
    expect(errors).toEqual(['Connection lost; it may not have gone through']);
  });

  it('a sync cut off by a drop stays silent and the next connection syncs again', async () => {
    const f = loadFixture();
    const t = new FakeTransport();
    const errors: string[] = [];
    let n = 0;
    t.subscribeResult = () => {
      if (++n === 1) throw new ConnectionError('lost');
      return { subscription_id: 'sub-2', cursor: f.cursor, snapshot: f.snapshot };
    };
    const client = new Client(t, device);
    client.onError = (m) => errors.push(m);
    t.set('open');
    await settle();
    expect(client.everConnected).toBe(false);
    t.set('closed');
    t.set('open');
    await settle();
    expect(client.everConnected).toBe(true);
    expect(errors).toEqual([]);
  });

  it('resumes the session feeds after a reconnect only once the page is shown', async () => {
    const f = loadFixture();
    const t = new FakeTransport();
    t.subscribeResult = () => ({ subscription_id: 'sub-1', cursor: f.cursor, snapshot: f.snapshot });
    const client = new Client(t, device);
    t.set('open');
    await settle();
    client.sessions.acquire(f.snapshot.sessions[0].id, true);
    const subscribes = () => t.calls.filter((c) => c.method === 'session.subscribe').length;
    expect(subscribes()).toBe(1);
    const shown = (state: DocumentVisibilityState) => {
      Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state });
      document.dispatchEvent(new Event('visibilitychange'));
    };
    try {
      shown('hidden');
      t.set('closed');
      t.set('open');
      await settle();
      expect(t.calls.filter((c) => c.method === 'state.subscribe')).toHaveLength(2);
      expect(subscribes()).toBe(1);
      shown('visible');
      expect(subscribes()).toBe(2);
    } finally {
      delete (document as { visibilityState?: unknown }).visibilityState;
    }
  });

  it('stays in one offline state across failed reconnect attempts', async () => {
    const f = loadFixture();
    const t = new FakeTransport();
    t.subscribeResult = () => ({ subscription_id: 'sub-1', cursor: f.cursor, snapshot: f.snapshot });
    const client = new Client(t, device);
    const errors: string[] = [];
    client.onError = (m) => errors.push(m);
    t.set('open');
    await settle();
    t.set('closed');
    const since = client.offlineSince;
    expect(since).not.toBeNull();
    for (let i = 0; i < 3; i++) {
      t.set('connecting');
      t.set('closed');
    }
    expect(client.offlineSince).toBe(since);
    expect(client.online).toBe(false);
    t.set('open');
    await settle();
    expect(client.offlineSince).toBeNull();
    expect(errors).toEqual([]);
  });
});

describe('Client calls to a sleeping agent', () => {
  it('wait a minute longer, while it sleeps or wakes', async () => {
    const f = loadFixture();
    const t = new FakeTransport();
    t.subscribeResult = () => ({ subscription_id: 'sub-1', cursor: f.cursor, snapshot: f.snapshot });
    const client = new Client(t, device);
    t.set('open');
    await settle();
    const alpha = f.snapshot.agents[0];
    const s = f.snapshot.sessions.find((x) => x.agent === alpha.name)!;
    const timeout = (method: UiMethod) => t.calls.filter((c) => c.method === method).at(-1)?.options?.timeoutMs;
    client.fire('session.mark_read', { op_id: 'o1', id: s.id, seq: 1 });
    expect(timeout('session.mark_read')).toBeUndefined();
    for (const state of ['sleeping', 'waking'] as const) {
      client.feed.agents.set(alpha.name, { ...alpha, state });
      void client.call('session.prompt', { op_id: `p-${state}`, id: s.id, content: [], origin: { kind: 'user', device: null }, if_busy: 'queue' });
      expect(timeout('session.prompt')).toBe(timeoutFor('session.prompt') + WAKE_MS);
      void client.request('terminal.open', { agent: alpha.name, cwd: null });
      expect(timeout('terminal.open')).toBe(timeoutFor('terminal.open') + WAKE_MS);
    }
    // A timeout of its own stands.
    client.fire('session.mark_read', { op_id: 'o2', id: s.id, seq: 1 }, { timeoutMs: 5 });
    expect(timeout('session.mark_read')).toBe(5);
  });
});
