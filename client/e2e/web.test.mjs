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

async function monitorServer(req, res) {
  if (req.method === 'GET') {
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    res.write(': connected\n\n');
    return;
  }
  if (req.method === 'DELETE') return res.writeHead(204).end();
  let body = '';
  for await (const chunk of req) body += chunk;
  const { id, method, params } = JSON.parse(body);
  if (id === undefined) return res.writeHead(202).end();
  const device = {
    id: 'Pump42', write: false, stats: { state: 'Online' },
    points: [{ id: 'p', name: 'Pressure', address: '1', type: 'float', scan: 'a', unit: 'kPa' }],
  };
  const args = params?.arguments ?? {};
  const now = Date.now() - 5000;
  const events = [
    { id: '1', ts: now, kind: 'Alarm', source: 'p', severity: 'Major',
      payload: { alarmId: 'p/H', action: 'transition', newState: 'Active', message: 'Alarm raised' } },
    { id: '2', ts: now - 7200000, kind: 'Alarm', source: 'p', severity: 'Major',
      payload: { alarmId: 'p/H', action: 'ack', newState: 'Acknowledged', message: 'Older alarm' } },
    { id: '3', ts: now, kind: 'Audit', source: 'Shift42', severity: 'Info',
      payload: { tool: 'alarm.ack', args: { id: 'p/H' }, result: 'ok' } },
  ];
  device.points[0].pipeline = [{ use: 'alarm', h: 30, severityH: 'Major', message: 'Pressure high' }];
  const tools = {
    'events.query': events.filter(e => (!args.kind || args.kind === e.kind)
      && e.ts >= args.from && e.ts < args.to),
    'history.query': [{ point: 'p', value: 37.5, ts: args.from, quality: 192 }],
    'node.info': { node: 'demo', version: '1', uptime: 1, dataDir: '/', configVersion: 1 },
    'config.validate': { valid: true },
    'config.history': [2, 1].map(version => ({
      version, author: 'WebEngineer', message: 'config.apply',
      time: { secs_since_epoch: 1700000000, nanos_since_epoch: 0 },
    })),
    'config.diff': args.from === 1 && args.to === 2
      ? { changes: [{ entity: 'Device', id: 'Pump42', kind: 'Added' }] } : undefined,
    'config.get': { version: 2, doc: { channels: [{ id: 'Line42', devices: [device] }] } },
    'device.list': [device],
    'device.get': device,
  };
  const resources = {
    'octavia://node/health': {
      engine: { rss: 1, cpu: 1, diskFree: 100 },
      stats: { devices: { Pump42: device.stats } },
    },
    'octavia://alarms/active': [{ id: 'p/H', state: 'Active', since: now, value: 37.5 }],
    'octavia://devices/Pump42/live?minIntervalMs=250': {
      p: { value: 37.5, ts: 1700000000000, quality: 192 },
    },
  };
  let result = {};
  if (method === 'initialize') result = { protocolVersion: params.protocolVersion };
  if (method === 'tools/call') result = { structuredContent: tools[params.name] };
  if (method === 'resources/read') {
    result = { contents: [{ text: JSON.stringify(resources[params.uri]) }] };
  }
  res.writeHead(200, { 'Content-Type': 'application/json', 'Mcp-Session-Id': 'test' });
  res.end(JSON.stringify({ jsonrpc: '2.0', id, result }));
}

test('c0_03 web console loads', async (t) => {
  let bearer;
  const server = createServer(async (req, res) => {
    const path = new URL(req.url, 'http://localhost').pathname;
    if (path === '/mcp') {
      if (req.headers.authorization === 'Bearer monitor') return monitorServer(req, res);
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
    // Flutter replaces the semantics node with an input on focus.
    await page.getByRole('textbox', { name }).click();
    const input = page.locator('input:focus, textarea:focus').and(
      page.getByLabel(name, { exact: true }));
    await input.waitFor();
    // Let the initial editing state arrive before entering the text.
    await page.evaluate(() => new Promise(resolve =>
      requestAnimationFrame(() => requestAnimationFrame(resolve))));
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
  await t.test('c3_01 open monitor, channel, device and point table', async () => {
    await page.evaluate(() => localStorage.clear());
    await page.reload();
    await page.locator('flt-semantics-placeholder').evaluate(el => el.click());
    await add.click();
    await type('Display name', 'Demo');
    await type('Server address', origin);
    await type('Token', 'monitor');
    await save.click();
    await page.getByRole('group', { name: /Demo.*Online/s }).click();
    await page.getByText(/Line42/).waitFor();
    await page.getByText(/Pump42/).click();
    await page.getByRole('checkbox', { name: /Pressure 37\.5 kPa 192/ }).waitFor();
  });
  await t.test('c4_03 live alarms and c4_04 alarm history range', async () => {
    await page.getByRole('tab', { name: 'Alarms' }).click();
    await page.getByRole('heading', { name: /Demo · Alarms/ }).waitFor();
    await page.getByRole('group', { name: /Major.*Pressure high/ }).waitFor();
    await button('Alarm history').click();
    await page.getByText(/Older alarm/).waitFor();
    await button('1 h').click();
    await page.getByText(/Older alarm/).waitFor({ state: 'hidden' });
    await page.getByText(/Alarm raised/).waitFor();
    assert.equal(await page.getByText(/Shift42/).count(), 0);
  });
  await t.test('c4_04 filter to audit and inspect caller and arguments', async () => {
    await page.getByRole('tab', { name: 'Events' }).click();
    await page.getByText(/Alarm raised/).waitFor();
    await button('All types').click();
    await page.getByRole('menuitem', { name: 'Audit' }).click();
    await page.getByText(/Alarm raised/).waitFor({ state: 'hidden' });
    await page.getByText(/Shift42.*alarm.ack.*p\/H/s).waitFor();
  });
  await t.test('c4_01 select point and c4_02 download raw CSV', async () => {
    await page.getByRole('tab', { name: 'History' }).click();
    await button('1 h').click();
    await page.getByRole('button', { name: /Line42.*Pump42/ }).click();
    await page.getByRole('checkbox', { name: /Pressure/ }).click();
    const download = page.waitForEvent('download');
    await button('Export CSV').click();
    const file = await download;
    assert.equal(file.suggestedFilename(), 'history.csv');
    assert.match(await readFile(await file.path(), 'utf8'),
      /^point,ts,value,quality\r\n"p",\d+,37\.5,192\r\n$/);
  });
  await t.test('c5_01 view YAML, version history and diff', async () => {
    await page.getByRole('tab', { name: 'Configuration' }).click();
    await page.getByText(/Current configuration · v2/).waitFor();
    await page.getByText(/channels:.*Line42/s).waitFor();
    await page.getByText('Version history').waitFor();
    await page.getByRole('group', { name: /v1 · WebEngineer/ }).waitFor();
    await button('Compare').click();
    await page.getByText(/\+ Device Pump42/).waitFor();
    await button('Close').click();
  });
});
