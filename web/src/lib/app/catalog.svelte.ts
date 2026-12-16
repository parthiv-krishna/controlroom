// The models the agents' pi offer (the catalog in `models.list`, merged over the agents), for a
// session's model picker: a session carries only its current model, and its choices are the
// catalog's models on its agent's declared accounts (model/agents). Loaded when a picker first
// needs it, asked again while an agent's catalog was missing, and kept current by Settings ›
// Models, which sees every change.
import type { ModelChoice, ModelsState } from '../protocol';
import type { Client } from '../state/client.svelte';

export class Catalog {
  models = $state<ModelChoice[]>([]);
  /** A catalog arrived (complete or not). */
  ready = $state(false);
  /** The last catalog missed an agent's: ask again. */
  private partial = true;
  private loading = false;

  constructor(private readonly client: Client) {}

  /** Loads the catalog once the client is online, unless it is complete (call from an effect). */
  ensure(): void {
    if (!this.partial || this.loading || !this.client.online) return;
    this.loading = true;
    this.client
      .request('models.list', {})
      .then((r) => this.update(r))
      .catch(() => {})
      .finally(() => (this.loading = false));
  }

  /** Takes a Settings › Models state's catalog. */
  update(state: ModelsState): void {
    this.models = state.models;
    this.ready = true;
    this.partial = !!state.models_error;
  }
}
