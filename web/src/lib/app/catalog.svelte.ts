// The models the agents' pi offer (the catalog in `models.list`, merged over the agents), for a
// session's model picker: a session carries only its current model, and its choices are the
// catalog's models on its agent's declared accounts (model/agents). Loaded when a picker first
// needs it; asked again, when it missed an agent's catalog or the call failed, only once the
// running agents changed or after a reconnect (a stopped agent's catalog stays missing until it
// runs); kept current by Settings › Models, which sees every change.
import type { ModelChoice, ModelsState } from '../protocol';
import type { Client } from '../state/client.svelte';

export class Catalog {
  models = $state<ModelChoice[]>([]);
  /** A catalog arrived (complete or not). */
  ready = $state(false);
  /** The last catalog missed an agent's (or none arrived). */
  private partial = true;
  /** The running agents when the catalog was last asked for or taken, by name; null: ask. */
  private askedWith: string | null = null;
  private loading = false;

  constructor(private readonly client: Client) {}

  /** The running agents, by name (it reads the feed: an effect calling `ensure` reruns on a change). */
  private running(): string {
    return this.client.feed.agentList
      .filter((a) => a.state === 'running')
      .map((a) => a.name)
      .join('\n');
  }

  /** Loads the catalog unless it is complete or was asked for with the agents running now (call from an effect). */
  ensure(): void {
    if (!this.client.online) {
      this.askedWith = null;
      return;
    }
    const running = this.running();
    if (!this.partial || this.loading || running === this.askedWith) return;
    this.loading = true;
    this.askedWith = running;
    this.client
      .request('models.list', {})
      .then((r) => this.update(r, running))
      .catch(() => {})
      .finally(() => (this.loading = false));
  }

  /** Takes a catalog: Settings › Models' state, or the one asked for with the agents `running` then. */
  update(state: ModelsState, running = this.running()): void {
    this.models = state.models;
    this.ready = true;
    this.partial = !!state.models_error;
    this.askedWith = running;
  }
}
