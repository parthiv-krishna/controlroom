import { describe, expect, it } from 'vitest';
import { BUSY_ID, withBusySession } from '../api/fixture-busy';
import { loadFixture } from '../../test/fixture';
import type { AutoContinueInfo, FeedSession, Machine } from '../protocol';
import { attentionItems, blockedOn, type AttentionSources } from './attention';

const f = withBusySession(loadFixture());
const machines = new Map<string, Machine>(f.snapshot.machines.map((m) => [m.id, m]));
const busy = f.snapshot.sessions.find((s) => s.id === BUSY_ID)!;
const paused: AutoContinueInfo = f.details[BUSY_ID].auto_continue;
const sources = (s: FeedSession, autoContinue: AutoContinueInfo | null = null): AttentionSources => ({ s, requests: s.requests, notices: s.notices, machines, autoContinue });
const keys = (src: AttentionSources) => attentionItems(src).map((i) => i.key);

describe('blockedOn', () => {
  it('names an unavailable machine only while a tool call waits for it', () => {
    expect(blockedOn(busy, machines).map((m) => m.name)).toEqual(['gpubox']);
    expect(blockedOn({ ...busy, live_work: { ...busy.live_work, host_calls: 0 } }, machines)).toEqual([]);
  });
});

describe('attentionItems', () => {
  it('lists everything the busy session needs, most urgent first', () => {
    expect(keys(sources(busy, paused))).toEqual([
      'request:busy-approval',
      'request:busy-input',
      'request:busy-path',
      'credential',
      'machine:01JAM000000000000000000003',
      'notice:busy-notice-1',
      'notice:busy-notice-2',
      'auto_continue',
    ]);
  });

  it('ranks an error notice above questions, and questions above warnings', () => {
    const question = { ...busy.requests[0], id: 'q', blocking: false };
    const error = { ...busy.notices[1], item_id: 'e', level: 'error' as const };
    const s: FeedSession = { ...busy, requests: [question], notices: [busy.notices[0], error], credential_problem: null, live_work: { ...busy.live_work, host_calls: 0 } };
    expect(keys(sources(s))).toEqual(['notice:e', 'request:q', 'notice:busy-notice-1']);
  });

  it('adds the session state when it needs a hand, and nothing for a quiet session', () => {
    const quiet: FeedSession = { ...busy, requests: [], notices: [], credential_problem: null, live_work: { ...busy.live_work, host_calls: 0 }, state: 'idle' };
    expect(keys(sources(quiet, { ...paused, status: 'on' }))).toEqual([]);
    expect(keys(sources({ ...quiet, state: 'failed' }))).toEqual(['state']);
    expect(keys(sources({ ...quiet, state: 'closed' }, paused))).toEqual(['state']);
  });
});
