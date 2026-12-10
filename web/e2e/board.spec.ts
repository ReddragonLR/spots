/// <reference types="node" />
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { type APIRequestContext, expect, type Page, test } from '@playwright/test';

// Tests run side by side against one daemon, so each makes its own project and scopes the board to it.

const TOKEN = 'e2e-token';
const auth = { Authorization: `Bearer ${TOKEN}` };
const uid = () => Math.random().toString(36).slice(2, 8).toUpperCase();

async function project(request: APIRequestContext) {
  const key = `P${uid()}`;
  const res = await request.post('/api/projects', { headers: auth, data: { name: `Project ${key}`, key } });
  expect(res.status()).toBe(201);
  return key;
}

async function issue(request: APIRequestContext, key: string, title: string, extra: object = {}) {
  const res = await request.post('/api/issues', { headers: auth, data: { title, projects: [key], ...extra } });
  expect(res.status()).toBe(201);
  return (await res.json()).id as string;
}

async function boardOrder(request: APIRequestContext, key: string) {
  const res = await request.get(`/api/issues?project=${key}&status=all&order=board`, { headers: auth });
  return ((await res.json()).issues as { id: string }[]).map((i) => i.id);
}

async function status(request: APIRequestContext, id: string) {
  return (await (await request.get(`/api/issues/${id}`, { headers: auth })).json()).status;
}

const repo = (p: string) => fileURLToPath(new URL(`../../${p}`, import.meta.url));
const ORCA = { SPOTS_ORCA_BIN: repo('tests/fake-orca'), FAKE_ORCA_STATE: repo('.e2e/orca.json') };

/** The CLI, as an agent would run it. */
function spots(actor: string, ...args: string[]) {
  return execFileSync(repo('target/debug/spots'), args, {
    env: { ...process.env, ...ORCA, SPOTS_URL: 'http://127.0.0.1:7788', SPOTS_TOKEN: TOKEN, SPOTS_ACTOR: actor },
    encoding: 'utf8',
  });
}

/** The fake Orca, as someone using Orca would. */
function orca(...args: string[]) {
  return JSON.parse(execFileSync(ORCA.SPOTS_ORCA_BIN, args, { env: { ...process.env, ...ORCA }, encoding: 'utf8' }));
}

async function open(page: Page, path: string) {
  await page.goto(`/auth?token=${TOKEN}`);
  await page.goto(path);
}

const column = (page: Page, name: string) => page.getByRole('region', { name });
const card = (page: Page, id: string) => page.locator(`[data-card="${id}"]`);

test('a new issue made from a column lands in it', async ({ page, request }) => {
  const key = await project(request);
  await open(page, `/p/${key}`);
  await page.getByRole('button', { name: 'New issue in In progress' }).click();
  const dialog = page.getByRole('dialog', { name: 'New issue' });
  await dialog.getByLabel('Title').fill('Wire up the board');
  await dialog.getByRole('button', { name: 'Create issue' }).click();
  await expect(dialog).toBeHidden();
  await expect(column(page, 'In progress').getByRole('link', { name: /Wire up the board/ })).toBeVisible();
  await expect(column(page, 'In progress').getByRole('link', { name: /Wire up the board/ })).toContainText(`${key}-1`);
});

test('dragging a card reorders a column and changes status', async ({ page, request }) => {
  const key = await project(request);
  const a = await issue(request, key, 'First');
  const b = await issue(request, key, 'Second');
  const c = await issue(request, key, 'Moving');
  await open(page, `/p/${key}`);

  // Onto the top half of the first card: it goes above it.
  await card(page, c).dragTo(card(page, a), { targetPosition: { x: 40, y: 4 } });
  await expect.poll(() => boardOrder(request, key)).toEqual([c, a, b]);

  await card(page, c).dragTo(column(page, 'In review'));
  await expect(column(page, 'In review').locator(`[data-card="${c}"]`)).toBeVisible();
  await expect.poll(() => status(request, c)).toBe('in_review');
});

test("an agent's CLI change shows up live, without a reload", async ({ page, request }) => {
  const key = await project(request);
  const id = await issue(request, key, 'Agent work');
  await open(page, `/p/${key}`);
  await expect(column(page, 'Todo').locator(`[data-card="${id}"]`)).toBeVisible();

  spots('claude', 'next', '-p', key, '--claim');

  const moved = column(page, 'In progress').locator(`[data-card="${id}"]`);
  await expect(moved).toBeVisible();
  await expect(moved.getByRole('img', { name: 'Assigned to claude' })).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: /claude/ })).toBeVisible();
});

test('search narrows the board and a saved view keeps the filter', async ({ page, request }) => {
  const key = await project(request);
  await issue(request, key, 'Rounding in checkout');
  await issue(request, key, 'Webhook retries');
  await open(page, `/p/${key}`);
  await expect(page.locator('[data-card]')).toHaveCount(2);

  await page.keyboard.press('/');
  await page.keyboard.type('round');
  await expect(page).toHaveURL(/q=round/);
  await expect(page.locator('[data-card]')).toHaveCount(1);

  const name = `Rounding ${uid()}`;
  await page.getByRole('button', { name: 'Save as view' }).click();
  await page.getByLabel('View name').fill(name);
  await page.getByRole('button', { name: 'Save view' }).click();

  await expect(page).toHaveURL(`/v/${encodeURIComponent(name)}`);
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(name);
  await expect(page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name })).toHaveAttribute('aria-current', 'page');
  await expect(page.locator('[data-card]')).toHaveCount(1);
});

test('the panel edits and blocks an issue, and renders agent markdown safely', async ({ page, request }) => {
  const key = await project(request);
  const first = await issue(request, key, 'Schema first');
  const id = await issue(request, key, 'Then the API', {
    description: 'Plan:\n\n- a **bold** step\n\n<img src=x onerror="window.pwned=1"> [bad](javascript:window.pwned=2) <script>window.pwned=3</script>',
  });
  await open(page, `/p/${key}`);
  await card(page, id).click();
  await expect(page).toHaveURL(new RegExp(`issue=${id}`));
  const panel = page.getByRole('complementary', { name: `Issue ${id}` });

  await expect(panel.locator('.markdown strong')).toHaveText('bold');
  const risky = await panel.locator('.markdown').evaluate(
    (el) =>
      [
        ...el.querySelectorAll('script'),
        ...[...el.querySelectorAll('*')]
          .flatMap((e) => [...e.attributes])
          .filter((a) => /^on/i.test(a.name) || /javascript:/i.test(a.value)),
      ].length,
  );
  expect(risky).toBe(0);
  expect(await page.evaluate(() => (window as { pwned?: number }).pwned)).toBeUndefined();

  await panel.getByLabel('Add blocker').fill(first);
  await panel.getByLabel('Add blocker').press('Enter');
  await expect(card(page, id).getByText('Blocked')).toBeVisible();
  await expect(panel.getByRole('region', { name: 'Blocked by' })).toContainText('Schema first');

  await panel.getByLabel('Title').fill('Then the public API');
  await panel.getByLabel('Title').press('Enter');
  await expect(card(page, id)).toContainText('Then the public API');

  await panel.getByLabel('Status').selectOption('done');
  await expect(column(page, 'Done').locator(`[data-card="${id}"]`)).toBeVisible();
});

test('the keyboard drives the board', async ({ page, request }) => {
  const key = await project(request);
  const id = await issue(request, key, 'Keyboard only');
  await open(page, `/p/${key}`);
  await card(page, id).waitFor();

  await page.keyboard.press('j');
  await expect(card(page, id)).toBeFocused();

  await page.keyboard.press('s');
  await page.getByRole('dialog', { name: `Change status of ${id}` }).getByRole('combobox').fill('review');
  await page.keyboard.press('Enter');
  await expect(column(page, 'In review').locator(`[data-card="${id}"]`)).toBeFocused();

  await page.keyboard.press('Enter');
  await expect(page.getByRole('complementary', { name: `Issue ${id}` })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('complementary')).toHaveCount(0);

  await page.keyboard.press('ControlOrMeta+k');
  await page.getByRole('dialog', { name: 'Type a command or an issue' }).getByRole('combobox').fill('new issue');
  await page.keyboard.press('Enter');
  await expect(page.getByRole('dialog', { name: 'New issue' })).toBeVisible();
});

test('Start in Orca launches an agent, and status follows both ways', async ({ page, request }) => {
  // The daemon's bridge brings in the fake Orca's one project, "demo" (DEM).
  const keys = async () => ((await (await request.get('/api/projects', { headers: auth })).json()).projects as { key: string }[]).map((p) => p.key);
  await expect.poll(keys).toContain('DEM');
  const title = `Orca work ${uid()}`;
  const id = await issue(request, 'DEM', title);
  await open(page, `/p/DEM?issue=${id}`);
  const section = page.getByRole('complementary', { name: `Issue ${id}` }).getByRole('region', { name: 'Orca' });

  await expect(section.getByLabel('Agent')).toHaveValue('claude');
  await section.getByLabel('Agent').selectOption('codex');
  await section.getByRole('button', { name: 'Start in Orca' }).click();
  await expect(section.getByRole('button', { name: 'Open in Orca' })).toBeVisible();
  await expect(section).toContainText('In progress');
  const moved = column(page, 'In progress').locator(`[data-card="${id}"]`);
  await expect(moved.getByText('In Orca')).toBeVisible();
  await expect(moved.getByRole('img', { name: 'Assigned to codex' })).toBeVisible();

  // What Spots asked Orca for.
  type Wt = { identity: { key: string }; displayName: string; projectId: string; agent: string; prompt: string; workspaceStatus: string };
  const worktree = () => (orca('fake', 'state').worktrees as Wt[]).find((w) => w.displayName.startsWith(`${id.toLowerCase()}-`))!;
  const wt = worktree();
  expect([wt.projectId, wt.agent]).toEqual(['github:spots-test/demo', 'codex']);
  expect(wt.prompt).toContain(`${id}: ${title}`);

  // Spots → Orca: moving it to review shows on Orca's board.
  await page.getByRole('button', { name: 'Close issue' }).click();
  await card(page, id).dragTo(column(page, 'In review'));
  await expect.poll(() => worktree().workspaceStatus).toBe('in-review');

  // Orca → Spots: someone completes it in Orca and links a PR; one bridge round brings it over.
  orca('fake', 'edit', `identity:${wt.identity.key}`, 'workspaceStatus=completed', 'linkedPR=21');
  spots('me', 'project', 'sync');
  await expect(column(page, 'Done').locator(`[data-card="${id}"]`)).toContainText('PR #21');
});
