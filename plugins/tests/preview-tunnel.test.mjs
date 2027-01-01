// Regression tests for plugins/preview-tunnel/server.mjs (B1: missing createInterface import + child cleanup).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, afterEach, test } from 'node:test';

import { createPluginHost, waitFor } from './host.mjs';

const tmp = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'icebow-preview-tunnel-test-')));
const bin = path.join(tmp, 'bin');
const pidFile = path.join(tmp, 'pids.jsonl');
fs.mkdirSync(bin);

function writeFakeBin(name, body) {
  fs.writeFileSync(path.join(bin, name), `#!${process.execPath}\n${body}`, { mode: 0o755 });
}

writeFakeBin(
  'cloudflared',
  `const fs = require('node:fs');
fs.appendFileSync(${JSON.stringify(pidFile)}, JSON.stringify({ bin: 'cloudflared', pid: process.pid, args: process.argv.slice(2) }) + '\\n');
console.error('INF +--------------------------------------------------------------------------------------------+');
console.error('INF |  Your quick Tunnel has been created! Visit it at:                                          |');
console.error('INF |  https://demo-preview.trycloudflare.com                                                    |');
setInterval(() => {}, 1000);
`,
);

writeFakeBin(
  'tailscale',
  `const fs = require('node:fs');
const args = process.argv.slice(2);
if (args[0] === 'status' && args[1] === '--json') {
  console.log(JSON.stringify({ BackendState: 'Running', Self: { DNSName: 'mac.tailnet.ts.net.' } }));
  process.exit(0);
}
if (args[0] === 'serve' && args[1] === 'status' && args[2] === '--json') {
  console.log(JSON.stringify({}));
  process.exit(0);
}
if ((args[0] === 'serve' || args[0] === 'funnel') && args[2] === 'off') {
  process.exit(0);
}
fs.appendFileSync(${JSON.stringify(pidFile)}, JSON.stringify({ bin: 'tailscale', pid: process.pid, args }) + '\\n');
console.log('Available within your tailnet: https://mac.tailnet.ts.net:8443');
setInterval(() => {}, 1000);
`,
);

const host = createPluginHost('preview-tunnel');

function pids() {
  if (!fs.existsSync(pidFile)) return [];
  return fs
    .readFileSync(pidFile, 'utf8')
    .trim()
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line));
}

function isAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

afterEach(() => {
  for (const { pid } of pids()) {
    try {
      process.kill(pid, 'SIGKILL');
    } catch {
      // Already exited.
    }
  }
  fs.rmSync(pidFile, { force: true });
});
after(() => fs.rmSync(tmp, { recursive: true, force: true }));

test('B1: preview-tunnel opens a cloudflared tunnel, returns its URL, and stops the child cleanly', async () => {
  const plugin = host({ env: { PATH: `${bin}${path.delimiter}${process.env.PATH}` } });
  await plugin.ask('initialize', {});

  const opened = await plugin.ask('tool_call', {
    tool: 'open',
    arguments: { port: 5173, provider: 'cloudflared' },
  });
  assert.equal(opened.status, 'live');
  assert.equal(opened.url, 'https://demo-preview.trycloudflare.com');
  assert.equal(opened.provider, 'cloudflared');

  const launched = pids();
  assert.equal(launched.length, 1);
  assert.equal(isAlive(launched[0].pid), true);

  const stopped = await plugin.ask('tool_call', { tool: 'stop', arguments: { port: 5173 } });
  assert.deepEqual(stopped.stopped, [5173]);
  await waitFor('cloudflared process exits', () => !isAlive(launched[0].pid));

  const listed = await plugin.ask('tool_call', { tool: 'list', arguments: {} });
  assert.deepEqual(listed.tunnels, []);
});

test('B1: preview-tunnel opens a tailscale-private tunnel, returns its URL, and stops cleanly', async () => {
  const plugin = host({ env: { PATH: `${bin}${path.delimiter}${process.env.PATH}` } });
  await plugin.ask('initialize', {});

  const opened = await plugin.ask('tool_call', {
    tool: 'open',
    arguments: { port: 5174, provider: 'tailscale-private' },
  });
  assert.equal(opened.status, 'live');
  assert.equal(opened.url, 'https://mac.tailnet.ts.net:8443');

  const launched = pids();
  assert.equal(launched.length, 1);
  await plugin.ask('tool_call', { tool: 'stop', arguments: { port: 5174 } });
  await waitFor('tailscale process exits', () => !isAlive(launched[0].pid));
});
