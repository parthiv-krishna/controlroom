import { readFileSync } from 'node:fs';
import { expect, test } from '@playwright/test';
import { choose, closeSettings, env, header, lastReply, login, newSession, settled } from './helpers';

// Settings › Models with the accounts service: the agent declares the account `mock`, which
// nothing provides yet, so it has no models. A custom gateway `mock` to the mock model is added
// here with its key and tested (through the same route and rules as the agent's requests); the
// controller pushes the agent's new configuration, so the agent's own pi lists the gateway's
// model, which becomes the default; a new session answers through the agent's egress, which
// injects the key (the test script checks the agent never sees it). Later scenarios use it.
test('a key added in Settings › Models reaches the agent, and a session runs on it', async ({ page }) => {
  const key = readFileSync(env('E2E_MODEL_KEY_FILE'), 'utf8').trim();
  await login(page, 'Laptop');
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('tab', { name: 'Models' }).click();
  const defaults = settings.locator('[data-defaults]');
  await defaults.getByRole('button', { name: 'Default model', exact: true }).waitFor();

  await settings.getByRole('button', { name: '+ Gateway' }).click();
  const form = settings.getByRole('group', { name: 'New gateway' });
  await form.getByLabel('Gateway name').fill('mock');
  await form.getByLabel('Gateway base URL').fill('http://127.0.0.1:4000/v1');
  await form.getByLabel('Gateway models').fill('mock-model');
  await form.getByLabel('Gateway API key').fill(key);
  await form.getByRole('button', { name: 'Save gateway' }).click();
  const row = settings.locator('[data-provider="mock"]');
  await expect(row.locator('[data-status]')).toHaveText(`key set …${key.slice(-4)}`);
  await expect(row).toHaveAttribute('title', /added .* by Laptop/);
  await row.getByRole('button', { name: 'Test mock' }).click();
  await expect(row.locator('[data-status]')).toHaveText('ok');
  await expect(row).toHaveAttribute('title', /Test ok .*: HTTP 200 OK/);

  // The agent's pi offers the gateway's model now.
  await choose(defaults, 'Default provider', 'mock');
  await choose(defaults, 'Default model', 'mock-model');
  await expect(settings.getByText(/^Models unavailable/)).toHaveCount(0);
  await closeSettings(page);

  await newSession(page, { name: 'ui-key', prompt: 'Which key?' });
  await expect(lastReply(page)).toHaveText('Answered through the egress.');
  await settled(page);
  await expect(header(page).getByRole('button', { name: 'Model', exact: true })).toHaveText(/mock-model/);
});
