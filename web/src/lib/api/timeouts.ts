// Every call has a client-side timeout (protocol §2): 30 s, longer for known slow methods, and a
// minute longer for a call to a sleeping agent (the server holds it while the agent wakes).
import type { UiMethod } from '../protocol';

const DEFAULT_TIMEOUT_MS = 30_000;

const SLOW: Partial<Record<UiMethod, number>> = {
  'doctor.report': 120_000,
  // A sign-in's long poll answers within 20 s; a test or sign-in may wait for pi or the provider.
  'models.login_wait': 40_000,
  'models.login_start': 120_000,
  'models.sign_out': 120_000,
  'models.test': 120_000,
};

export const timeoutFor = (method: UiMethod): number => SLOW[method] ?? DEFAULT_TIMEOUT_MS;

/** How long the server holds a call to a sleeping agent while it wakes (protocol: 60 s), on top of the call's own timeout. */
export const WAKE_MS = 60_000;
