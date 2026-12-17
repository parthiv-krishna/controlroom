// Client state from the `state.subscribe` feed (spec §5.4): a snapshot, then `state.events`
// changes in rev order within an epoch. Each object kind lives in its own SvelteMap, and a change
// replaces exactly one entry, so only the components reading that entry (or iterating the map)
// update. The UI derives nothing: every object is shown as the server sent it.
import { SvelteMap } from 'svelte/reactivity';
import type { Agent, ContactGrant, Device, Schedule, StateChange, StateCursor, StateSnapshot, Task, UiSessionSummary } from '../protocol';

export type ApplyResult = 'applied' | 'gap';

export class StateFeed {
  /** Every agent's sessions by id, each with its agent. */
  readonly sessions = new SvelteMap<string, UiSessionSummary>();
  readonly tasks = new SvelteMap<string, Task>();
  readonly contactGrants = new SvelteMap<string, ContactGrant>();
  readonly schedules = new SvelteMap<string, Schedule>();
  readonly devices = new SvelteMap<string, Device>();
  /** The declared agents by name, with their state. */
  readonly agents = new SvelteMap<string, Agent>();
  /** Set by the first snapshot. */
  loaded = $state(false);
  /** The last applied position (not reactive: only the sync engine reads it). */
  cursor: StateCursor | null = null;

  readonly sessionList = $derived([...this.sessions.values()]);
  readonly taskList = $derived([...this.tasks.values()]);
  readonly contactGrantList = $derived([...this.contactGrants.values()]);
  readonly scheduleList = $derived([...this.schedules.values()]);
  readonly deviceList = $derived([...this.devices.values()]);
  /** The agents, by name. */
  readonly agentList = $derived([...this.agents.values()].sort((a, b) => a.name.localeCompare(b.name)));

  /** Replaces everything with a snapshot at `cursor`. */
  reset(snapshot: StateSnapshot, cursor: StateCursor): void {
    fill(this.sessions, snapshot.sessions, (s) => s.id);
    fill(this.tasks, snapshot.tasks, (t) => t.id);
    fill(this.contactGrants, snapshot.contact_grants, (g) => g.id);
    fill(this.schedules, snapshot.schedules, (s) => s.id);
    fill(this.devices, snapshot.devices, (d) => d.device_id);
    fill(this.agents, snapshot.agents, (a) => a.name);
    this.cursor = cursor;
    this.loaded = true;
  }

  /** Continues from a resubscribe without a snapshot: the cursor moves, events follow. */
  resume(cursor: StateCursor): void {
    this.cursor = cursor;
  }

  /**
   * Applies changes in rev order. Revisions at or before the cursor are skipped (overlap after a
   * resubscribe). A skipped revision is a gap: nothing more is applied and the caller resubscribes.
   */
  apply(changes: readonly StateChange[]): ApplyResult {
    if (!this.cursor) return 'gap';
    for (const change of changes) {
      if (change.rev <= this.cursor.rev) continue;
      if (change.rev !== this.cursor.rev + 1) return 'gap';
      this.applyOne(change);
      this.cursor = { epoch: this.cursor.epoch, rev: change.rev };
    }
    return 'applied';
  }

  private applyOne(c: StateChange): void {
    switch (c.kind) {
      case 'session_upserted': this.sessions.set(c.session.id, c.session); break;
      case 'session_removed': this.sessions.delete(c.session_id); break;
      case 'task_upserted': this.tasks.set(c.task.id, c.task); break;
      case 'task_removed': this.tasks.delete(c.task_id); break;
      case 'contact_grant_upserted': this.contactGrants.set(c.contact_grant.id, c.contact_grant); break;
      case 'contact_grant_removed': this.contactGrants.delete(c.contact_grant_id); break;
      case 'schedule_upserted': this.schedules.set(c.schedule.id, c.schedule); break;
      case 'schedule_removed': this.schedules.delete(c.schedule_id); break;
      case 'device_upserted': this.devices.set(c.device.device_id, c.device); break;
      case 'device_removed': this.devices.delete(c.device_id); break;
      case 'agent_changed': this.agents.set(c.agent.name, c.agent); break;
      case 'agent_removed': this.agents.delete(c.name); break;
      default: // a newer server's change kind: nothing to show
    }
  }
}

function fill<T>(map: SvelteMap<string, T>, items: readonly T[], key: (item: T) => string): void {
  const keep = new Set(items.map(key));
  for (const k of [...map.keys()]) if (!keep.has(k)) map.delete(k);
  for (const item of items) map.set(key(item), item);
}

/** The agent a call is addressed to, if any: its `agent`, its session's (`id`) or its schedule's (`schedule_id`). */
export function calledAgent(feed: StateFeed, params: unknown): string | undefined {
  const p = (params && typeof params === 'object' ? params : {}) as Record<string, unknown>;
  if (typeof p.agent === 'string') return p.agent;
  if (typeof p.id === 'string') return feed.sessions.get(p.id)?.agent;
  if (typeof p.schedule_id === 'string') return feed.schedules.get(p.schedule_id)?.agent;
  return undefined;
}
