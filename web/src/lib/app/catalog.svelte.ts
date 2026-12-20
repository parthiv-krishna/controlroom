// The models the agents' pi offer (the catalog in `models.list` for an admin, `models.catalog`
// for anyone: merged over the user's agents), for a session's model picker: a session carries only its current model, and its choices are the
// catalog's models on its agent's declared accounts (model/agents). Loaded when a picker first
// needs it. One that missed an agent's catalog (or a failed call) is asked again while online,
// after 1 s, then twice as long each time up to 30 s (an agent's pi may still be listing its
// models), and at once when the running agents changed or after a reconnect, which start the
// waits over. Kept current by Settings › Models, which sees every change. For an admin, its providers
// say which accounts are set up (an agent's page marks the ones it declares that aren't); others
// get none.
import { runningAgents } from '../model/agents';
import type { ModelChoice, ModelProvider, ModelsState, UiModelsCatalog } from '../protocol';
import type { Client } from '../state/client.svelte';
import { RetryDelay } from './retry';

export class Catalog {
  models = $state<ModelChoice[]>([]);
  providers = $state<ModelProvider[]>([]);
  /** A catalog arrived (complete or not). */
  ready = $state(false);
  /** The last catalog missed an agent's (or none arrived). */
  private partial = true;
  /** The running agents when the catalog was last asked for or taken; null: ask. */
  private askedWith: string | null = null;
  private loading = false;
  /** Bumped when a retry is due: the effects calling `ensure` rerun. */
  private due = $state(0);
  private readonly delay = new RetryDelay();
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(private readonly client: Client) {}

  /** Loads the catalog unless it is complete, or was asked for with the agents running now and no retry is due (call from an effect). */
  ensure(): void {
    void this.due;
    if (!this.client.online) {
      this.askedWith = null;
      this.restart();
      return;
    }
    const running = runningAgents(this.client.feed.agentList);
    if (!this.partial || this.loading || running === this.askedWith) return;
    // The running agents changed: their catalogs may be there now.
    if (this.askedWith !== null) this.restart();
    this.loading = true;
    this.askedWith = running;
    const asked: Promise<ModelsState | UiModelsCatalog> = this.client.hello?.user.admin ? this.client.request('models.list', {}) : this.client.request('models.catalog', {});
    asked
      .then((r) => {
        this.update(r, running);
        if (this.partial) this.retryLater();
      })
      .catch(() => this.retryLater())
      .finally(() => (this.loading = false));
  }

  /** Takes a catalog: Settings › Models' state, or the one asked for with the agents `running` then. */
  update(state: ModelsState | UiModelsCatalog, running = runningAgents(this.client.feed.agentList)): void {
    this.models = state.models;
    this.providers = 'providers' in state ? state.providers : [];
    this.ready = true;
    this.partial = !!state.models_error;
    this.askedWith = running;
    if (!this.partial) this.restart();
  }

  private retryLater(): void {
    if (this.timer !== null || !this.client.online) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.askedWith = null;
      this.due++;
    }, this.delay.take());
  }

  /** Drops a pending retry; the next waits start over. */
  private restart(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    this.delay.reset();
  }
}
