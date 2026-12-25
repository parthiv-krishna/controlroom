import { expect, test } from '@playwright/test';
import { choose, closeSettings, login, newSession, timeline } from './helpers';

// An expired ChatGPT sign-in that can't be refreshed (the test script put it into the accounts
// service; nothing on the test network answers a refresh). The agent declares the account, so
// its pi has the provider with a stand-in; a session on one of its models gets the egress's
// marked 503 for every request. The session shows the credential problem, pointing at Settings ›
// Models, and the agent is not restarted (no "Agent restarted" line, not "Can't reach the model
// provider"). The defaults go back to the mock model at the end.
test('an expired sign-in shows on the session as a credential problem, without a restart', async ({ page }) => {
  await login(page, 'Laptop');
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('tab', { name: 'Models' }).click();
  const codex = settings.locator('[data-provider="openai-codex"]');
  // Its refresh may have failed already.
  await expect(codex.locator('[data-status]')).toHaveText(/^(signed in|refresh failed)$/);
  const defaults = settings.locator('[data-defaults]');
  await choose(defaults, 'Default provider', 'ChatGPT (Codex)');
  await defaults.getByRole('button', { name: 'Default model', exact: true }).click();
  await defaults.getByRole('listbox', { name: 'Default model', exact: true }).getByRole('option').nth(1).click();
  await closeSettings(page);

  await newSession(page, { name: 'codex', prompt: 'Hello?' });
  // pi tries a few times (the egress answers 503), then the run fails.
  const attention = page.locator('[data-attention]');
  await expect(attention).toContainText(/needs attention|Turn failed/, { timeout: 180_000 });
  await attention.locator('.lead').click();
  const problem = attention.locator('[data-attention-item="credential"]');
  await expect(problem).toContainText('ChatGPT (Codex) sign-in needs attention');
  await expect(problem).toHaveAttribute('title', /openai-codex/);
  await expect(problem.getByRole('button', { name: /Open Settings › Models/ })).toBeVisible();
  // The guard here is the model-unreachable count: the session is younger than the heal
  // restart's minimum age, so no "Agent restarted" line could appear even if heal took the error
  // for an unreachable model. The runtime's heal tests cover an agent old enough for a restart.
  await expect(attention.locator('[data-model-unreachable]')).toHaveCount(0);
  await expect(timeline(page).getByText('Agent restarted: the model was unreachable')).toHaveCount(0);
  await page.keyboard.press('Escape');

  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await settings.getByRole('tab', { name: 'Models' }).click();
  await choose(defaults, 'Default provider', 'mock');
  await choose(defaults, 'Default model', 'mock-model');
  await closeSettings(page);
});
