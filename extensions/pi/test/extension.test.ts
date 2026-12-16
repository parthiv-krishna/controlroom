import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';

import { activate, type BeforeAgentStart, widget } from '../src/extension.ts';
import { SECTION } from '../src/prompt.ts';
import type { TodoStatus } from '../src/protocol/TodoStatus.ts';
import { renderTodos } from '../src/tools.ts';
import { FakeDaemon, todo } from './fake-daemon.ts';
import { FakePi, started } from './fake-pi.ts';

let daemon: FakeDaemon;
before(async () => {
  daemon = await FakeDaemon.start();
});
after(() => daemon.stop());

test('outside controlroom nothing is registered', () => {
  const pi = new FakePi();
  assert.equal(activate(pi, {}), null);
  assert.equal(pi.tools.size, 0);
  assert.equal(pi.handlers.size, 0);
});

test("registers controlroom's tools", async () => {
  const pi = await started(daemon);
  assert.deepEqual([...pi.tools.keys()], ['ask_user', 'todo', 'notify_user']);
  await pi.fire('session_shutdown', {});
});

test('the system prompt gains the controlroom section', async () => {
  const pi = await started(daemon);
  const event = { systemPromptOptions: { sections: { other: 'x' } as Record<string, string> } } satisfies BeforeAgentStart;
  await pi.fire('before_agent_start', event);
  assert.equal(event.systemPromptOptions.sections.other, 'x');
  assert.match(event.systemPromptOptions.sections[SECTION], /ask_user/);
  assert.match(event.systemPromptOptions.sections[SECTION], /auto-continue/);
  await pi.fire('session_shutdown', {});
});

test('ask_user sends the questions and returns the id and the reminder', async () => {
  daemon.handlers.set('question.ask', () => ({ result: { question_id: 'question-1', reminder: 'Question sent; keep working.' } }));
  const pi = await started(daemon);
  const out = await pi.run('ask_user', { questions: [{ question: 'Which DB?', options: ['Postgres', { label: 'SQLite', description: 'embedded' }] }] }, { callId: 'tc-1' });
  assert.equal(out.text, 'Question question-1 sent. Question sent; keep working.');
  assert.deepEqual(daemon.paramsOf('question.ask').at(-1), {
    call_id: 'tc-1',
    questions: [{ text: 'Which DB?', options: [{ label: 'Postgres' }, { label: 'SQLite', description: 'embedded' }] }],
  });
  await pi.fire('session_shutdown', {});
});

test('ask_user withdraws, and reports an earlier answer', async () => {
  daemon.handlers.set('question.withdraw', (p) =>
    p.question_id === 'q-open' ? { result: { state: 'withdrawn', answer: null } } : { result: { state: 'answered', answer: { label: 'Postgres' } } },
  );
  const pi = await started(daemon);
  assert.equal((await pi.run('ask_user', { withdraw: 'q-open' })).text, 'Question q-open withdrawn.');
  assert.match((await pi.run('ask_user', { withdraw: 'q-done' })).text, /already answered \(answer: Postgres\)/);
  await assert.rejects(pi.run('ask_user', {}), /at least one question/);
  await pi.fire('session_shutdown', {});
});

test('todo actions map onto the agent API, numbers resolve to ids', async () => {
  let list = [todo('T1', 'write tests'), todo('T2', 'ship')];
  daemon.handlers.set('todo.list', () => ({ result: { todos: list } }));
  daemon.handlers.set('todo.add', (p) => {
    list = [...list, ...(p.texts as string[]).map((t, i) => todo(`N${i}`, t))];
    return { result: { todos: list } };
  });
  daemon.handlers.set('todo.update', (p) => {
    list = list.map((t) => (t.id === p.todo_id ? { ...t, status: (p.status as TodoStatus) ?? t.status, reason: (p.reason as string) ?? null } : t));
    return { result: { todos: list } };
  });
  const pi = await started(daemon);
  assert.match((await pi.run('todo', { action: 'add', items: ['docs'] })).text, /3\. \[pending\] docs \(id N0\)/);
  await pi.run('todo', { action: 'complete', id: 2 }, { callId: 'tc-2' });
  assert.deepEqual(daemon.paramsOf('todo.update').at(-1), { call_id: 'tc-2', todo_id: 'T2', status: 'done' });
  await pi.run('todo', { action: 'block', id: 'T1', reason: 'needs a key' });
  assert.equal(list[0].status, 'blocked');
  await assert.rejects(pi.run('todo', { action: 'block', id: 'T1' }), /needs a reason/);
  await assert.rejects(pi.run('todo', { action: 'complete', id: 9 }), /no todo #9/);
  const listed = await pi.run('todo', { action: 'list' });
  assert.equal(listed.text, renderTodos(list));
  await pi.fire('session_shutdown', {});
});

test('notify_user posts a notice', async () => {
  daemon.handlers.set('notify', () => ({ result: {} }));
  const pi = await started(daemon);
  assert.equal((await pi.run('notify_user', { text: 'Deployed to staging', level: 'warning' }, { callId: 'tc-n' })).text, 'Notice shown to the user.');
  assert.deepEqual(daemon.paramsOf('notify').at(-1), { call_id: 'tc-n', text: 'Deployed to staging', level: 'warning' });
  await pi.fire('session_shutdown', {});
});

test('the terminal widget summarizes the state', () => {
  const ac = { status: 'stalled' as const, reason: '3 runs without progress', runs_used: 4, budget: 10 };
  assert.equal(widget({ todos: [], questions: [], auto_continue: { ...ac, status: 'on' } }), undefined);
  assert.deepEqual(widget({ todos: [todo('a', 'x', 'done'), todo('b', 'y'), todo('c', 'z', 'skipped')], questions: [{} as never], auto_continue: ac }), [
    'controlroom: todo 1/2 · 1 open question · auto-continue stalled',
  ]);
});
