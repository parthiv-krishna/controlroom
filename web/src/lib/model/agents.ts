// Agents as the UI shows them. With one agent hardly anything names it (the UI looks as without
// agents, except the first-run empty state and New session, which show the agent a session runs
// on); with two or more, the session list is grouped by agent, sessions show theirs and New
// session picks one. A session of an agent that doesn't run is its last saved summary (cached). An agent
// whose VM doesn't run sleeps unless the user stopped it: anything sent to it wakes it, so it
// takes calls like a running one, only slower.
import type { Agent, ModelChoice, ModelProvider, SessionSummary } from '../protocol';

/** The running agents' names, one per line: a key that changes when an agent starts or stops. */
export const runningAgents = (agents: readonly Agent[]): string =>
  agents
    .filter((a) => a.state === 'running')
    .map((a) => a.name)
    .join('\n');

/** Whether the UI names agents: there are two or more. */
export const namesAgents = (agents: readonly Agent[]): boolean => agents.length >= 2;

/** The agent's state, as a label. */
export const STATE_LABELS: Record<Agent['state'], string> = {
  stopped: 'Stopped',
  sleeping: 'Sleeping',
  waking: 'Waking',
  starting: 'Starting',
  running: 'Running',
  failed: 'Failed',
  unknown: 'Unknown',
};

/** Whether `agent` sleeps or wakes: a call to it wakes it and waits for it (at most a minute). */
export const asleep = (agent: Agent | undefined): boolean => !!agent && (agent.state === 'sleeping' || agent.state === 'waking');

/** Whether `agent` takes calls: it runs, or a call wakes it. */
export const takesCalls = (agent: Agent | undefined): boolean => agent?.state === 'running' || asleep(agent);

/** What keeps `agent` from taking calls, in a few words; null while it takes them. */
export function agentProblem(agent: Agent | undefined, named: boolean): string | null {
  if (!agent) return 'No agent';
  switch (agent.state) {
    case 'running':
    case 'sleeping':
    case 'waking':
      return null;
    case 'stopped':
      return named ? `${agent.name} is stopped` : 'Agent stopped';
    case 'failed':
      return named ? `${agent.name} failed` : 'Agent failed';
    default:
      return named ? `Can't reach ${agent.name}` : "Can't reach the agent";
  }
}

/**
 * Beside `agent`'s name where a session is started on it (the first-run empty state, New session):
 * that it sleeps until then, or wakes (also while a session being `started` on it wakes it). Null
 * otherwise (running is quiet; agentProblem says the rest).
 */
export function asleepNote(agent: Agent, started = false): string | null {
  if (agent.state === 'waking' || (started && agent.state === 'sleeping')) return 'Waking…';
  if (agent.state === 'sleeping') return 'Asleep until you start a session';
  return null;
}

/** The tooltip for `agent`'s state. */
export function agentDetail(agent: Agent): string {
  switch (agent.state) {
    case 'stopped':
      return 'Its sessions wait until it is started';
    case 'sleeping':
      return 'Asleep while idle: anything sent to it wakes it';
    case 'waking':
      return 'Waking: what was sent to it goes through once it is back';
    case 'failed':
      return agent.error ?? 'It failed';
    case 'running':
      return agent.config_changed ? 'Its configuration changed: it restarts once no session is busy' : 'Running';
    default:
      return "Its sessions keep running; it can't take commands until it is back";
  }
}

/** A lifecycle action on an agent; Wake starts a sleeping one. */
export type AgentAction = 'start' | 'wake' | 'stop' | 'restart';

/** The label of each lifecycle action. */
export const ACTION_LABELS: Record<AgentAction, string> = { start: 'Start', wake: 'Wake', stop: 'Stop', restart: 'Restart' };

/** The lifecycle actions `agent` offers: Start when stopped, Wake when sleeping, else Stop and Restart. */
export function agentActions(agent: Agent): AgentAction[] {
  if (agent.state === 'stopped') return ['start'];
  if (agent.state === 'sleeping') return ['wake'];
  return ['stop', 'restart'];
}

/**
 * The agent New session starts on unless the user picks another: the agent of the group the user
 * is in (the open Agent page's or session's), else the first that takes calls (running or asleep).
 */
export function defaultAgent(agents: readonly Agent[], inGroup?: string): Agent | undefined {
  return agents.find((a) => a.name === inGroup) ?? agents.find(takesCalls) ?? agents[0];
}

/** Whether a session's summary is a saved one: its agent doesn't run, so it can't change. */
export const isCached = (agent: Agent | undefined): boolean => !!agent && agent.state !== 'running';

/**
 * Whether a session row of `agent` is dimmed as cached: its agent doesn't run, except an asleep one
 * while it is the only agent (the UI stays as quiet as while it runs).
 */
export const dimmed = (agent: Agent | undefined, named: boolean): boolean => isCached(agent) && (named || !asleep(agent));

/**
 * Who else may use `agent`, as one line, when it may have more than one user: its access list's
 * users and groups (a group may have many). Null otherwise (an agent of its one user, or the
 * admins' own).
 */
export function sharedWith(agent: Agent): string | null {
  const { users, groups } = agent.declaration.access;
  if (groups.length === 0 && users.length < 2) return null;
  return `Shared with ${[...users, ...groups.map((g) => `${g} (group)`)].join(', ')}`;
}

/** How long `agent` may idle before it sleeps, as a label; null when it never sleeps. */
export function idleStopLabel(agent: Agent): string | null {
  const s = agent.declaration.idle_stop_s;
  if (!s) return null;
  const min = Math.round(s / 60);
  return min >= 60 && min % 60 === 0 ? `${min / 60} h` : min >= 1 ? `${min} min` : `${s} s`;
}

/**
 * Whether `agent` is down: stopped or failed, so its sessions don't run until it is started (a
 * starting agent's, or one in a state this build doesn't know, may still run out of reach).
 */
export const agentDown = (agent: Agent | undefined): boolean => !!agent && (agent.state === 'stopped' || agent.state === 'failed');

/**
 * Whether an open session waits on its agent: its agent is down while the session has something
 * queued, a request unanswered, or a state that needs a hand (interrupted, asleep, a failed run
 * it can resume). The only time the attention line names the agent, so that it leads with Start
 * rather than an action the agent can't take.
 */
export function blockedOn(s: SessionSummary, agent: Agent | undefined): boolean {
  if (!agentDown(agent) || s.state === 'closed') return false;
  const needsHand = s.state === 'interrupted' || s.state === 'dormant' || (s.state === 'failed' && s.resumable);
  return needsHand || s.queue.len > 0 || s.requests.some((r) => r.state === 'pending');
}

/** The models of an agent's catalog: those on the accounts it declares. */
export const agentModels = (models: readonly ModelChoice[], agent: Agent | undefined): ModelChoice[] =>
  agent ? models.filter((m) => agent.declaration.accounts.includes(m.provider)) : [];

/** The agents that may use an account, by name. */
export const agentsUsing = (account: string, agents: readonly Agent[]): string[] =>
  agents.filter((a) => a.declaration.accounts.includes(account)).map((a) => a.name);

/**
 * The accounts `agent` declares that aren't set up in Settings › Models (no such account, or no
 * key, sign-in or gateway): its pi doesn't get them, so its sessions can't use their models.
 */
export const unsetAccounts = (agent: Agent, providers: readonly ModelProvider[]): string[] =>
  agent.declaration.accounts.filter((account) => {
    const p = providers.find((p) => p.id === account);
    return !(p && (p.key || p.signed_in || p.gateway));
  });
