import { describe, expect, it } from 'vitest';
import { loadFixture } from '../../test/fixture';
import type { SessionEventsParams, TimelineOp } from '../protocol';
import { Timeline } from '../state/timeline.svelte';
import { FixtureTransport, type Fixture } from './fixture';
import { FRESH_ID, freshDeployment } from './fixture-fresh';

const open = async (t: FixtureTransport) => {
  await Promise.resolve();
  expect(t.state).toBe('open');
};

describe('FixtureTransport', () => {
  it('serves the snapshot and session details', async () => {
    const fixture = loadFixture();
    const t = new FixtureTransport(fixture, { autoplay: false });
    await open(t);
    const r = await t.request('state.subscribe', { since: null });
    expect(r.snapshot?.sessions).toHaveLength(fixture.snapshot.sessions.length);
    const id = Object.keys(fixture.details)[0];
    const sub = await t.request('session.subscribe', { id, since_seq: 0 });
    expect(sub.detail).toEqual(fixture.details[id]);
  });

  it('records mutations and answers acks or canned results', async () => {
    const t = new FixtureTransport(loadFixture(), { autoplay: false });
    await open(t);
    await expect(t.request('session.cancel', { op_id: 'o', id: 's' })).resolves.toEqual({});
    await expect(t.request('session.prompt', { op_id: 'o', id: 's', content: [], origin: { kind: 'user', device: null }, if_busy: 'queue' })).resolves.toEqual({ outcome: 'sent' });
    expect(t.calls.map((c) => c.method)).toEqual(['session.cancel', 'session.prompt']);
  });

  it('fails methods it has no result for', async () => {
    const fixture = loadFixture();
    delete fixture.responses['models.accounts'];
    const t = new FixtureTransport(fixture, { autoplay: false });
    await open(t);
    await expect(t.request('models.accounts', {})).rejects.toMatchObject({ data: { kind: 'unsupported' } });
  });

  it("answers a call with a test's queued result or error, in order", async () => {
    const t = new FixtureTransport(loadFixture(), { autoplay: false });
    await open(t);
    const busy = { kind: 'busy' } as const;
    t.fail('session.update', 'busy', busy);
    await expect(t.request('session.update', { op_id: 'o', id: 's', name: 'x' })).rejects.toMatchObject({ data: busy });
    await expect(t.request('session.update', { op_id: 'o2', id: 's', name: 'x' })).resolves.toEqual({});
  });

  it("holds a test's held method until its result is queued", async () => {
    const t = new FixtureTransport(loadFixture(), { autoplay: false });
    await open(t);
    t.hold('session.update');
    let done = false;
    const call = t.request('session.update', { op_id: 'o', id: 's', name: 'x' }).then((r) => ((done = true), r));
    await new Promise((r) => setTimeout(r, 0));
    expect(done).toBe(false);
    t.reply('session.update', {});
    await expect(call).resolves.toEqual({});
  });

  it("answers every later call with a test's standing answer, after its queued results", async () => {
    const t = new FixtureTransport(loadFixture(), { autoplay: false });
    await open(t);
    const queued = { device_id: 'd', label: 'queued', created_at: 1, last_seen: 1, push: false };
    t.reply('devices.rename', queued);
    t.respond('devices.rename', ({ device_id, label }) => ({ device_id, label, created_at: 1, last_seen: 1, push: false }));
    await expect(t.request('devices.rename', { device_id: 'd', label: 'a' })).resolves.toEqual(queued);
    for (const label of ['a', 'b']) {
      await expect(t.request('devices.rename', { device_id: 'd', label })).resolves.toMatchObject({ device_id: 'd', label });
    }
  });

  it('plays scripted events with the subscription ids it handed out', async () => {
    const fixture = loadFixture();
    const t = new FixtureTransport(fixture, { autoplay: false });
    await open(t);
    const seen: string[] = [];
    t.subscribe('state.events', (p) => seen.push(p.subscription_id));
    const { subscription_id } = await t.request('state.subscribe', { since: null });
    expect(t.step()).toBe(true);
    expect(seen).toEqual([subscription_id]);
  });

  it("sends a test's timeline ops on a subscribed session's feed only", async () => {
    const fixture = loadFixture();
    const t = new FixtureTransport(fixture, { autoplay: false });
    await open(t);
    const events: SessionEventsParams[] = [];
    t.subscribe('session.events', (p) => events.push(p));
    const end: TimelineOp = { op: 'end', id: 'x', seq_from: 1, seq_to: 1 };
    t.emitSession('nobody', [end]);
    const id = Object.keys(fixture.details)[0];
    const sub = await t.request('session.subscribe', { id, since_seq: 0 });
    await new Promise((r) => setTimeout(r, 0));
    events.length = 0;
    t.emitSession(id, [end]);
    expect(events).toEqual([{ subscription_id: sub.subscription_id, id, head_seq: sub.head_seq, ops: [end] }]);
  });

  it('numbers the state changes a test sends after the last revision', async () => {
    const fixture = loadFixture();
    const t = new FixtureTransport(fixture, { autoplay: false });
    await open(t);
    const revs: number[] = [];
    t.subscribe('state.events', (p) => revs.push(...p.changes.map((c) => c.rev)));
    await t.request('state.subscribe', { since: null });
    t.step();
    t.emitState([{ kind: 'task_removed', task_id: fixture.snapshot.tasks[0].id }]);
    const first = (fixture.script[0].params as { changes: { rev: number }[] }).changes[0].rev;
    expect(revs).toEqual([first, first + 1]);
  });

  it('replays a recorded timeline: backlog after the result, then live steps, raw only on request', async () => {
    const fixture = loadFixture();
    const id = Object.keys(fixture.timelines!).find((k) => fixture.timelines![k].live.length)!;
    const recorded = fixture.timelines![id];
    const t = new FixtureTransport(fixture, { autoplay: false });
    await open(t);
    const events: SessionEventsParams[] = [];
    t.subscribe('session.events', (p) => events.push(p));
    const sub = await t.request('session.subscribe', { id, since_seq: 0 });
    expect(sub.head_seq).toBe(recorded.head_seq);
    expect(events).toHaveLength(0);
    await new Promise((r) => setTimeout(r, 0));
    expect(events[0]).toMatchObject({ subscription_id: sub.subscription_id, head_seq: recorded.head_seq, raw: [] });
    expect(events[0].ops).toHaveLength(recorded.items.length);
    expect(t.advance(id, 2)).toBe(2);
    expect(events.slice(1).map((e) => e.head_seq)).toEqual(recorded.live.slice(0, 2).map((s) => s.head_seq));
    // A resubscribe from the head gets nothing twice; one with raw_since gets the raw frames.
    events.length = 0;
    const again = await t.request('session.subscribe', { id, since_seq: recorded.live[1].head_seq, raw_since: 0 });
    await new Promise((r) => setTimeout(r, 0));
    expect(events[0].ops).toEqual([]);
    expect(events[0].raw?.length).toBeGreaterThan(0);
    t.advance(id);
    expect(events.at(-1)).toMatchObject({ subscription_id: again.subscription_id, raw: recorded.live[2].raw });
  });

  it('stays offline when asked', async () => {
    const t = new FixtureTransport(loadFixture(), { offline: true });
    await Promise.resolve();
    expect(t.state).toBe('closed');
    await expect(t.request('hello', { protocol_version: { major: 1, minor: 0 } })).rejects.toMatchObject({ reason: 'offline' });
  });
});

describe('the development fixture', () => {
  const f = loadFixture();
  const sessions = new Set(f.snapshot.sessions.map((s) => s.id));

  it('references only known sessions', () => {
    for (const key of Object.keys(f.details)) expect(sessions).toContain(key);
    for (const key of Object.keys(f.timelines ?? {})) expect(sessions).toContain(key);
    for (const x of f.snapshot.schedules) expect(sessions).toContain(x.session_id);
  });

  it('continues the feed from the cursor', () => {
    const revs = f.script.flatMap((s) => (s.notification === 'state.events' ? s.params.changes.map((c) => c.rev) : []));
    revs.forEach((rev, i) => expect(rev).toBe(f.cursor.rev + i + 1));
  });

  it('has consistent recorded timelines', () => expectConsistentTimelines(f, sessions));

  it('keeps the recordings sanitized', () => {
    const text = JSON.stringify(f.timelines);
    for (const [url] of text.matchAll(/[a-z]+:\/\/[^\s"\\]+/g)) expect(url).toMatch(/^https?:\/\/(127\.0\.0\.1|[a-z.]*example\.com)[:/]/);
    for (const [home] of text.matchAll(/\/home\/[a-z]+/g)) expect(home).toBe('/home/alice');
  });
});

describe('the fresh deployment', () => {
  const f = freshDeployment(loadFixture());

  it('has one sleeping agent and nothing else', () => {
    expect(f.snapshot.agents.map((a) => [a.name, a.state])).toEqual([['agent-alpha', 'sleeping']]);
    expect([f.snapshot.sessions, f.snapshot.tasks, f.snapshot.schedules, f.snapshot.devices, f.script]).toEqual([[], [], [], [], []]);
    expect(f.hello.user.admin).toBe(true);
  });

  it("creates the first session on its agent, with that session's timeline", () => {
    const created = f.responses['session.create']!.session;
    expect(created).toMatchObject({ id: FRESH_ID, agent: 'agent-alpha', state: 'starting' });
    expect(Object.keys(f.timelines ?? {})).toEqual([FRESH_ID]);
    expectConsistentTimelines(f, new Set([FRESH_ID]));
  });
});

/** Each timeline is of a known session, and its live steps apply in order to what exists by then. */
function expectConsistentTimelines(f: Fixture, sessions: Set<string>): void {
  for (const [key, t] of Object.entries(f.timelines ?? {})) {
    expect(sessions).toContain(key);
    const ids = t.items.map((it) => it.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const it of t.items) expect(it.seq_to).toBeLessThanOrEqual(t.head_seq);
    // Live steps move forward, and every append or end targets an item that exists by then.
    const store = new Timeline();
    store.apply(t.items.map((item) => ({ op: 'upsert' as const, item })), 0);
    let head = t.head_seq;
    for (const step of t.live) {
      expect(step.head_seq).toBeGreaterThan(head);
      for (const op of step.ops) {
        if (op.op === 'append_text' || op.op === 'end') expect(store.get(op.id), `${key} ${op.id}`).toBeDefined();
        if (op.op !== 'unknown') expect(op.op === 'upsert' ? op.item.seq_to : op.seq_to).toBeLessThanOrEqual(step.head_seq);
      }
      store.apply(step.ops, head);
      head = step.head_seq;
    }
    const raw = [...t.raw, ...t.live.flatMap((s) => s.raw)].map((r) => r.seq);
    expect(raw).toEqual([...raw].sort((a, b) => a - b));
    expect(new Set(raw).size).toBe(raw.length);
  }
}
