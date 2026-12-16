import { describe, expect, it } from 'vitest';
import { loadFixture } from '../../test/fixture';
import type { UiSessionSummary } from '../protocol';
import { groupByAgent } from './grouping';

const f = loadFixture();
const alpha = f.snapshot.agents[0];
const beta = { ...alpha, name: 'agent-beta', state: 'stopped' as const };
/** The fixture's sessions, two of them on beta. */
const onBeta = new Set(f.snapshot.sessions.slice(0, 2).map((s) => s.id));
const sessions: UiSessionSummary[] = f.snapshot.sessions.map((s) => (onBeta.has(s.id) ? { ...s, agent: 'agent-beta' } : s));
const ids = (items: { id: string }[]) => items.map((s) => s.id);

describe('groupByAgent', () => {
  it("puts each agent's sessions in its own section, grouped inside", () => {
    const { sections } = groupByAgent([alpha, beta], f.snapshot.tasks, sessions, 'none', false);
    expect(sections.map((x) => x.key)).toEqual(['a:agent-alpha', 'a:agent-beta']);
    expect(sections[1].groups.map((g) => g.key)).toEqual(['a:agent-beta/all']);
    expect(new Set(ids(sections[1].groups[0].items))).toEqual(onBeta);
    expect(sections[0].groups[0].items.some((s) => onBeta.has(s.id))).toBe(false);
  });

  it('lists the unstarted tasks once, after the agents', () => {
    const { sections, unstarted } = groupByAgent([alpha, beta], f.snapshot.tasks, sessions, 'task', false);
    const empty = (g: { items: unknown[] }) => !g.items.length;
    expect(sections.flatMap((x) => x.groups).some(empty)).toBe(false);
    expect(unstarted.length).toBeGreaterThan(0);
    expect(unstarted.every(empty)).toBe(true);
    expect(groupByAgent([alpha, beta], f.snapshot.tasks, sessions, 'state', false).unstarted).toEqual([]);
  });

  it('keeps an agent without sessions, unless a filter is on', () => {
    const gamma = { ...alpha, name: 'agent-gamma' };
    expect(groupByAgent([alpha, beta, gamma], f.snapshot.tasks, sessions, 'state', false).sections.map((x) => x.agent.name)).toContain('agent-gamma');
    expect(groupByAgent([alpha, beta, gamma], f.snapshot.tasks, sessions, 'state', true).sections.map((x) => x.agent.name)).not.toContain('agent-gamma');
  });
});
