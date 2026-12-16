import { expect, test } from '@playwright/test';
import { lastReply, login, newSession, settled, step, toolCalls } from './helpers';

// A session runs pi in the agent's VM with its builtin tools, in the session's own directory.
// Its command waits while the test script restarts the agent daemon and then the controller: the
// run survives (pi keeps running under its detached supervisor), the command runs once, and the
// reply arrives.
test('a session runs a command in its directory across agent daemon and controller restarts', async ({ page }) => {
  await login(page, 'Laptop');
  await newSession(page, { name: 'build', prompt: 'Build it' });
  const build = toolCalls(page, '# build');
  await expect(build).toHaveClass(/s-running/);
  await step('restart');
  await expect(build).toHaveClass(/s-completed/, { timeout: 120_000 });
  await expect(lastReply(page)).toHaveText('Built.');
  await settled(page);
});
