// The application context shared by all components: the client (server state), preferences, view
// state, overlays, the derived session listing, and the actions that carry UI policy (confirm
// before archiving a running session, keep archived rows until navigating away, …).
import { getContext, setContext } from 'svelte';
import { stoppedAgent } from '../api/errors';
import { visibleSessions } from '../model/filters';
import { namesAgents, type AgentAction } from '../model/agents';
import { GROUPS, groupByAgent, groupSessions, type AgentSection, type Group, type GroupBy } from '../model/grouping';
import { agentLinkHash, deepLinkHash } from '../model/misc';
import { busy, displayStatus, type ShownStatus } from '../model/status';
import { taskPrompt } from '../model/tasks';
import { randomUuid } from '../model/uuid';
import { leadsToMatch, treeIndex, treeRoots, type TreeIndex } from '../model/tree';
import type { SessionSummary, OpId, SessionDetail, SessionId, Task, TaskStatus, UiSessionSummary } from '../protocol';
import type { Client } from '../state/client.svelte';
import { Accounts } from './accounts.svelte';
import { Catalog } from './catalog.svelte';
import { Terminals } from '../term/terminals.svelte';
import { Dialogs, Toasts } from './overlays.svelte';
import { Prefs } from './prefs.svelte';
import { InputHeartbeat, pageShown } from './presence';
import { View, type NewSessionPreset, type SessionRef, type SettingsTab } from './view.svelte';

/** A fresh idempotency key for one user action. */
export const newOpId = (): OpId => randomUuid();

/** The common params of a pass-through command on a session. */
export const onSession = (s: SessionRef) => ({ op_id: newOpId(), id: s.id });

export class App {
  readonly prefs = new Prefs();
  readonly view = new View();
  readonly dialogs = new Dialogs();
  readonly toasts = new Toasts();
  /** The accounts of model providers with several. */
  readonly accounts: Accounts;
  /** The agents' models, for sessions' model pickers. */
  readonly catalog: Catalog;
  /** The agents' terminals and their docks. */
  readonly terminals: Terminals;
  /** User input, reported in the background (failures stay silent) so pushes wait while the user is here. */
  private readonly heartbeat = new InputHeartbeat(() => {
    this.client.fire('client.activity', {}, { queue: false });
  });

  /** Every session. */
  readonly sessions: UiSessionSummary[];
  /** Every task. */
  readonly tasks: Task[];
  readonly current: UiSessionSummary | undefined;
  /**
   * The session list as shown: visible sessions, their groups and the subagent tree. With two or
   * more agents the groups are inside one section per agent (`sections`) and `groups` holds the
   * unstarted tasks; otherwise `sections` is null.
   */
  readonly listing: { visible: Set<string>; tree: TreeIndex; sections: AgentSection[] | null; groups: Group[] };

  constructor(readonly client: Client) {
    client.onError = (message, error) => this.toasts.show(message, 'error', { agent: stoppedAgent(error) });
    this.accounts = new Accounts(client);
    this.catalog = new Catalog(client);
    this.terminals = new Terminals(client);
    const feed = client.feed;
    this.sessions = $derived(feed.sessionList);
    this.tasks = $derived(feed.taskList);
    this.current = $derived(this.view.current ? feed.sessions.get(this.view.current.id) : undefined);
    this.listing = $derived.by(() => {
      const keep = new Set(this.view.keep);
      const list = visibleSessions(this.sessions, this.tasks, this.view.filters, this.view.q, keep);
      const visible = new Set(list.map((s) => s.id));
      const tree = treeIndex(this.sessions, keep);
      const agents = feed.agentList;
      if (!namesAgents(agents)) return { visible, tree, sections: null, groups: groupSessions(this.tasks, list, this.prefs.group, this.view.filtering) };
      const { sections, unstarted } = groupByAgent(agents, this.tasks, list, this.prefs.group, this.view.filtering);
      return { visible, tree, sections, groups: unstarted };
    });
  }

  /** A session's status as shown, given its agent (a cached session's shows nothing moving). */
  status(s: SessionSummary): ShownStatus {
    const feed = this.client.feed;
    return displayStatus(s, feed.agents.get(feed.sessions.get(s.id)?.agent ?? ''));
  }

  /** The detail of a session whose feed is held (the open session), else null. */
  detail(s: SessionRef): SessionDetail | null {
    return this.client.sessions.get(s.id)?.detail ?? null;
  }

  get desk(): boolean {
    return this.view.wide;
  }

  // -------------------------------------------------------------------------------- navigation

  /**
   * Opens a session. The user's opening loads its transcript even if its agent sleeps (it wakes);
   * one restored on the first load (`load: false`) waits for the agent to run.
   */
  open(ref: SessionRef, { load = true } = {}): void {
    if (!this.view.keep.includes(ref.id)) this.view.keep = [];
    this.view.current = { id: ref.id };
    this.view.agentPage = null;
    this.view.page = 'sessions';
    this.view.phoneDetail = true;
    if (typeof history !== 'undefined') history.replaceState(null, '', deepLinkHash(ref.id));
    if (load) this.loadTranscript(ref);
  }

  /** Loads a session's transcript, waking its agent if it sleeps. */
  loadTranscript(ref: SessionRef): void {
    this.client.sessions.load(ref.id, this.client.online);
  }

  openTask(id: string): void {
    this.view.openTask = id;
    if (this.desk) {
      if (!this.prefs.topPin) this.view.topPeek = true;
    } else this.view.page = 'tasks';
  }

  openSettings(tab: SettingsTab = 'models'): void {
    this.view.settings = tab;
  }

  /** Opens an agent's page in place of the session (closing Settings). */
  openAgent(name: string): void {
    this.view.settings = null;
    this.view.agentPage = name;
    this.view.page = 'sessions';
    if (typeof history !== 'undefined') history.replaceState(null, '', agentLinkHash(name));
  }

  /** Leaves an agent's page for the open session (the list, on a phone). */
  closeAgent(): void {
    this.view.agentPage = null;
    this.view.phoneDetail = false;
    const cur = this.view.current;
    if (typeof history !== 'undefined') history.replaceState(null, '', cur ? deepLinkHash(cur.id) : '#');
  }

  /** Sessions in list order (as shown, folded groups and subagents excluded), for j/k. */
  orderedSessions(): SessionSummary[] {
    const { sections, groups, visible, tree } = this.listing;
    const out: SessionSummary[] = [];
    const seen = new Set<string>();
    const walk = (s: SessionSummary, dim: boolean) => {
      const k = s.id;
      if (seen.has(k)) return;
      seen.add(k);
      if (!dim || visible.has(k)) out.push(s);
      if (this.view.collapsed['c:' + k]) return;
      for (const c of tree.children(s)) if (!dim || leadsToMatch(c, visible, tree)) walk(c, dim && !visible.has(c.id));
    };
    const shown = [...(sections ?? []).filter((x) => !this.view.collapsed[x.key]).flatMap((x) => x.groups), ...groups];
    for (const g of shown) {
      if (this.view.collapsed[g.key]) continue;
      for (const r of treeRoots(g.items, visible, tree)) walk(r.s, r.dim);
    }
    return out;
  }

  move(step: number): void {
    const list = this.orderedSessions();
    if (!list.length) return;
    const cur = this.view.current;
    const i = cur ? list.findIndex((s) => s.id === cur.id) : -1;
    const next = i < 0 ? list[step > 0 ? 0 : list.length - 1] : list[Math.max(0, Math.min(list.length - 1, i + step))];
    this.open(next);
  }

  cycleGroup(): void {
    const order: GroupBy[] = GROUPS.map(([g]) => g);
    this.prefs.group = order[(order.indexOf(this.prefs.group) + 1) % order.length];
  }

  // ------------------------------------------------------------------------------------- panes

  toggleLeft(): void {
    this.prefs.leftPin = !this.prefs.leftPin;
    this.view.leftPeek = false;
  }
  toggleTop(): void {
    this.prefs.topPin = !this.prefs.topPin;
    this.view.topPeek = false;
  }
  toggleNotes(): void {
    if (!this.desk) {
      this.view.notesOpen = !this.view.notesOpen;
      return;
    }
    this.prefs.notesPin = !this.prefs.notesPin;
    this.view.notesOpen = false;
  }

  // ---------------------------------------------------------------------------------- creating

  /** Whether a session can be created at all: some agent is declared. */
  get canCreate(): boolean {
    return !this.client.feed.loaded || this.client.feed.agentList.length > 0;
  }

  /** The new-session dialog (none while no agent is declared). */
  newSession(preset: NewSessionPreset = {}): void {
    if (this.canCreate) this.view.modal = { kind: 'new-session', preset };
  }

  /** New session for a task, on `agent` (the group it was started from) if given. */
  startTask(t: Task, agent?: string): void {
    this.newSession({ tasks: [t.id], prompt: taskPrompt(t), agent });
  }

  /** The new-task dialog. */
  newTask(status: TaskStatus = 'todo', sessions: SessionId[] = []): void {
    this.view.modal = { kind: 'new-task', preset: { status, sessions } };
  }

  // ------------------------------------------------------------------------- session actions

  /** Archive (close); the row stays visible with ↺ until the user navigates away. */
  async archive(s: SessionSummary): Promise<void> {
    if (busy(s) && !(await this.dialogs.confirm({ title: 'Stop and archive?', ok: 'Stop and archive', danger: true }))) return;
    if ((await this.client.call('session.close', onSession(s))) === undefined) return;
    if (!this.view.keep.includes(s.id)) this.view.keep = [...this.view.keep, s.id];
  }

  async unarchive(s: SessionSummary): Promise<void> {
    try {
      await this.client.request('session.reopen', onSession(s));
    } catch (e) {
      const deleted = e instanceof Error && 'data' in e && (e as { data: { kind: string } }).data.kind === 'deleted';
      this.toasts.show(deleted ? 'That session was already deleted by retention' : 'Could not unarchive', 'error');
    }
  }

  async remove(s: SessionSummary): Promise<void> {
    if (!(await this.dialogs.confirm({ title: 'Delete session?', body: 'The transcript is deleted permanently.', ok: 'Delete', danger: true }))) return;
    if ((await this.client.call('session.delete', onSession(s))) === undefined) return;
    if (this.view.current?.id === s.id) this.view.current = null;
  }

  /** Marks everything up to the last turn's end as read (opening a session does it too). */
  markRead(s: SessionSummary): void {
    this.client.fire('session.mark_read', { ...onSession(s), seq: s.last_turn_end_seq });
  }

  /** Starts, wakes, stops or restarts an agent's VM (the user's action: nothing else starts a stopped agent). */
  async agentAction(agent: string, action: AgentAction): Promise<void> {
    await this.client.call(`agent.${action === 'wake' ? 'start' : action}`, { agent });
  }

  /**
   * Relaunches the session's agent (a fresh launch: credentials, model access, defaults) and
   * resumes it; a running turn stops, after a confirm.
   */
  async restartAgent(s: SessionSummary): Promise<void> {
    if (busy(s) && !(await this.dialogs.confirm({ title: 'Stop the turn and restart the agent?', ok: 'Restart', danger: true }))) return;
    await this.client.call('session.restart', onSession(s));
  }

  /** Reports what this tab shows, for push deduplication and presence. The next input reports at
   * once (the tab may have been shown again, or the connection reopened). */
  reportFocus(): void {
    if (!this.client.online) return;
    const c = this.view.current;
    const showing = c && (this.desk || this.view.phoneDetail) && !this.view.settings;
    const visible = typeof document === 'undefined' || pageShown();
    this.heartbeat.reset();
    // Stale once the connection is back: the next change (or the reconnect) reports again.
    this.client.fire('client.focus', { device_id: this.client.device.id, session_id: showing ? c.id : null, visible }, { queue: false });
  }

  /** Reports user input: throttled, and only while the tab is shown. */
  reportInput(): void {
    if (this.client.online) this.heartbeat.input();
  }

  async copy(text: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(text);
      this.toasts.show('Copied', 'ok');
    } catch {
      this.toasts.show("Couldn't copy", 'error');
    }
  }

}

const KEY = Symbol('controlroom-app');
export const provideApp = (app: App): App => setContext(KEY, app);
export const useApp = (): App => getContext<App>(KEY);
