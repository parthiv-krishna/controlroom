import { describe, expect, it } from 'vitest';
import { RpcError, describeError, stoppedAgent } from '../api/errors';
import { loadFixture } from '../../test/fixture';
import type { Agent, ModelChoice, ModelProvider, SessionSummary } from '../protocol';
import { agentActions, agentDetail, asleepNote, agentModels, agentProblem, agentsUsing, blockedOn, defaultAgent, dimmed, idleStopLabel, isCached, namesAgents, sharedWith, unsetAccounts } from './agents';
import { displayStatus, statusKind, statusLabel } from './status';

const agent = (name: string, state: Agent['state'], accounts: string[] = []): Agent => ({
  name,
  state,
  config_changed: false,
  error: null,
  declaration: { memory: 2048, vcpus: 2, accounts, routes: [], egress_allow: [], idle_stop_s: null, access: { users: [], groups: [] } },
});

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

  it("say beside an agent's name where a session starts that it sleeps until then, or wakes for it", () => {
    expect(asleepNote(agent('agent-alpha', 'sleeping'))).toBe('Asleep until you start a session');
    expect(asleepNote(agent('agent-alpha', 'waking'))).toBe('Waking…');
    expect(asleepNote(agent('agent-alpha', 'sleeping'), true)).toBe('Waking…');
    expect(asleepNote(agent('agent-alpha', 'running'), true)).toBeNull();
    for (const state of ['running', 'stopped', 'failed', 'starting'] as const) expect(asleepNote(agent('agent-alpha', state))).toBeNull();
  });

  it("start new sessions on the group's agent, else the first running one", () => {
    const agents = [agent('agent-alpha', 'stopped'), agent('agent-beta', 'running')];
    expect(defaultAgent(agents)?.name).toBe('agent-beta');
    expect(defaultAgent(agents, 'agent-alpha')?.name).toBe('agent-alpha');
    expect(defaultAgent(agents, 'agent-gone')?.name).toBe('agent-beta');
    expect(defaultAgent([agent('agent-alpha', 'stopped')])?.name).toBe('agent-alpha');
    expect(defaultAgent([])).toBeUndefined();
  });

  it("a session is cached while its agent doesn't run", () => {
    expect(isCached(agent('agent-alpha', 'running'))).toBe(false);
    expect(isCached(agent('agent-alpha', 'stopped'))).toBe(true);
    expect(isCached(agent('agent-alpha', 'failed'))).toBe(true);
    expect(isCached(undefined)).toBe(false);
  });

  it('a session waits on its agent only with something queued or a request open while the agent is stopped or failed', () => {
    const quiet = loadFixture().snapshot.sessions.find((s) => s.state === 'idle' && !s.requests.length)!;
    const queued: SessionSummary = { ...quiet, queue: { ...quiet.queue, len: 1 } };
    const asking = loadFixture().snapshot.sessions.find((s) => s.requests.some((r) => r.state === 'pending'))!;
    expect(blockedOn(queued, agent('agent-alpha', 'stopped'))).toBe(true);
    expect(blockedOn(asking, agent('agent-alpha', 'failed'))).toBe(true);
    expect(blockedOn(quiet, agent('agent-alpha', 'stopped'))).toBe(false);
    expect(blockedOn(queued, agent('agent-alpha', 'running'))).toBe(false);
    expect(blockedOn(queued, agent('agent-alpha', 'starting'))).toBe(false);
    expect(blockedOn({ ...queued, state: 'closed' }, agent('agent-alpha', 'stopped'))).toBe(false);
  });

  it('a session waits on its down agent also when its state needs a hand', () => {
    const quiet = loadFixture().snapshot.sessions.find((s) => s.state === 'idle' && !s.requests.length)!;
    const stopped = agent('agent-alpha', 'stopped');
    expect(blockedOn({ ...quiet, state: 'interrupted' }, stopped)).toBe(true);
    expect(blockedOn({ ...quiet, state: 'dormant' }, agent('agent-alpha', 'failed'))).toBe(true);
    expect(blockedOn({ ...quiet, state: 'failed', resumable: true }, stopped)).toBe(true);
    expect(blockedOn({ ...quiet, state: 'failed', resumable: false }, stopped)).toBe(false);
    expect(blockedOn({ ...quiet, state: 'dormant' }, agent('agent-alpha', 'starting'))).toBe(false);
    expect(blockedOn({ ...quiet, state: 'dormant' }, agent('agent-alpha', 'running'))).toBe(false);
  });

  it("a cached busy session is paused while its agent is down, and still while it is out of reach", () => {
    const working = loadFixture().snapshot.sessions.find((s) => s.state === 'working')!;
    const idle = loadFixture().snapshot.sessions.find((s) => s.state === 'idle')!;
    expect(displayStatus(working, agent('agent-alpha', 'running'))).toEqual({ kind: 'working', label: 'Working', title: 'Working', still: false });
    const stopped = agent('agent-alpha', 'stopped');
    expect(displayStatus(working, stopped)).toEqual({ kind: 'paused', label: 'Paused', title: agentDetail(stopped), still: true });
    const failed = { ...agent('agent-alpha', 'failed'), error: "its VM's unit failed" };
    expect(displayStatus({ ...working, state: 'awaiting_permission' }, failed)).toEqual({ kind: 'paused', label: 'Paused', title: "its VM's unit failed", still: true });
    const starting = agent('agent-alpha', 'starting');
    expect(displayStatus(working, starting)).toEqual({ kind: 'working', label: 'Working', title: agentDetail(starting), still: true });
    // Not busy: as it is, whatever the agent.
    expect(displayStatus(idle, stopped)).toEqual({ kind: statusKind(idle), label: statusLabel(idle), title: statusLabel(idle), still: false });
  });

  it("an agent's models are the catalog's on its accounts; an account names its agents", () => {
    const model = (provider: string, id: string): ModelChoice => ({ provider, id, name: id, reasoning: false });
    const catalog = [model('work', 'm1'), model('home', 'm2'), model('work', 'm3')];
    const alpha = agent('agent-alpha', 'running', ['work']);
    const beta = agent('agent-beta', 'running', ['work', 'home']);
    expect(agentModels(catalog, alpha).map((m) => m.id)).toEqual(['m1', 'm3']);
    expect(agentModels(catalog, undefined)).toEqual([]);
    expect(agentsUsing('work', [alpha, beta])).toEqual(['agent-alpha', 'agent-beta']);
    expect(agentsUsing('home', [alpha, beta])).toEqual(['agent-beta']);
    expect(agentsUsing('other', [alpha, beta])).toEqual([]);
  });

  it("an agent's accounts without a key, sign-in or gateway in Settings › Models aren't set up", () => {
    const provider = (id: string, set: Partial<ModelProvider> = {}): ModelProvider => ({
      id,
      label: id,
      source: 'ui',
      takes_key: true,
      token_prefix: null,
      can_sign_in: false,
      key: null,
      signed_in: null,
      gateway: null,
      test: null,
      account: null,
      account_of: null,
      can_add_account: false,
      usage: null,
      ...set,
    });
    const providers = [
      provider('keyed', { key: { last4: 'abcd', added_at: 0, added_by: null, kind: 'api_key' } }),
      provider('signed', { signed_in: { account: null, refreshed_at: null, problem: null } }),
      provider('gw', { gateway: { base_url: 'https://gw.example.com/v1', models: [], auth_header: 'bearer' } }),
      provider('empty'),
    ];
    const alpha = agent('agent-alpha', 'running', ['keyed', 'signed', 'gw', 'empty', 'unknown']);
    expect(unsetAccounts(alpha, providers)).toEqual(['empty', 'unknown']);
    expect(unsetAccounts(agent('agent-beta', 'running'), providers)).toEqual([]);
  });

  it('a call to a stopped agent names it, for a Start button', () => {
    const e = new RpcError(-32020, 'agent-beta is stopped', { kind: 'agent_stopped', agent: 'agent-beta' });
    expect(stoppedAgent(e)).toBe('agent-beta');
    expect(describeError(e)).toBe('agent-beta is stopped');
    expect(stoppedAgent(RpcError.timeout('session.prompt'))).toBeUndefined();
  });

  it('a call to a failed agent says why, with nothing to start', () => {
    const reason = 'its sessions feed is too large';
    const e = new RpcError(-32021, `agent agent-beta failed: ${reason}`, { kind: 'agent_failed', agent: 'agent-beta', reason });
    expect(describeError(e)).toBe(`agent-beta failed: ${reason}`);
    expect(stoppedAgent(e)).toBeUndefined();
  });

  it("an unreachable agent's tooltip doesn't promise held commands", () => {
    expect(agentDetail(agent('agent-alpha', 'starting'))).toBe("Its sessions keep running; it can't take commands until it is back");
    expect(agentDetail({ ...agent('agent-alpha', 'failed'), error: "its VM's unit failed" })).toBe("its VM's unit failed");
  });

  it('a sleeping agent takes calls: no problem to show, Wake to offer, new sessions start on it', () => {
    const sleeping = agent('agent-beta', 'sleeping');
    for (const state of ['sleeping', 'waking'] as const) {
      expect(agentProblem(agent('agent-beta', state), true)).toBeNull();
      expect(blockedOn({ ...loadFixture().snapshot.sessions[0], queue: { ...loadFixture().snapshot.sessions[0].queue, len: 1 } }, agent('agent-beta', state))).toBe(false);
    }
    expect(agentActions(sleeping)).toEqual(['wake']);
    expect(agentActions(agent('agent-beta', 'waking'))).toEqual(['stop', 'restart']);
    expect(agentActions(agent('agent-beta', 'stopped'))).toEqual(['start']);
    expect(defaultAgent([agent('agent-alpha', 'stopped'), sleeping])?.name).toBe('agent-beta');
    expect(describeError(new RpcError(-32022, 'x', { kind: 'agent_starting', agent: 'agent-beta' }))).toBe("agent-beta didn't wake in time");
  });

  it("a sleeping agent's sessions are dimmed only with two or more agents", () => {
    for (const state of ['sleeping', 'waking'] as const) {
      expect(dimmed(agent('agent-alpha', state), false)).toBe(false);
      expect(dimmed(agent('agent-alpha', state), true)).toBe(true);
    }
    expect(dimmed(agent('agent-alpha', 'stopped'), false)).toBe(true);
    expect(dimmed(agent('agent-alpha', 'running'), true)).toBe(false);
  });

  it('when an agent sleeps reads in minutes or hours', () => {
    const idle = (s: number | null) => idleStopLabel({ ...agent('agent-alpha', 'running'), declaration: { ...agent('agent-alpha', 'running').declaration, idle_stop_s: s } });
    expect(idle(null)).toBeNull();
    expect(idle(1800)).toBe('30 min');
    expect(idle(7200)).toBe('2 h');
    expect(idle(5400)).toBe('90 min');
    expect(idle(60)).toBe('1 min');
  });

  it('says who else may use an agent only when it may have more than one user', () => {
    const shared = (users: string[], groups: string[]) => sharedWith({ ...agent('agent-alpha', 'running'), declaration: { ...agent('agent-alpha', 'running').declaration, access: { users, groups } } });
    expect(shared([], [])).toBeNull();
    expect(shared(['alice'], [])).toBeNull();
    expect(shared(['alice', 'bob'], [])).toBe('Shared with alice, bob');
    expect(shared(['alice'], ['staff'])).toBe('Shared with alice, staff (group)');
    expect(describeError(new RpcError(-32101, 'x', { kind: 'forbidden' }))).toBe('Only an admin can do that');
  });
});
