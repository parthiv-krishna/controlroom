// Agents as the UI shows them. With one agent nothing names it (the UI looks as without agents);
// with two or more, sessions show theirs and New session picks one.
import type { Agent } from '../protocol';

/** Whether the UI names agents: there are two or more. */
export const namesAgents = (agents: readonly Agent[]): boolean => agents.length >= 2;

/** What keeps `agent` from taking calls, in a few words; null while it runs. */
export function agentProblem(agent: Agent | undefined, named: boolean): string | null {
  if (!agent) return 'No agent';
  switch (agent.state) {
    case 'running':
      return null;
    case 'stopped':
      return named ? `${agent.name} is stopped` : 'Agent stopped';
    case 'failed':
      return named ? `${agent.name} failed` : 'Agent failed';
    default:
      return named ? `Can't reach ${agent.name}` : "Can't reach the agent";
  }
}

/** The tooltip for `agent`'s state. */
export function agentDetail(agent: Agent): string {
  switch (agent.state) {
    case 'stopped':
      return 'Its sessions wait until it is started';
    case 'failed':
      return agent.error ?? 'It failed';
    case 'running':
      return agent.config_changed ? 'Its configuration changed: it restarts once no session is busy' : 'Running';
    default:
      return "Its sessions keep running; it can't take commands until it is back";
  }
}

/** The agent New session starts on unless the user picks another: the first running one. */
export const defaultAgent = (agents: readonly Agent[]): Agent | undefined => agents.find((a) => a.state === 'running') ?? agents[0];
