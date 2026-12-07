// Who types into a terminal (spec §22): the user's own terminals take everything. The agent's
// shells are read-only for the user, except while the agent's command waits for input (then
// everything goes through, e.g. a password) and a lone Ctrl-C while it runs (it interrupts the
// command). The server enforces the same; the dock filters first so refused keys never leave.
import type { Shell } from '../protocol';
import { isMine } from './mine';

/** What a terminal takes from the keyboard. */
export type Typing = 'all' | 'interrupt' | 'none';

/** The hint shown (once) when the user types into one of the agent's shells. */
export const READ_ONLY_HINT = "The agent's shell. Use + for your own terminal.";

/** The tooltip of a read-only tab. */
export const READ_ONLY_TITLE = "Read-only: the agent's shell. You can type while one of its commands waits for input.";

/** What `shell`'s terminal takes now. */
export function typing(shell: Pick<Shell, 'owner' | 'state'>): Typing {
  if (isMine(shell)) return 'all';
  switch (shell.state.state) {
    case 'waiting_input':
      return 'all';
    case 'running':
      return 'interrupt';
    default:
      return 'none';
  }
}

/** Whether a terminal that takes `t` takes `data`. */
export function admits(t: Typing, data: string | Uint8Array): boolean {
  if (t === 'all') return true;
  if (t === 'none' || data.length === 0) return false;
  return typeof data === 'string' ? [...data].every((c) => c === '\x03') : data.every((b) => b === 3);
}
