// The Mobile OTA plugin's own Cloudflare tunnel, with a stand-in for `cloudflared` and for the way
// back in from Cloudflare. It is beside the plugin because everything inside is bundled with it.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';
import os from 'node:os';
import path from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const tmp = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'icebow-ota-test-')));
const [plugin, bin, data, work] = ['plugin', 'bin', 'data', 'work'].map((name) => path.join(tmp, name));
const runs = path.join(tmp, 'runs.jsonl');
// The tunnel named "held" connects once this file is there.
const letConnect = path.join(tmp, 'let-connect');

// As `icebowd` installs it: the SDK beside `server.mjs`.
fs.cpSync(path.join(here, '../mobile-ota'), plugin, { recursive: true });
fs.copyFileSync(path.join(here, '../sdk.mjs'), path.join(plugin, 'sdk.mjs'));
for (const folder of [bin, data, work]) fs.mkdirSync(folder);

const program = (name, body) =>
  fs.writeFileSync(path.join(bin, name), `#!${process.execPath}\n${body}`, { mode: 0o755 });
program('tailscale', 'process.exit(1);');
program(
  'cloudflared',
  `const fs = require('node:fs');
const config = fs.readFileSync(process.argv[process.argv.indexOf('--config') + 1], 'utf8');
fs.appendFileSync(${JSON.stringify(runs)}, JSON.stringify({ pid: process.pid, config }) + '\\n');
if (config.includes('"broken"')) {
  console.error('tunnel credentials file not found');
  process.exit(1);
}
const connect = () => {
  if (config.includes('"held"') && !fs.existsSync(${JSON.stringify(letConnect)})) return setTimeout(connect, 10);
  console.error('INF Registered tunnel connection connIndex=0');
};
connect();
setInterval(() => {}, 1000);`,
);
process.env.PATH = `${bin}${path.delimiter}${process.env.PATH}`;
process.env.ICEBOW_WORKSPACE_ROOTS = JSON.stringify([work]);
process.env.ICEBOW_PLUGIN_DATA_DIR = data;

function storedZip(name, body) {
  const file = Buffer.from(name);
  const local = Buffer.alloc(30);
  local.writeUInt32LE(0x04034b50, 0);
  local.writeUInt16LE(20, 4);
  local.writeUInt32LE(body.length, 18);
  local.writeUInt32LE(body.length, 22);
  local.writeUInt16LE(file.length, 26);
  const central = Buffer.alloc(46);
  central.writeUInt32LE(0x02014b50, 0);
  central.writeUInt16LE(20, 6);
  central.writeUInt32LE(body.length, 20);
  central.writeUInt32LE(body.length, 24);
  central.writeUInt16LE(file.length, 28);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(1, 8);
  end.writeUInt16LE(1, 10);
  end.writeUInt32LE(central.length + file.length, 12);
  end.writeUInt32LE(local.length + file.length + body.length, 16);
  return Buffer.concat([local, file, body, central, file, end]);
}

function apk(name) {
  const manifest = `<manifest package="dev.example.${name}" android:versionName="1.0" android:versionCode="1"><application android:label="${name}" /></manifest>`;
  const file = path.join(work, `${name}.apk`);
  fs.writeFileSync(file, storedZip('AndroidManifest.xml', Buffer.from(manifest)));
  return file;
}

const started = () =>
  fs.existsSync(runs) ? fs.readFileSync(runs, 'utf8').trim().split('\n').map((line) => JSON.parse(line)) : [];
const portNow = () => Number(started().at(-1).config.match(/127\.0\.0\.1:(\d+)/)[1]);

// Cloudflare: what comes in for the hostname goes to where the last `cloudflared` was told to send it.
https.request = (url, options, heard) => {
  assert.equal(url.hostname, 'ota.example.com');
  return http.request(`http://127.0.0.1:${portNow()}${url.pathname}`, options, heard);
};
const get = (url) => fetch(`http://127.0.0.1:${portNow()}${new URL(url).pathname}`);

async function until(what, holds) {
  for (let tries = 0; tries < 100; tries += 1) {
    if (holds()) return;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  assert.fail(`not in time: ${what}`);
}

function runsStill(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

const ota = await import(pathToFileURL(path.join(plugin, 'server.mjs')));
const { joinNamedTunnel } = await import(pathToFileURL(path.join(plugin, 'named-tunnel.mjs')));
const asked = [];
ota.setHostCall(async (method, params) => {
  asked.push({ method, params });
  return {};
});
const useTunnel = (cloudflare_tunnel, cloudflare_hostname = 'ota.example.com') =>
  ota.setCachedConfig({ cloudflare_tunnel, cloudflare_hostname });

afterEach(() => {
  for (const id of [...ota.shares.keys()]) ota.stopShare(id);
  fs.rmSync(runs, { force: true });
  asked.length = 0;
});
after(() => fs.rmSync(tmp, { recursive: true, force: true }));

test('shares on one tunnel go through one cloudflared, which ends with the last of them', async () => {
  useTunnel('icebow-ota');
  const [one, two] = await Promise.all(
    ['one', 'two'].map((name) => ota.servePackage({ file: apk(name), provider: 'cloudflare-tunnel' })),
  );
  assert.equal(started().length, 1);
  assert.match(started()[0].config, /^tunnel: "icebow-ota"$/m);
  assert.match(one.installUrl, /^https:\/\/ota\.example\.com\/t\/[\w-]+\/install\.html$/);
  assert.match(await (await get(one.installUrl)).text(), /dev\.example\.one/);
  assert.match(await (await get(two.installUrl)).text(), /dev\.example\.two/);
  assert.equal((await get('https://ota.example.com/t/guessed/install.html')).status, 404);

  ota.stopShare(one.id);
  assert.equal((await get(one.installUrl)).status, 404);
  assert.equal((await get(two.installUrl)).status, 200);

  const [{ pid }] = started();
  ota.stopShare(two.id);
  await until('cloudflared ends', () => !runsStill(pid));
  assert.deepEqual(fs.readdirSync(data), []);
});

test('auto takes the tunnel that is set up, however its hostname was written', async () => {
  useTunnel('icebow-ota', 'https://OTA.example.com/');
  const share = await ota.servePackage({ file: apk('auto') });
  assert.equal(share.provider, 'cloudflare-tunnel');
  assert.equal(new URL(share.installUrl).hostname, 'ota.example.com');
});

test('a share says why its tunnel did not start, and is gone', async () => {
  useTunnel('broken');
  const serving = ota.servePackage({ file: apk('broken'), provider: 'cloudflare-tunnel' });
  await assert.rejects(serving, /tunnel credentials file not found/);
  assert.equal(ota.shares.size, 0);
  assert.deepEqual(fs.readdirSync(data), []);
});

test('shares end when cloudflared does, and the next one starts it again', async () => {
  useTunnel('icebow-ota');
  await ota.servePackage({ file: apk('lost'), provider: 'cloudflare-tunnel' });
  process.kill(started()[0].pid, 'SIGKILL');
  await until('the share ends', () => ota.shares.size === 0);
  const next = await ota.servePackage({ file: apk('next'), provider: 'cloudflare-tunnel' });
  assert.equal(next.status, 'live');
  assert.equal(started().length, 2);
});

test('a tunnel that did not start is let go of before its shares leave it', async () => {
  const hears = { createServer: () => http.createServer(), onLog: () => {}, onLost: () => assert.fail('never joined') };
  for (const tries of [1, 2]) {
    await assert.rejects(joinNamedTunnel('broken', hears).ready, /credentials file not found/);
    assert.equal(started().length, tries);
    assert.deepEqual(fs.readdirSync(data), []);
  }
});

test('a share stopped while its tunnel starts leaves nothing behind, and the other goes on', async () => {
  useTunnel('held');
  const staying = ota.servePackage({ file: apk('staying'), provider: 'cloudflare-tunnel' });
  const leaving = ota.servePackage({ file: apk('leaving'), provider: 'cloudflare-tunnel' });
  await until('both are starting', () => ota.shares.size === 2);
  const entry = [...ota.shares.values()].find((share) => share.filePath.endsWith('leaving.apk'));
  assert.equal(entry.status, 'starting');
  ota.stopShare(entry.id);
  fs.writeFileSync(letConnect, '');
  await assert.rejects(leaving, /was stopped while it was starting/);
  assert.equal(entry.expiryTimer, null);
  assert.equal((await staying).status, 'live');
});

test('the card of a link that stops working says why and offers another', async () => {
  useTunnel('icebow-ota');
  const share = await ota.servePackage({ file: apk('card'), provider: 'cloudflare-tunnel', session: 'w1' });
  const cards = () => asked.filter(({ method }) => method === 'sessions.post_card').map(({ params }) => params);
  assert.match(cards().at(-1).title, /^Install card/);
  process.kill(started()[0].pid, 'SIGKILL');
  await until('the card changes', () => /OTA Link Stopped/.test(cards().at(-1).title));
  const card = cards().at(-1);
  assert.equal(card.card_id, `mobile-ota-${share.id}`);
  assert.match(card.body, /Reason:\*\* cloudflared stopped running the tunnel "icebow-ota"/);
  assert.equal(card.actions[0].id, `reserve:${share.id}`);
});

test('a build does not start when what it makes could not be served', async () => {
  ota.setCachedConfig({ android_build_command: 'true', cloudflare_tunnel: 'icebow-ota' });
  for (const provider of ['cloudflare-tunnel', 'auto']) {
    const building = ota.buildAndServe({ project: work, platform: 'android', force_rebuild: true, provider });
    await assert.rejects(building, /fill in "Cloudflare Tunnel Hostname"/, provider);
  }
  assert.equal(asked.some(({ method }) => method === 'jobs.start'), false);
});

test('settings that cannot work say what to correct', async () => {
  const serving = () => ota.servePackage({ file: apk('unset'), provider: 'cloudflare-tunnel' });
  useTunnel('', '');
  await assert.rejects(serving(), /No Cloudflare tunnel is set up/);
  useTunnel('icebow-ota', '');
  await assert.rejects(serving(), /fill in "Cloudflare Tunnel Hostname"/);
  useTunnel('', 'ota.example.com');
  await assert.rejects(serving(), /fill in "Cloudflare Tunnel Name"/);
  for (const wrong of ['http://ota.example.com', 'ota.example.com/x', 'ota example.com', 'localhost', '10.0.0.1']) {
    useTunnel('icebow-ota', wrong);
    await assert.rejects(serving(), /is not a hostname/, wrong);
  }
  assert.equal(started().length, 0);
});

test('a hostname that leads elsewhere ends the share with what to check', async () => {
  const entry = { id: 'elsewhere', status: 'verifying', logs: [], verifyHint: 'Check the route.', maxVerifyMs: 0 };
  ota.shares.set(entry.id, entry);
  const live = await ota.startVerification(entry, { probe: async () => ({ ready: false, reason: 'HTTP 302' }) });
  assert.equal(live, false);
  assert.equal(entry.logs.at(-1), 'Timed out waiting for link readiness (HTTP 302). Check the route.');
  assert.equal(ota.shares.size, 0);
});
