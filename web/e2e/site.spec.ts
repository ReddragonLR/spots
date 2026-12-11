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

test('the install script matches the README, and Copy copies it', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  const readme = readFileSync(repo('README.md'), 'utf8');
  const script = readme.split('\n## Install\n')[1].match(/```sh\n([\s\S]*?)\n```/)![1];

  await serve(page);
  expect(await page.locator('#install-script').textContent()).toBe(script);
  await page.getByRole('button', { name: 'Copy' }).click();
  await expect(page.getByRole('status')).toHaveText('Copied');
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(script);
});
