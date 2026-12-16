// The waits between retries of something that came back partial (a model catalog that missed an
// agent's): 1 s, doubling up to 30 s, and from the start again after a reset.

export const RETRY_FIRST_MS = 1000;
export const RETRY_MAX_MS = 30_000;

export class RetryDelay {
  private next = RETRY_FIRST_MS;

  /** The wait before the next retry; the one after waits twice as long, up to the maximum. */
  take(): number {
    const delay = this.next;
    this.next = Math.min(delay * 2, RETRY_MAX_MS);
    return delay;
  }

  reset(): void {
    this.next = RETRY_FIRST_MS;
  }
}
