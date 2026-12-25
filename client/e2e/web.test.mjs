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
  const server = createServer(async (req, res) => {
    const path = new URL(req.url, 'http://localhost').pathname;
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
});
