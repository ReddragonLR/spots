import { expect, test } from '@playwright/test';

// A container listens beyond loopback, so `just docker-test` gives it a long token.
const TOKEN = process.env.SPOTS_E2E_TOKEN ?? 'e2e-token';

test('API needs the token; the bearer header works', async ({ request }) => {
  expect((await request.get('/api/session')).status()).toBe(401);
  const res = await request.get('/api/session', { headers: { Authorization: `Bearer ${TOKEN}` } });
  expect(res.status()).toBe(204);
});

test('requests for a foreign Host are refused', async ({ request }) => {
  const res = await request.get('/healthz', { headers: { Host: 'evil.example' } });
  expect(res.status()).toBe(421);
});

test('board pages fall back to index.html; missing files 404', async ({ request }) => {
  const page = await request.get('/issues/SHO-1');
  expect(page.status()).toBe(200);
  expect(await page.text()).toContain('<div id="root">');
  expect((await request.get('/assets/missing.js')).status()).toBe(404);
});

test('a wrong token is refused at the sign-in form', async ({ page }) => {
  await page.goto('/');
  await page.getByLabel('Access token').fill('wrong');
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByRole('alert')).toHaveText('That token was not accepted.');
  await expect(page.getByRole('navigation', { name: 'Main' })).toHaveCount(0);
});

test('the right token at the sign-in form opens the board', async ({ page }) => {
  await page.goto('/');
  await page.getByLabel('Access token').fill(TOKEN);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByRole('navigation', { name: 'Main' })).toContainText('Projects');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('All issues');
});

test('the `spots open` link signs in and the session survives a reload', async ({ page }) => {
  await page.goto(`/auth?token=${TOKEN}`);
  await expect(page).toHaveURL('/');
  await page.reload();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('All issues');
});
