// Real pi with @controlroom/pi against a fake agent daemon and a scripted mock model (opt-in,
// like an #[ignore] test: it needs pi). pi keeps its builtin tools beside the extension's, and
// the model drives both: a builtin read in pi's cwd and a todo call that reaches the daemon.
//
//   CONTROLROOM_TEST_PI=$(command -v pi) node --experimental-strip-types --test test/real-pi.e2e.ts

import assert from 'node:assert/strict';
import { type ChildProcess, spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { after, before, test } from 'node:test';

import { FakeDaemon, todo } from './fake-daemon.ts';
import { MockModel, type ModelRequest } from './real-pi/mock-model.ts';

const PI = process.env.CONTROLROOM_TEST_PI;
const EXTENSION = join(import.meta.dirname, '..', 'src', 'index.ts');

let root: string;
let daemon: FakeDaemon;
let model: MockModel;
let pi: Pi;

/** pi in RPC mode: commands in, events out. */
class Pi {
  readonly events: Record<string, unknown>[] = [];
  #child: ChildProcess;
  #waiters: (() => void)[] = [];
  #nextId = 1;

  constructor(args: string[], env: Record<string, string>, cwd: string) {
    this.#child = spawn(PI!, args, { cwd, env, stdio: ['pipe', 'pipe', 'inherit'] });
    createInterface({ input: this.#child.stdout! }).on('line', (line) => {
      try {
        this.events.push(JSON.parse(line));
      } catch {
        return;
      }
      for (const wake of this.#waiters.splice(0)) wake();
    });
  }

  send(command: Record<string, unknown>): void {
    this.#child.stdin!.write(JSON.stringify({ id: `c${this.#nextId++}`, ...command }) + '\n');
  }

  /** Resolves with the first event (after `from`) matching `match`. */
  async next(match: (e: Record<string, unknown>) => boolean, from = 0): Promise<Record<string, unknown>> {
    for (;;) {
      const found = this.events.slice(from).find(match);
      if (found) return found;
      await new Promise<void>((resolve) => this.#waiters.push(resolve));
    }
  }

  stop(): void {
    this.#child.kill('SIGKILL');
  }
}

/** A tool result pi sent the model, as text. */
function toolResult(request: ModelRequest, id: string): string {
  const message = request.messages.find((m) => m.role === 'tool' && m.tool_call_id === id);
  assert.ok(message, `no result for ${id}`);
  const content = message.content;
  return typeof content === 'string' ? content : JSON.stringify(content);
}

before(async () => {
  if (!PI) return;
  root = mkdtempSync(join(tmpdir(), 'cr-real-pi-'));
  const work = join(root, 'work');
  mkdirSync(join(work, 'src'), { recursive: true });
  writeFileSync(join(work, 'src', 'main.rs'), 'fn main() {\n    println!("hello");\n}\n');

  daemon = await FakeDaemon.start();
  daemon.handlers.set('todo.add', (p) => ({ result: { todos: (p.texts as string[]).map((t, i) => todo(`T${i + 1}`, t)) } }));
  model = await MockModel.start([
    {
      tools: [
        { id: 'r1', name: 'read', args: { path: 'src/main.rs' } },
        { id: 't1', name: 'todo', args: { action: 'add', items: ['ship the greeting'] } },
      ],
    },
    { text: 'Done.' },
  ]);

  const agent = join(root, 'agent');
  mkdirSync(agent);
  const cost = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 };
  const models = { id: 'mock-model', name: 'Mock', input: ['text'], contextWindow: 128000, maxTokens: 4096, cost };
  writeFileSync(
    join(agent, 'models.json'),
    JSON.stringify({ providers: { mock: { baseUrl: model.baseUrl, api: 'openai-completions', apiKey: 'sk-fake-test-key', models: [models] } } }),
  );
  writeFileSync(join(agent, 'settings.json'), JSON.stringify({ defaultProvider: 'mock', defaultModel: 'mock-model', quietStartup: true }));
  mkdirSync(join(root, 'pihome'));
  const env = {
    PATH: process.env.PATH ?? '/usr/bin:/bin',
    HOME: join(root, 'pihome'),
    PI_CODING_AGENT_DIR: agent,
    PI_OFFLINE: '1',
    PI_TELEMETRY: '0',
    PI_SKIP_VERSION_CHECK: '1',
    CONTROLROOM_SESSION_ID: 'S',
    CONTROLROOM_AGENT_SOCKET: daemon.socket,
    CONTROLROOM_AGENT_TOKEN: daemon.token,
  };
  const args = ['--mode', 'rpc', '--no-session', '--no-themes', '--no-extensions', '-e', EXTENSION];
  pi = new Pi(args, env, work);
});

after(async () => {
  if (!PI) return;
  pi?.stop();
  await model?.stop();
  await daemon?.stop();
  rmSync(root, { recursive: true, force: true });
});

test("real pi runs its builtin tools and controlroom's", { skip: !PI && 'set CONTROLROOM_TEST_PI to a pi 1.2.0 binary' }, async () => {
  pi.send({ type: 'prompt', message: 'Plan the greeting change.' });
  await pi.next((e) => e.type === 'agent_settled');
  await model.requestCount(2);
  const [first, afterTools] = model.requests;

  // The model sees pi's builtin tools and the extension's, once each.
  const tools = (first.tools ?? []).map((t) => t.function.name);
  for (const name of ['read', 'bash', 'edit', 'write', 'ask_user', 'todo', 'notify_user']) assert.ok(tools.includes(name), `${name} in ${tools}`);
  assert.equal(new Set(tools).size, tools.length);

  // The system prompt carries the controlroom section.
  const system = JSON.stringify(first.messages.filter((m) => m.role === 'system' || m.role === 'developer'));
  assert.match(system, /You run inside controlroom/);

  assert.match(toolResult(afterTools, 'r1'), /println!\("hello"\)/);
  assert.match(toolResult(afterTools, 't1'), /1\. \[pending\] ship the greeting \(id T1\)/);
  assert.deepEqual(daemon.paramsOf('todo.add'), [{ call_id: 't1', texts: ['ship the greeting'] }]);
});
