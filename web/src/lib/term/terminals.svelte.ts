// The agents' terminals as the UI keeps them (spec §22). A terminal belongs to its agent, not to
// a session: every session of the agent and its Agent page show the same terminals.
//
// - Each agent's terminals are listed when a dock first shows them on a connection, and again
//   whenever the agent's state changes. A stopped or failed agent has none: the terminals the
//   list drops stay as tabs, marked ended (they died with the VM), until the user closes them;
//   so does a terminal whose stream ended (its shell exited, or it was closed elsewhere).
// - Each agent's dock remembers for this visit whether it is folded, the selected terminal and
//   the desktop height.
import type { AgentId, AgentState, RemotePath, Terminal, TerminalId } from '../protocol';
import type { Client } from '../state/client.svelte';

/** One tab of a dock. */
export interface TerminalTab {
  terminal: Terminal;
  /** Why it ended, once it did. */
  ended: string | null;
  /** It ended while this page attached to it: its last screen is still worth showing. */
  endedHere: boolean;
}

/** An agent's dock. */
export interface DockView {
  /** Showing the selected terminal (full screen on a phone), not just the tabs. */
  expanded: boolean;
  /** The selected terminal; null: the first one. */
  selected: TerminalId | null;
  /** The desktop dock's height in pixels. */
  height: number;
}

export const DOCK_MIN_HEIGHT = 140;
const DEFAULT_HEIGHT = 300;

export class Terminals {
  private tabsOf = $state<Record<AgentId, TerminalTab[]>>({});
  private docks = $state<Record<AgentId, DockView>>({});
  /** Bumped on every connection: the lists are taken again. */
  private epoch = $state(0);
  /** What each agent's list was taken on: the connection and the agent's state. */
  private listedOn = new Map<AgentId, string>();

  constructor(private readonly client: Client) {
    client.transport.onState((s) => {
      if (s === 'open') this.epoch++;
    });
  }

  /** The agent's tabs, oldest first. */
  tabs(agent: AgentId): TerminalTab[] {
    return this.tabsOf[agent] ?? [];
  }

  dock(agent: AgentId): DockView {
    return this.docks[agent] ?? { expanded: false, selected: null, height: DEFAULT_HEIGHT };
  }

  update(agent: AgentId, patch: Partial<DockView>): void {
    this.docks[agent] = { ...this.dock(agent), ...patch };
  }

  /** Lists the agent's terminals unless they were listed on this connection in this state. */
  ensure(agent: AgentId, state: AgentState | undefined): void {
    const on = `${this.epoch}:${state ?? 'unknown'}`;
    if (!this.client.online || this.listedOn.get(agent) === on) return;
    this.listedOn.set(agent, on);
    this.client
      .request('terminal.list', { agent })
      .then((r) => this.listed(agent, r.terminals ?? [], state))
      .catch(() => this.listedOn.delete(agent));
  }

  /** Takes a list: new terminals are added, the dropped ones marked ended. */
  private listed(agent: AgentId, terminals: Terminal[], state: AgentState | undefined): void {
    const ids = new Set(terminals.map((t) => t.id));
    const why = state === 'stopped' || state === 'failed' ? `${agent} ${state}` : 'Ended';
    const kept = this.tabs(agent).map((tab) => (ids.has(tab.terminal.id) || tab.ended ? tab : { ...tab, ended: why, endedHere: false }));
    const known = new Set(kept.map((tab) => tab.terminal.id));
    const added = terminals.filter((t) => !known.has(t.id)).map((terminal) => ({ terminal, ended: null, endedHere: false }));
    this.tabsOf[agent] = [...kept, ...added];
  }

  /** Opens a terminal in `cwd` and shows it; undefined when that failed (reported). */
  async open(agent: AgentId, cwd: RemotePath): Promise<Terminal | undefined> {
    const terminal = await this.client.call('terminal.open', { agent, cwd });
    if (!terminal) return undefined;
    if (!this.tabs(agent).some((tab) => tab.terminal.id === terminal.id)) {
      this.tabsOf[agent] = [...this.tabs(agent), { terminal, ended: null, endedHere: false }];
    }
    this.update(agent, { expanded: true, selected: terminal.id });
    return terminal;
  }

  /** Closes a tab: an open terminal is closed on its agent first. */
  async close(agent: AgentId, id: TerminalId): Promise<void> {
    const tab = this.tabs(agent).find((t) => t.terminal.id === id);
    if (!tab) return;
    if (!tab.ended && !(await this.client.call('terminal.close', { agent, id }))) return;
    this.tabsOf[agent] = this.tabs(agent).filter((t) => t.terminal.id !== id);
    if (this.dock(agent).selected === id) this.update(agent, { selected: null });
    if (!this.tabs(agent).length) this.update(agent, { expanded: false });
  }

  /** A terminal's stream ended while attached here. */
  ended(agent: AgentId, id: TerminalId, reason: string): void {
    this.tabsOf[agent] = this.tabs(agent).map((tab) => (tab.terminal.id === id && !tab.ended ? { ...tab, ended: reason, endedHere: true } : tab));
  }
}
