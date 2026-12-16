import { describe, expect, it } from 'vitest';
import { RpcError, describeError, stoppedAgent } from '../api/errors';
import type { Agent } from '../protocol';
import { agentProblem, defaultAgent, namesAgents } from './agents';

const agent = (name: string, state: Agent['state']): Agent => ({ name, state, config_changed: false, error: null });

describe('agents', () => {
  it('are named only when there are two or more', () => {
    const alpha = agent('agent-alpha', 'stopped');
    expect(namesAgents([alpha])).toBe(false);
    expect(agentProblem(alpha, false)).toBe('Agent stopped');
    expect(agentProblem(agent('agent-alpha', 'starting'), false)).toBe("Can't reach the agent");
    expect(namesAgents([alpha, agent('agent-beta', 'running')])).toBe(true);
    expect(agentProblem(alpha, true)).toBe('agent-alpha is stopped');
    expect(agentProblem(agent('agent-beta', 'running'), true)).toBeNull();
    expect(agentProblem(undefined, false)).toBe('No agent');
  });

  it('start new sessions on the first running one', () => {
    expect(defaultAgent([agent('agent-alpha', 'stopped'), agent('agent-beta', 'running')])?.name).toBe('agent-beta');
    expect(defaultAgent([agent('agent-alpha', 'stopped')])?.name).toBe('agent-alpha');
    expect(defaultAgent([])).toBeUndefined();
  });

  it('a call to a stopped agent names it, for a Start button', () => {
    const e = new RpcError(-32020, 'agent-beta is stopped', { kind: 'agent_stopped', agent: 'agent-beta' });
    expect(stoppedAgent(e)).toBe('agent-beta');
    expect(describeError(e)).toBe('agent-beta is stopped');
    expect(stoppedAgent(RpcError.timeout('session.prompt'))).toBeUndefined();
  });
});
