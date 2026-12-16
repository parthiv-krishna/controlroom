import { describe, expect, it } from 'vitest';
import type { StateChange } from '../protocol';
import { loadFixture } from '../../test/fixture';
import { StateFeed } from './feed.svelte';

const fixture = loadFixture();
const task = fixture.snapshot.tasks[0];

describe('StateFeed', () => {
  it('replaces everything with a snapshot', () => {
    const feed = new StateFeed();
    feed.reset(fixture.snapshot, fixture.cursor);
    expect(feed.loaded).toBe(true);
    expect(feed.sessions.size).toBe(fixture.snapshot.sessions.length);
    feed.reset({ ...fixture.snapshot, sessions: fixture.snapshot.sessions.slice(0, 2) }, { epoch: 'E2', rev: 1 });
    expect(feed.sessions.size).toBe(2);
    expect(feed.cursor).toEqual({ epoch: 'E2', rev: 1 });
  });

  it('applies changes in rev order, skipping overlap and reporting gaps', () => {
    const feed = new StateFeed();
    feed.reset(fixture.snapshot, { epoch: 'E', rev: 10 });
    const renamed = { ...task, title: 'Renamed' };
    const changes: StateChange[] = [
      { rev: 9, kind: 'task_removed', task_id: task.id }, // already applied
      { rev: 11, kind: 'task_upserted', task: renamed },
    ];
    expect(feed.apply(changes)).toBe('applied');
    expect(feed.tasks.get(task.id)?.title).toBe('Renamed');
    expect(feed.cursor?.rev).toBe(11);
    expect(feed.apply([{ rev: 13, kind: 'task_removed', task_id: task.id }])).toBe('gap');
    expect(feed.tasks.has(task.id)).toBe(true);
    expect(feed.cursor?.rev).toBe(11);
  });

  it('removes sessions by id and ignores unknown change kinds', () => {
    const feed = new StateFeed();
    feed.reset(fixture.snapshot, { epoch: 'E', rev: 1 });
    const s = fixture.snapshot.sessions[0];
    feed.apply([
      { rev: 2, kind: 'session_removed', session_id: s.id },
      { rev: 3, kind: 'unknown' },
    ]);
    expect(feed.sessions.has(s.id)).toBe(false);
    expect(feed.cursor?.rev).toBe(3);
  });

  it('follows the agents', () => {
    const feed = new StateFeed();
    feed.reset(fixture.snapshot, { epoch: 'E', rev: 1 });
    expect(feed.agentList).toEqual([{ name: 'agent-alpha', state: 'running', config_changed: false, error: null }]);
    const beta = { name: 'agent-beta', state: 'stopped', config_changed: false, error: null } as const;
    feed.apply([
      { rev: 2, kind: 'agent_changed', agent: { name: 'agent-alpha', state: 'starting', config_changed: true, error: null } },
      { rev: 3, kind: 'agent_changed', agent: beta },
    ]);
    expect(feed.agentList.map((a) => [a.name, a.state, a.config_changed])).toEqual([
      ['agent-alpha', 'starting', true],
      ['agent-beta', 'stopped', false],
    ]);
    feed.apply([{ rev: 4, kind: 'agent_removed', name: 'agent-alpha' }]);
    expect(feed.agentList).toEqual([beta]);
  });

  it('needs a cursor before applying events', () => {
    expect(new StateFeed().apply([])).toBe('gap');
  });
});
