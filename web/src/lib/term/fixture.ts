// Terminals for the fixture build (development and the Playwright smoke tests): the agents'
// terminal lists (`terminal.open|list|close`, named as the agent daemon names them) and a tiny
// scripted shell per stream. The shell echoes typing line by line and knows `pwd`, `id -un` and
// `stty size`; everything it printed is replayed when a stream attaches again. Every input is
// recorded for the tests, and `drop` plays a lost link.
import type { Terminal, TerminalId, UiMethod } from '../protocol';
import type { LinkStatus, TerminalHandlers, TerminalLink, TerminalTarget } from './link';

/** What the fixture recorded of one stream. */
export interface FixtureTerminalLog {
  target: TerminalTarget;
  inputs: string[];
  closed: boolean;
}

interface FakeTerminal {
  agent: string;
  terminal: Terminal;
  /** Everything it printed: the replay. */
  screen: string;
  /** The attached streams. */
  shells: Set<FakeShell>;
  /** Closed. */
  gone: boolean;
}

export class FixtureTerminals {
  readonly log: FixtureTerminalLog[] = [];
  private readonly terminals = new Map<TerminalId, FakeTerminal>();
  private next = 0;

  /** Answers a `terminal.*` call; `undefined` for any other method. */
  call(method: UiMethod, params: unknown): unknown {
    const p = params as { agent: string; id?: TerminalId; cwd?: string | null; name?: string | null };
    switch (method) {
      case 'terminal.list':
        return { terminals: [...this.terminals.values()].filter((t) => t.agent === p.agent).map((t) => t.terminal) };
      case 'terminal.open': {
        const cwd = p.cwd ?? '~';
        const name = p.name || (cwd.split('/').pop() ?? cwd);
        const taken = new Set([...this.terminals.values()].filter((t) => t.agent === p.agent).map((t) => t.terminal.name));
        let unique = name;
        for (let n = 2; taken.has(unique); n++) unique = `${name}-${n}`;
        const terminal: Terminal = { id: `01JAT${String(++this.next).padStart(21, '0')}`, name: unique, cwd, created_at: Date.now() };
        this.terminals.set(terminal.id, { agent: p.agent, terminal, screen: '', shells: new Set(), gone: false });
        return terminal;
      }
      case 'terminal.close': {
        const t = p.id ? this.terminals.get(p.id) : undefined;
        if (t) {
          this.terminals.delete(t.terminal.id);
          t.gone = true;
          for (const shell of t.shells) shell.end('the shell ended by signal 1');
        }
        return {};
      }
      default:
        return undefined;
    }
  }

  /** A stream to a terminal; one the fixture doesn't have ends at once. */
  open(target: TerminalTarget, handlers: TerminalHandlers): TerminalLink {
    const entry: FixtureTerminalLog = { target, inputs: [], closed: false };
    this.log.push(entry);
    return new FakeShell(entry, handlers, this.terminals.get(target.id));
  }

  /** Plays a lost link on every stream of terminal `id`: they reconnect and replay. */
  drop(id: TerminalId): void {
    for (const shell of this.terminals.get(id)?.shells ?? []) shell.drop();
  }
}

class FakeShell implements TerminalLink {
  private readonly encoder = new TextEncoder();
  private line = '';
  private size: [number, number] = [80, 24];

  constructor(
    private readonly entry: FixtureTerminalLog,
    private readonly h: TerminalHandlers,
    private readonly terminal: FakeTerminal | undefined,
  ) {
    this.attach();
  }

  private get prompt(): string {
    return `\x1b[1;32magent@${this.entry.target.agent}\x1b[0m:\x1b[1;34m${this.terminal?.terminal.cwd ?? '~'}\x1b[0m$ `;
  }

  private write(text: string): void {
    if (!this.terminal) return;
    this.terminal.screen += text;
    for (const shell of this.terminal.shells) shell.h.output(this.encoder.encode(text));
  }

  private status(s: LinkStatus): void {
    this.h.status(s);
  }

  private attach(): void {
    this.status({ state: 'connecting' });
    queueMicrotask(() => {
      if (this.entry.closed) return;
      const t = this.terminal;
      if (!t || t.gone) return this.status({ state: 'ended', reason: 'the terminal is gone' });
      t.shells.add(this);
      this.h.reset();
      this.status({ state: 'live' });
      if (t.screen === '') this.write(this.prompt);
      else this.h.output(this.encoder.encode(t.screen));
    });
  }

  /** The link drops: detached, then attached again with the replay. */
  drop(): void {
    this.terminal?.shells.delete(this);
    this.status({ state: 'detached', reason: "agent-alpha can't be reached" });
    setTimeout(() => this.attach(), 50);
  }

  /** The terminal ended. */
  end(reason: string): void {
    this.terminal?.shells.delete(this);
    this.status({ state: 'ended', reason });
  }

  input(data: string | Uint8Array): void {
    const text = typeof data === 'string' ? data : new TextDecoder().decode(data);
    this.entry.inputs.push(text);
    for (const ch of text) this.key(ch);
  }

  private key(ch: string): void {
    if (ch === '\r') return this.enter();
    if (ch === '\x03') {
      this.line = '';
      return this.write(`^C\r\n${this.prompt}`);
    }
    if (ch === '\x7f') {
      if (this.line) this.write('\b \b');
      this.line = this.line.slice(0, -1);
      return;
    }
    if (ch < ' ') return;
    this.line += ch;
    this.write(ch);
  }

  private enter(): void {
    const line = this.line.trim();
    this.line = '';
    this.write('\r\n');
    const cwd = this.terminal?.terminal.cwd ?? '~';
    if (line === 'pwd') this.write(`${cwd.replace(/^~/, '/home/agent')}\r\n`);
    else if (line === 'id -un') this.write('agent\r\n');
    else if (line === 'stty size') this.write(`${this.size[1]} ${this.size[0]}\r\n`);
    else if (line) this.write(`${line.split(' ')[0]}: ran in the fixture\r\n`);
    this.write(this.prompt);
  }

  resize(cols: number, rows: number): void {
    this.size = [cols, rows];
  }

  close(): void {
    this.entry.closed = true;
    this.terminal?.shells.delete(this);
  }
}
