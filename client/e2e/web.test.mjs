import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { extname } from 'node:path';
import { test } from 'node:test';
import { chromium } from 'playwright';

const root = new URL('../app/build/web/', import.meta.url);
const types = {
  '.html': 'text/html',
  '.js': 'text/javascript',
  '.json': 'application/json',
  '.wasm': 'application/wasm',
};

test('c0_03 web console loads', async (t) => {
  let bearer;
  const server = createServer(async (req, res) => {
    const path = new URL(req.url, 'http://localhost').pathname;
    if (path === '/mcp') {
      // The browser test only needs an authentication failure.
      bearer = req.headers.authorization;
      res.writeHead(401).end();
      return;
    }
    const file = new URL(path === '/' ? 'index.html' : '.' + path, root);
    try {
      const body = await readFile(file);
      res.setHeader('Content-Type', types[extname(file.pathname)] ??
        'application/octet-stream');
      res.end(body);
    } catch {
      res.writeHead(404).end();
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => server.close());

  const browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL });
  t.after(() => browser.close());
  const page = await browser.newPage({ locale: 'en-US' });
  const origin = 'http://127.0.0.1:' + server.address().port;
  await page.route('**/*', route => route.request().url().startsWith(origin + '/')
    ? route.continue() : route.abort());
  page.on('pageerror', error => t.diagnostic(error.message));
  const response = await page.goto(origin);
  if (!response.ok()) throw new Error('Build the web console before running this test');
  // MaterialApp sets this from the English ARB after Flutter starts.
  await page.waitForFunction(() => document.title === 'Octavia web console');
  await page.locator('flt-semantics-placeholder').evaluate(el => el.click());
  page.setDefaultTimeout(5000);
  const button = name => page.getByRole('button', { name, exact: true });
  const add = button('Add server');
  const save = button('Save');
  async function type(name, value) {
    await page.getByRole('textbox', { name }).click();
    await page.waitForFunction(
      label => document.activeElement?.getAttribute('aria-label') === label, name);

    await page.keyboard.press('Control+a');
    await page.keyboard.type(value);
  }
  await t.test('c2_01 empty list and invalid server', async () => {
    await page.getByText('No servers yet').waitFor();
    await add.click();
    await type('Server address', 'http://example.org:1234');
    await save.click();
    await page.getByText(/Use https/).waitFor();
    await button('Cancel').click();
  });
  // Use the local 401 stub for one card and block the four remote addresses.
  await t.test('c2_03 commercial edition message at five servers', async () => {
    for (let i = 0; i < 5; i++) {
      await add.click();
      await type('Display name', 'Engine ' + i);
      await type('Server address', i === 0 ? origin : 'https://engine' + i + '.example:443');
      await type('Token', 'session-only-secret');
      await save.click();
      await save.waitFor({ state: 'hidden' });
    }
    await page.getByText(/commercial edition/).waitFor();
    assert.equal(await add.isDisabled(), true);
    assert.equal(bearer, 'Bearer session-only-secret');
    const stored = await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]));
    assert.ok(stored.includes('Engine 4'));
    assert.ok(!stored.includes('session-only-secret'));
    bearer = undefined;
    await page.reload();
    await page.locator('flt-semantics-placeholder').evaluate(el => el.click());
    await page.getByText(/commercial edition/).waitFor();
    await page.getByRole('group', { name: /Authentication failed/ }).nth(4).waitFor();
    assert.equal(bearer, undefined);
  });
});
