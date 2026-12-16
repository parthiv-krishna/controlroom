// A terminal stream (spec §22): one attached terminal in an agent's VM. The transport opens it
// (Transport.openTerminal): a WebSocket in production (socket.ts), a scripted fake shell in the
// fixture build (fixture.ts).
import type { AgentId, TerminalId } from '../protocol';

/** Which terminal: one of an agent's. */
export interface TerminalTarget {
  agent: AgentId;
  id: TerminalId;
}

/** Where the stream is. */
export type LinkStatus =
  | { state: 'connecting' }
  /** Attached: output flows and typing goes through. */
  | { state: 'live' }
  /** The server can't reach the agent; output resumes (replayed) when it's back. */
  | { state: 'detached'; reason: string }
  /** The socket dropped; reconnecting (with a fresh replay). */
  | { state: 'offline' }
  /** The terminal ended (its shell exited, it was closed, its agent stopped). */
  | { state: 'ended'; reason: string }
  /** The login is gone. */
  | { state: 'signed_out' };

export interface TerminalHandlers {
  /** Clear the terminal: a replay of its recent output follows. */
  reset(): void;
  /** Terminal output (may split escape sequences and UTF-8 characters). */
  output(data: Uint8Array): void;
  status(status: LinkStatus): void;
}

export interface TerminalLink {
  /** Types into the terminal (dropped unless live). */
  input(data: string | Uint8Array): void;
  /** The terminal's size; sent again after every reconnect. */
  resize(cols: number, rows: number): void;
  close(): void;
}
