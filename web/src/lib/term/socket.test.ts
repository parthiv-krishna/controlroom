import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LinkStatus, TerminalHandlers } from './link';
import { CLOSE_UNAUTHENTICATED, openTerminalSocket, terminalUrl } from './socket';

const ID = '01HZY3K6W8Q9X2V4N7B5C1D3EB';

class FakeSocket {
  static readonly OPEN = 1;
  static all: FakeSocket[] = [];
  readyState = 0;
  binaryType = '';
  sent: (string | Uint8Array)[] = [];
  closedWith: number | null = null;
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onclose: ((e: { code: number }) => void) | null = null;
  constructor(public url: string) {
    FakeSocket.all.push(this);
  }
  send(data: string | Uint8Array) {
    this.sent.push(data);
  }
  close(code: number) {
    this.closedWith = code;
  }
  /** The server side. */
  open() {
    this.readyState = FakeSocket.OPEN;
    this.onopen?.();
  }
  event(e: object) {
    this.onmessage?.({ data: JSON.stringify(e) });
  }
  output(text: string) {
    this.onmessage?.({ data: new TextEncoder().encode(text).buffer });
  }
  drop(code = 1006) {
    this.readyState = 3;
    this.onclose?.({ code });
  }
  get commands(): unknown[] {
    return this.sent.filter((s) => typeof s === 'string').map((s) => JSON.parse(s as string));
  }
  get typed(): string[] {
    return this.sent.filter((s) => typeof s !== 'string').map((s) => new TextDecoder().decode(s as Uint8Array));
  }
}
const last = () => FakeSocket.all[FakeSocket.all.length - 1];

function handlers() {
  const log = { resets: 0, output: '', status: [] as LinkStatus[] };
  const h: TerminalHandlers = {
    reset: () => log.resets++,
    output: (d) => (log.output += new TextDecoder().decode(d)),
    status: (s) => log.status.push(s),
  };
  return { h, log, state: () => log.status[log.status.length - 1]?.state };
}

const open = (h: TerminalHandlers) =>
  openTerminalSocket('http://h/app/', { agent: 'agent-alpha', id: ID }, h, {
    WebSocketImpl: FakeSocket as unknown as typeof WebSocket,
    minBackoffMs: 10,
    maxBackoffMs: 40,
  });

describe('terminal socket', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    FakeSocket.all = [];
  });
  afterEach(() => vi.useRealTimers());

  it("connects to the agent's terminal under the SPA root", () => {
    expect(terminalUrl('https://h/app/', { agent: 'agent-alpha', id: ID })).toBe(`wss://h/app/api/stream/terminal/agent-alpha/${ID}`);
    const { h } = handlers();
    open(h);
    expect(last().url).toBe(`ws://h/app/api/stream/terminal/agent-alpha/${ID}`);
    expect(last().binaryType).toBe('arraybuffer');
  });

  it('streams output, resets on a replay and types only while live', () => {
    const { h, log, state } = handlers();
    const link = open(h);
    expect(state()).toBe('connecting');
    link.resize(100, 30);
    last().open();
    expect(last().commands).toEqual([{ kind: 'resize', cols: 100, rows: 30 }]);
    link.input('early');
    last().event({ kind: 'attached', reset: true });
    expect(log.resets).toBe(1);
    expect(state()).toBe('live');
    last().output('$ ');
    link.input('ls\r');
    last().event({ kind: 'detached', reason: "agent-alpha can't be reached" });
    link.input('lost');
    last().event({ kind: 'attached', reset: true });
    last().event({ kind: 'bell' });
    expect(log.output).toBe('$ ');
    expect(last().typed).toEqual(['ls\r']);
    expect(log.status.map((s) => s.state)).toEqual(['connecting', 'live', 'detached', 'live']);
    expect(log.resets).toBe(2);
  });

  it('reconnects after a drop with backoff and sends the size again', async () => {
    const { h, state } = handlers();
    const link = open(h);
    last().open();
    link.resize(80, 24);
    last().drop();
    expect(state()).toBe('offline');
    expect(FakeSocket.all).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(10);
    expect(FakeSocket.all).toHaveLength(2);
    last().open();
    expect(last().commands).toEqual([{ kind: 'resize', cols: 80, rows: 24 }]);
    last().drop();
    await vi.advanceTimersByTimeAsync(10);
    expect(FakeSocket.all).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(10);
    expect(FakeSocket.all).toHaveLength(3);
  });

  it('reconnects at once when the page comes back, and close() stops listening', async () => {
    const wakes = new Set<() => void>();
    const { h, state } = handlers();
    const link = openTerminalSocket('http://h/app/', { agent: 'agent-alpha', id: ID }, h, {
      WebSocketImpl: FakeSocket as unknown as typeof WebSocket,
      minBackoffMs: 60_000,
      onWake: (wake) => {
        wakes.add(wake);
        return () => wakes.delete(wake);
      },
    });
    last().open();
    last().drop();
    expect(state()).toBe('offline');
    for (const wake of wakes) wake();
    expect(FakeSocket.all).toHaveLength(2);
    // Live: nothing to do.
    for (const wake of wakes) wake();
    expect(FakeSocket.all).toHaveLength(2);
    link.close();
    expect(wakes.size).toBe(0);
  });

  it('stops after ended or a sign-out, and close() ends it', async () => {
    const ended = handlers();
    open(ended.h);
    last().open();
    last().event({ kind: 'ended', reason: 'the shell exited' });
    last().drop(1000);
    expect(ended.log.status.at(-1)).toEqual({ state: 'ended', reason: 'the shell exited' });
    await vi.advanceTimersByTimeAsync(100);
    expect(FakeSocket.all).toHaveLength(1);

    const signedOut = handlers();
    open(signedOut.h);
    last().drop(CLOSE_UNAUTHENTICATED);
    expect(signedOut.state()).toBe('signed_out');
    await vi.advanceTimersByTimeAsync(100);
    expect(FakeSocket.all).toHaveLength(2);

    const link = open(handlers().h);
    const ws = last();
    link.close();
    expect(ws.closedWith).toBe(1000);
    ws.drop(1000);
    await vi.advanceTimersByTimeAsync(100);
    expect(FakeSocket.all).toHaveLength(3);
  });
});
