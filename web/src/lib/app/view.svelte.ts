// View state for this visit: selection, list filters, peeking panes, modals, drafts.
import { emptyFilters, type FacetKey, type Filters } from '../model/filters';
import type { MachineId, Profile, ProfileId, ProjectId, SessionId, TaskId, TaskStatus, WorkspaceSpec } from '../protocol';
import type { UNASSIGNED } from '../model/projects';

/** A session, by its global id. */
export interface SessionRef {
  id: SessionId;
}

export interface NewSessionPreset {
  /** Its profile (default the current one); `null` from a server before profiles. */
  profile?: ProfileId | null;
  /** The workspaces to start with, the primary first. */
  workspaces?: WorkspaceSpec[];
  tasks?: TaskId[];
  prompt?: string;
}
export interface NewTaskPreset {
  status?: TaskStatus;
  project_ids?: ProjectId[];
  sessions?: SessionId[];
  /** Its profile, for a task without projects. */
  profile?: ProfileId | null;
}

/** What the move dialog starts with: the source profile and what is checked. */
export interface MovePreset {
  from: ProfileId;
  /** The target (default: the first other profile). */
  to?: ProfileId;
  machine_ids?: MachineId[];
  project_ids?: ProjectId[];
  session_ids?: SessionId[];
  /** Share the machines with the target instead of moving them. */
  share?: boolean;
}

export type Modal =
  | { kind: 'new-session'; preset: NewSessionPreset }
  | { kind: 'new-task'; preset: NewTaskPreset }
  /** A project, new (in `profile`) or existing. */
  | { kind: 'project'; id: ProjectId | null; profile?: ProfileId | null }
  /** A profile, new or existing; `then` carries on with a new one (the first profile). */
  | { kind: 'profile'; id: ProfileId | null; then?: (p: Profile) => void }
  | { kind: 'move'; preset: MovePreset }
  | { kind: 'start-fresh'; session: SessionRef }
  | { kind: 'link-tasks'; session: SessionRef }
  /** Another workspace for an existing session. */
  | { kind: 'add-workspace'; session: SessionRef }
  /** The session's jobs, `job` open. */
  | { kind: 'jobs'; session: SessionRef; job: string | null }
  | { kind: 'task'; id: TaskId };

/** Where the raw view was opened: an item's records, or the live tail (all null). */
export interface RawFocus {
  from: number | null;
  to: number | null;
  item: string | null;
}

export type SettingsTab = 'machines' | 'models' | 'sandbox' | 'notifications' | 'general';

/** Older tab names (palette arguments, links) and the tab that holds them now. */
const TAB_ALIASES: Record<string, SettingsTab> = { keys: 'machines', devices: 'notifications', contacts: 'sandbox', keyboard: 'general', appearance: 'general' };

/** A tab by its name or an older one; machines for anything else. */
export function settingsTab(name: string): SettingsTab {
  const tabs: readonly string[] = ['machines', 'models', 'sandbox', 'notifications', 'general'];
  return tabs.includes(name) ? (name as SettingsTab) : (TAB_ALIASES[name] ?? 'machines');
}

export class View {
  /** The profile the views show (null: the first). */
  profile = $state<ProfileId | null>(null);
  /** The profile picked in Settings (null: the current one). */
  settingsProfile = $state<ProfileId | null>(null);
  /** The rail's scope: a project, Unassigned, or everything (null). */
  project = $state<ProjectId | typeof UNASSIGNED | null>(null);
  current = $state<SessionRef | null>(null);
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
  drawer = $state(false);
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
