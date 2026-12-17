// A mocked controlroom server for the real WebSocket transport (`?ws`): it answers every call from
// the committed fixture and records it, can hold methods unanswered, refuse connections and drop
// the current one, and sends state changes.
import type { Page, WebSocketRoute } from '@playwright/test';
import fixture from '../fixtures/controlroom.json' with { type: 'json' };

interface Call {
  id: number;
  method: string;
  params: Record<string, unknown>;
  /** The connection it came on, from 0. */
  socket: number;
}

const EMPTY_DETAIL = { agent_sessions: [], queue: [], todos: [], auto_continue: { status: 'off', reason: null, runs_used: 0, budget: 0 }, peers: [] };

/**
 * The web server's side of `auth/session` and `api/ws`, answering from the committed fixture (its
 * state snapshot, or `snapshot`).
 */
export class Server {
  readonly sockets: WebSocketRoute[] = [];
  readonly calls: Call[] = [];
  /** Methods left unanswered (in flight). */
  held = new Set<string>();
  /** Whether `auth/session` answers (a down server refuses the connection). */
  up = true;
  /** Connection attempts refused while down. */
  refused = 0;
  private subs = 0;
  /** The current connection's state feed and its last revision. */
  private stateSub = '';
  private rev = fixture.cursor.rev;

  constructor(private readonly snapshot: unknown = fixture.snapshot) {}

  async install(page: Page): Promise<void> {
    await page.route('**/auth/session', (route) => {
      if (this.up) return route.fulfill({ json: { csrf_token: 'c1' } });
      this.refused++;
      return route.abort('connectionrefused');
    });
    await page.routeWebSocket(/\/api\/ws$/, (ws) => {
      const socket = this.sockets.push(ws) - 1;
      ws.onMessage((raw) => {
        const msg = JSON.parse(String(raw)) as Omit<Call, 'socket'>;
        this.calls.push({ ...msg, socket });
        if (!this.held.has(msg.method)) ws.send(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: this.result(msg) }));
      });
    });
  }

  /** The methods of the calls on connection `socket`. */
  methods(socket: number): string[] {
    return this.calls.filter((c) => c.socket === socket).map((c) => c.method);
  }

  /** Sends state changes (bodies without their revision) on the current connection's state feed. */
  emitState(changes: object[]): void {
    const params = { subscription_id: this.stateSub, changes: changes.map((c) => ({ ...c, rev: ++this.rev })) };
    void this.sockets.at(-1)?.send(JSON.stringify({ jsonrpc: '2.0', method: 'state.events', params }));
  }

  /** Drops the current connection, as a network change or the OS does. */
  drop(): void {
    void this.sockets.at(-1)?.close();
  }

  private result(msg: Omit<Call, 'socket'>): unknown {
    const responses = fixture.responses as Record<string, unknown>;
    switch (msg.method) {
      case 'hello':
        return fixture.hello;
      case 'state.subscribe':
        this.stateSub = `state-${++this.subs}`;
        this.rev = fixture.cursor.rev;
        return { subscription_id: this.stateSub, cursor: fixture.cursor, snapshot: this.snapshot };
      case 'session.subscribe': {
        const details = fixture.details as Record<string, unknown>;
        return { subscription_id: `session-${++this.subs}`, head_seq: 0, detail: details[msg.params.id as string] ?? EMPTY_DETAIL };
      }
      default:
        return responses[msg.method] ?? {};
    }
  }
}
