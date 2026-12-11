/// <reference types="node" />
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { expect, type Page, test } from '@playwright/test';

// The website in docs/, served the way GitHub Pages serves it, without a server or the network.

const SITE = 'https://reddragonlr.github.io/spots/';
const repo = (p: string) => fileURLToPath(new URL(`../../${p}`, import.meta.url));

/** Serves docs/ at the site's address; returns every request for anything else, which is refused. */
async function serve(page: Page) {
  const outside: string[] = [];
  await page.route('**/*', (route) => {
    const url = route.request().url();
    if (!url.startsWith(SITE)) {
      outside.push(url);
      return route.abort();
    }
    const file = repo(`docs/${new URL(url).pathname.slice('/spots/'.length) || 'index.html'}`);
    return existsSync(file) ? route.fulfill({ path: file }) : route.fulfill({ status: 404 });
  });
  await page.goto(SITE);
  return outside;
}

test('the website shows the board and loads nothing from anywhere else', async ({ page }) => {
  const outside = await serve(page);
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('A task board your agents can read.');

  for (const img of await page.getByRole('img').all()) {
    await img.scrollIntoViewIfNeeded();
    await expect.poll(() => img.evaluate((i: HTMLImageElement) => i.complete && i.naturalWidth > 0)).toBe(true);
  }
  const fonts = await page.evaluate(async () => {
    await document.fonts.ready;
    return [...document.fonts].map((f) => f.status);
  });
  expect(fonts).toEqual(['loaded']);

  for (const href of await page.locator('a[href^="#"]').evaluateAll((as) => as.map((a) => a.getAttribute('href')!))) {
    await expect(page.locator(href), `${href} goes somewhere`).toHaveCount(1);
  }
  expect(outside).toEqual([]);
});

/** The first code block in the README after `heading`. */
/** The nth code block under a README heading. */
function readmeBlock(heading: string, n = 0) {
  const section = readFileSync(repo('README.md'), 'utf8').split(`\n${heading}\n`)[1].split('\n## ')[0];
  return [...section.matchAll(/```\w*\n([\s\S]*?)\n```/g)][n][1];
}

test('the install steps match the README, and Copy copies them', async ({ page }) => {
  // A stand-in clipboard: the real one may be the machine's, shared with whoever is using it.
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: async (text: string) => void ((window as unknown as { copied: string }).copied = text) },
    });
  });
  await serve(page);
  for (const [id, heading, n] of [
    ['brew-install', '## Install', 0],
    ['install-script', '## Install', 1],
    ['plugin-install', '### Claude Code', 0],
    ['desktop-config', '### Claude Desktop', 0],
  ] as const) {
    expect(await page.locator(`#${id}`).textContent(), id).toBe(readmeBlock(heading, n));
  }

  const script = readmeBlock('## Install', 1);
  await page.locator('button[data-copy="install-script"]').click();
  await expect(page.getByRole('status')).toHaveText('Copied');
  expect(await page.evaluate(() => (window as unknown as { copied: string }).copied)).toBe(script);

  // The script that line pipes into sh is this site's own docs/install.sh.
  expect(script).toContain(`${SITE}install.sh`);
  const served = await page.evaluate(async () => (await fetch('install.sh')).text());
  expect(served).toBe(readFileSync(repo('docs/install.sh'), 'utf8'));
});

test('the website tells people about the Claude plugin, and neither it nor the README mentions Linear', async ({ page }) => {
  for (const file of ['docs/index.html', 'README.md']) expect(readFileSync(repo(file), 'utf8'), file).not.toMatch(/linear/i);
  await serve(page);
  const claude = page.getByRole('region', { name: 'Or skip the board and ask Claude' });
  await expect(claude).toContainText('Claude Code');
  await expect(claude).toContainText('Claude Desktop');
});
