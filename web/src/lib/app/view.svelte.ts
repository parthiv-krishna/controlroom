// View state for this visit: selection, list filters, peeking panes, modals, drafts.
import { emptyFilters, type FacetKey, type Filters } from '../model/filters';
import type { SessionId, TaskId, TaskStatus } from '../protocol';

/** A session, by its global id. */
export interface SessionRef {
  id: SessionId;
}

export interface NewSessionPreset {
  tasks?: TaskId[];
  prompt?: string;
  /** The agent of the group it was started from. */
  agent?: string;
}
export interface NewTaskPreset {
  status?: TaskStatus;
  sessions?: SessionId[];
}

export type Modal =
  | { kind: 'new-session'; preset: NewSessionPreset }
  | { kind: 'new-task'; preset: NewTaskPreset }
  | { kind: 'start-fresh'; session: SessionRef }
  | { kind: 'link-tasks'; session: SessionRef }
  | { kind: 'task'; id: TaskId };

/** Where the raw view was opened: an item's records, or the live tail (all null). */
export interface RawFocus {
  from: number | null;
  to: number | null;
  item: string | null;
}

export type SettingsTab = 'models' | 'agents' | 'notifications' | 'general';

/** Sections (palette arguments, links) and the tab that holds them. */
const TAB_ALIASES: Record<string, SettingsTab> = { devices: 'notifications', contacts: 'general', keyboard: 'general', appearance: 'general' };

/** A tab by its name or one of its sections; models for anything else. */
export function settingsTab(name: string): SettingsTab {
  const tabs: readonly string[] = ['models', 'agents', 'notifications', 'general'];
  return tabs.includes(name) ? (name as SettingsTab) : (TAB_ALIASES[name] ?? 'models');
}

export class View {
  current = $state<SessionRef | null>(null);
  /** The open Agent page, by agent name (in place of the session). */
  agentPage = $state<string | null>(null);
  openTask = $state<TaskId | null>(null);
  /** The session list. */
  q = $state('');
  filters = $state<Filters>(emptyFilters());
  collapsed = $state<Record<string, boolean>>({});
  /** Sessions archived during this visit stay listed (↺ undo) until the user navigates away. */
  keep = $state<string[]>([]);
  menu = $state<'filter' | 'group' | null>(null);
  filterSection = $state<FacetKey>('state');
  boardQ = $state('');
  /** Unpinned panes peeking over the content. */
  leftPeek = $state(false);
  topPeek = $state(false);
  notesOpen = $state(false);
  /** Phone. */
  page = $state<'sessions' | 'tasks'>('sessions');
  phoneDetail = $state(false);
  wide = $state(typeof window === 'undefined' || window.innerWidth > 760);
  /** Overlays. */
  settings = $state<SettingsTab | null>(null);
  modal = $state<Modal | null>(null);
  palette = $state<string | null>(null);
  help = $state(false);
  /** Composer drafts by session id. */
  drafts = $state<Record<string, string>>({});
  /** The last list search, for n/N. */
  lastSearch = $state('');
  /** Session panels folded or opened by the user, by `<panel>:<session id>`. */
  panels = $state<Record<string, boolean>>({});
  /** Timeline items expanded or collapsed by the user, by `<session id>#<item id>`. */
  expanded = $state<Record<string, boolean>>({});
  /** The open raw view per session id, and the records it was opened at. */
  raw = $state<Record<string, RawFocus>>({});
  /**
   * A timeline item to scroll to and flash: a raw record's link back (an item id), or the open
   * request or notice the attention line or a notification points to (`kind`: `id` is the
   * request's or the notice's item id); `control` also focuses its first control.
   */
  focusItem = $state<{ key: string; id: string; kind?: 'request' | 'notice'; control?: boolean } | null>(null);

  get filtering(): boolean {
    return !!this.q.trim() || Object.values(this.filters).some((x) => x.length);
  }

  clearFilters(): void {
    this.filters = emptyFilters();
    this.q = '';
    this.keep = [];
  }
}
