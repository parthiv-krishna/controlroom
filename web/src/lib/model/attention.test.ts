import { describe, expect, it } from 'vitest';
import { BUSY_ID, withBusySession } from '../api/fixture-busy';
import { loadFixture } from '../../test/fixture';
import type { Agent, SessionSummary } from '../protocol';
import { attentionItems, type AttentionSources } from './attention';

const f = withBusySession(loadFixture());
const busy = f.snapshot.sessions.find((s) => s.id === BUSY_ID)!;
const sources = (s: SessionSummary): AttentionSources => ({ s, requests: s.requests, notices: s.notices });
const keys = (src: AttentionSources) => attentionItems(src).map((i) => i.key);

describe('attentionItems', () => {
  it('lists everything the busy session needs, most urgent first (its paused auto-continue is the switch, not an item)', () => {
    expect(keys(sources(busy))).toEqual([
      'request:busy-approval',
      'request:busy-diff',
      'credential',
      'request:busy-question',
      'notice:busy-notice-1',
      'notice:busy-notice-2',
    ]);
  });

  it('ranks an error notice above questions, and questions above warnings', () => {
    const question = { ...busy.requests[0], id: 'q', blocking: false };
    const error = { ...busy.notices[1], item_id: 'e', level: 'error' as const };
    const s: SessionSummary = { ...busy, requests: [question], notices: [busy.notices[0], error], credential_problem: null };
    expect(keys(sources(s))).toEqual(['notice:e', 'request:q', 'notice:busy-notice-1']);
  });

  it('adds the session state when it needs a hand, and nothing for a quiet session', () => {
    const quiet: SessionSummary = { ...busy, requests: [], notices: [], credential_problem: null, state: 'idle' };
    expect(keys(sources(quiet))).toEqual([]);
    expect(keys(sources({ ...quiet, state: 'failed' }))).toEqual(['state']);
    expect(keys(sources({ ...quiet, state: 'closed' }))).toEqual(['state']);
  });

  it('leads with the agent only while the session waits on it, stopped or failed', () => {
    const alpha = f.snapshot.agents[0];
    const on = (s: SessionSummary, state: Agent['state']): AttentionSources => ({ ...sources(s), agent: { ...alpha, state } });
    expect(keys(on(busy, 'stopped'))[0]).toBe('agent');
    expect(keys(on(busy, 'failed'))[0]).toBe('agent');
    expect(keys(on(busy, 'running'))).not.toContain('agent');
    expect(keys(on(busy, 'starting'))).not.toContain('agent');
    const quiet: SessionSummary = { ...busy, requests: [], notices: [], credential_problem: null, state: 'idle', queue: { ...busy.queue, len: 0 } };
    expect(keys(on(quiet, 'stopped'))).toEqual([]);
    expect(keys(on({ ...quiet, queue: { ...quiet.queue, len: 2 } }, 'stopped'))).toEqual(['agent']);
    // A state that needs a hand leads with the agent too: Wake or Resume can't work while it is down.
    expect(keys(on({ ...quiet, state: 'dormant', resumable: true }, 'stopped'))).toEqual(['agent', 'state']);
    expect(keys(on({ ...quiet, state: 'interrupted' }, 'failed'))).toEqual(['agent', 'state']);
    expect(keys(on({ ...quiet, state: 'dormant', resumable: true }, 'starting'))).toEqual(['state']);
  });
});
