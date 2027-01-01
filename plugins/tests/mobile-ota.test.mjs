// The Mobile OTA plugin's own Cloudflare tunnel, with a stand-in for `cloudflared` and for the way
// back in from Cloudflare. It is beside the plugin because everything inside is bundled with it.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { createPluginHost, waitFor } from './host.mjs';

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

const otaSubprocess = createPluginHost('mobile-ota');

function rawHttpGet(port, rawTarget) {
  return new Promise((resolve, reject) => {
    const socket = net.connect(port, '127.0.0.1');
    const chunks = [];
    socket.on('connect', () => {
      socket.write(`GET ${rawTarget} HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nConnection: close\r\n\r\n`);
    });
    socket.on('data', (chunk) => chunks.push(chunk));
    socket.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
    socket.on('error', reject);
  });
}

test('B3: malformed GET // and 0-byte APK return HTTP error statuses without crashing mobile-ota', async () => {
  const subWork = path.join(tmp, 'b3-work');
  fs.mkdirSync(subWork, { recursive: true });
  const apkFile = path.join(subWork, 'crash-test.apk');
  const manifest = '<manifest package="dev.example.b3" android:versionName="1.0" android:versionCode="1"><application android:label="B3App" /></manifest>';
  fs.writeFileSync(apkFile, storedZip('AndroidManifest.xml', Buffer.from(manifest)));

  const plugin = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([subWork]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'b3-data'),
    },
  });
  await plugin.ask('initialize', {});
  const share = await plugin.ask('tool_call', {
    tool: 'serve',
    arguments: { file: apkFile, provider: 'loopback' },
  });
  const port = Number(new URL(share.installUrl).port);

  // Raw GET // must return 400/404 and keep plugin & share alive.
  const slashResp = await rawHttpGet(port, '//');
  assert.match(slashResp, /^HTTP\/1\.1 (400|404) /);
  assert.equal(plugin.program.exitCode, null, 'plugin must not crash on GET //');
  assert.equal((await fetch(share.installUrl)).status, 200);

  // Truncating the APK to 0 bytes must return 503/404 and keep plugin & share alive.
  fs.truncateSync(apkFile, 0);
  const emptyResp = await fetch(share.apkUrl);
  assert.ok(emptyResp.status === 503 || emptyResp.status === 404, `expected 503 or 404, got ${emptyResp.status}`);
  assert.equal(plugin.program.exitCode, null, 'plugin must not crash on 0-byte APK');
  const listed = await plugin.ask('tool_call', { tool: 'list', arguments: {} });
  assert.equal(listed.shares.length, 1);
});

test('B12: exit-0 up-to-date build accepts unchanged auto-detected APK and reports it as unchanged', async () => {
  const projDir = path.join(tmp, 'b12-proj');
  const outDir = path.join(projDir, 'app/build/outputs/apk/debug');
  fs.mkdirSync(outDir, { recursive: true });
  const apkFile = path.join(outDir, 'app-debug.apk');
  const manifest = '<manifest package="dev.example.b12" android:versionName="1.0" android:versionCode="1"><application android:label="B12App" /></manifest>';
  fs.writeFileSync(apkFile, storedZip('AndroidManifest.xml', Buffer.from(manifest)));
  // Set mtime 60 seconds in the past to simulate an UP-TO-DATE Gradle build leaving the file untouched.
  const past = new Date(Date.now() - 60_000);
  fs.utimesSync(apkFile, past, past);

  const cards = [];
  const plugin = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([projDir]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'b12-data'),
    },
    answer: (method, params) => {
      if (method === 'jobs.start') return { job_id: 'job-b12', command: './gradlew assembleDebug' };
      if (method === 'jobs.status') return { state: 'done', exit_code: 0, tail: '> Task :app:assembleDebug UP-TO-DATE' };
      if (method === 'sessions.post_card') {
        cards.push(params);
        return { ok: true };
      }
      return undefined;
    },
  });
  await plugin.ask('initialize', { config: { android_build_command: './gradlew assembleDebug' } });
  const startedBuild = await plugin.ask('tool_call', {
    tool: 'build_and_serve',
    arguments: { project: projDir, platform: 'android', force_rebuild: true, provider: 'loopback' },
    session: 'w-b12',
  });
  assert.equal(startedBuild.status, 'building');

  const finalState = await waitFor('build completes', async () => {
    const st = await plugin.ask('tool_call', { tool: 'status', arguments: {} });
    return st.activeBuild && st.activeBuild.status !== 'building' && st.activeBuild.status !== 'serving' ? st : null;
  });
  assert.equal(finalState.activeBuild.status, 'done', `expected done, got error: ${finalState.activeBuild.error}`);
  assert.equal(finalState.shares.length, 1);
  assert.ok(
    cards.some((c) => /unchanged|up to date/i.test(String(c.body || ''))),
    'ready card should note package was unchanged',
  );
});

test('B19: transient poll error retries, persistent poll errors stop job, and failed jobs.stop does not claim Canceled', async () => {
  const projDir = path.join(tmp, 'b19-proj');
  const outDir = path.join(projDir, 'app/build/outputs/apk/debug');
  fs.mkdirSync(outDir, { recursive: true });
  const apkFile = path.join(outDir, 'app-debug.apk');
  const manifest = '<manifest package="dev.example.b19" android:versionName="1.0" android:versionCode="1"><application android:label="B19App" /></manifest>';
  fs.writeFileSync(apkFile, storedZip('AndroidManifest.xml', Buffer.from(manifest)));

  // Part A: 1 transient poll error recovers and finishes build.
  let pollCalls = 0;
  const pluginA = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([projDir]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'b19a-data'),
      MOBILE_OTA_POLL_RETRY_MS: '10',
    },
    answer: (method) => {
      if (method === 'jobs.start') return { job_id: 'job-b19a', command: 'true' };
      if (method === 'jobs.status') {
        pollCalls += 1;
        if (pollCalls === 1) throw new Error('temporary IPC hiccup');
        return { state: 'done', exit_code: 0, tail: 'ok' };
      }
      return undefined;
    },
  });
  await pluginA.ask('initialize', { config: { android_build_command: 'true' } });
  await pluginA.ask('tool_call', {
    tool: 'build_and_serve',
    arguments: { project: projDir, platform: 'android', force_rebuild: true, provider: 'loopback' },
  });
  const stateA = await waitFor('build A recovers', async () => {
    const st = await pluginA.ask('tool_call', { tool: 'status', arguments: {} });
    return st.activeBuild && st.activeBuild.status !== 'building' && st.activeBuild.status !== 'serving' ? st : null;
  });
  assert.equal(stateA.activeBuild.status, 'done');
  assert.ok(pollCalls >= 2);

  // Part B: persistent poll errors stop the job before giving up.
  const stoppedJobs = [];
  const pluginB = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([projDir]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'b19b-data'),
      MOBILE_OTA_POLL_RETRY_MS: '10',
    },
    answer: (method, params) => {
      if (method === 'jobs.start') return { job_id: 'job-b19b', command: 'sleep 60' };
      if (method === 'jobs.status') throw new Error('persistent poll error');
      if (method === 'jobs.stop') {
        stoppedJobs.push(params.job_id);
        return { ok: true };
      }
      return undefined;
    },
  });
  await pluginB.ask('initialize', { config: { android_build_command: 'sleep 60' } });
  await pluginB.ask('tool_call', {
    tool: 'build_and_serve',
    arguments: { project: projDir, platform: 'android', force_rebuild: true, provider: 'loopback' },
  });
  const stateB = await waitFor('build B fails after retries', async () => {
    const st = await pluginB.ask('tool_call', { tool: 'status', arguments: {} });
    return st.activeBuild && st.activeBuild.status !== 'building' ? st : null;
  });
  assert.equal(stateB.activeBuild.status, 'failed');
  assert.deepEqual(stoppedJobs, ['job-b19b'], 'must stop running job before giving up');

  // Part C: cancel_build when jobs.stop fails must NOT claim Canceled.
  const pluginC = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([projDir]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'b19c-data'),
    },
    answer: async (method) => {
      if (method === 'jobs.start') return { job_id: 'job-b19c', command: 'sleep 60' };
      if (method === 'jobs.status') {
        await new Promise((r) => setTimeout(r, 80));
        return { state: 'running', tail: '' };
      }
      if (method === 'jobs.stop') throw new Error('permission denied stopping job');
      return undefined;
    },
  });
  await pluginC.ask('initialize', { config: { android_build_command: 'sleep 60' } });
  await pluginC.ask('tool_call', {
    tool: 'build_and_serve',
    arguments: { project: projDir, platform: 'android', force_rebuild: true, provider: 'loopback' },
  });
  const cancelRes = await pluginC.ask('call', { method: 'cancel_build', params: { job_id: 'job-b19c' } });
  assert.equal(cancelRes.stopped, false);
  assert.doesNotMatch(cancelRes.text, /^Canceled build/i);
});

test('mobile-ota storage load race: overlapping calls wait for initial storage.get before saving', async () => {
  const subWork = path.join(tmp, 'race-work');
  fs.mkdirSync(subWork, { recursive: true });
  const apkA = path.join(subWork, 'a.apk');
  const apkB = path.join(subWork, 'b.apk');
  const makeApk = (file, name) =>
    fs.writeFileSync(
      file,
      storedZip(
        'AndroidManifest.xml',
        Buffer.from(`<manifest package="dev.example.${name}" android:versionName="1.0" android:versionCode="1"><application android:label="${name}" /></manifest>`),
      ),
    );
  makeApk(apkA, 'raceA');
  makeApk(apkB, 'raceB');

  const preExisting = [
    { platform: 'android', file: path.join(subWork, 'old1.apk'), appName: 'Old1' },
    { platform: 'android', file: path.join(subWork, 'old2.apk'), appName: 'Old2' },
    { platform: 'android', file: path.join(subWork, 'old3.apk'), appName: 'Old3' },
  ];
  const savedSnapshots = [];

  const plugin = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([subWork]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'race-data'),
    },
    answer: async (method, params) => {
      if (method === 'storage.get') {
        await new Promise((r) => setTimeout(r, 60));
        if (params?.key === 'recent_packages') return { value: structuredClone(preExisting) };
        return { value: null };
      }
      if (method === 'storage.set' && params?.key === 'recent_packages') {
        savedSnapshots.push(params.value.map((x) => path.basename(x.file)));
        return { ok: true };
      }
      return undefined;
    },
  });

  // Fire two overlapping serves immediately without waiting for initialize's background storage read.
  await Promise.all([
    plugin.ask('tool_call', { tool: 'serve', arguments: { file: apkA, provider: 'loopback' } }),
    plugin.ask('tool_call', { tool: 'serve', arguments: { file: apkB, provider: 'loopback' } }),
  ]);

  assert.ok(savedSnapshots.length >= 2);
  for (const snap of savedSnapshots) {
    assert.ok(snap.includes('old1.apk') && snap.includes('old2.apk') && snap.includes('old3.apk'), `lost pre-existing recent packages in snapshot: ${JSON.stringify(snap)}`);
  }
});

test('Review #3: readStorageKey unwraps { value: null } without polluting buildReceipts', async () => {
  const projDir = path.join(tmp, 'r3-proj');
  const outDir = path.join(projDir, 'app/build/outputs/apk/debug');
  fs.mkdirSync(outDir, { recursive: true });
  const apkFile = path.join(outDir, 'app-debug.apk');
  fs.writeFileSync(
    apkFile,
    storedZip('AndroidManifest.xml', Buffer.from('<manifest package="dev.example.r3" android:versionName="1.0" android:versionCode="1"><application android:label="R3" /></manifest>')),
  );

  let savedReceipts = null;
  const plugin = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([projDir]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'r3-data'),
    },
    answer: (method, params) => {
      if (method === 'storage.get') return { value: null };
      if (method === 'storage.set' && params?.key === 'build_receipts') {
        savedReceipts = params.value;
        return { ok: true };
      }
      if (method === 'jobs.start') return { job_id: 'job-r3', command: 'true' };
      if (method === 'jobs.status') return { state: 'done', exit_code: 0, tail: 'ok' };
      return undefined;
    },
  });
  await plugin.ask('initialize', { config: { android_build_command: 'true' } });
  await plugin.ask('tool_call', {
    tool: 'build_and_serve',
    arguments: { project: projDir, platform: 'android', force_rebuild: true, provider: 'loopback' },
  });
  await waitFor('build receipts saved', () => savedReceipts !== null);
  assert.equal('value' in savedReceipts, false, `build_receipts must not contain polluted { value: null }: ${JSON.stringify(savedReceipts)}`);
});

test('Review #4: normalizeProjectConfigs keeps canonical key over symlink key regardless of iteration order', async () => {
  const realDir = path.join(tmp, 'r4-real');
  const linkDir = path.join(tmp, 'r4-link');
  fs.mkdirSync(realDir, { recursive: true });
  fs.symlinkSync(realDir, linkDir);

  const plugin = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([realDir]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'r4-data'),
    },
  });
  // Put canonical key BEFORE symlink key in object order; canonical must STILL win!
  await plugin.ask('initialize', {
    project_config: {
      [realDir]: { android_build_command: './canonical-build.sh' },
      [linkDir]: { android_build_command: './stale-symlink-build.sh' },
    },
  });
  const st = await plugin.ask('tool_call', { tool: 'status', arguments: {} });
  assert.equal(st.projectConfigs[realDir]?.android_build_command, './canonical-build.sh');
});

test('Review #5: findPackageInProject ignores 0-byte APKs and refuses stale wrong-mode/test APK on exit-0 unchanged fallback', async () => {
  const { findPackageInProject } = await import(pathToFileURL(path.join(plugin, 'projects.mjs')));
  const projDir = path.join(tmp, 'r5-proj');
  const debugDir = path.join(projDir, 'app/build/outputs/apk/debug');
  const releaseDir = path.join(projDir, 'app/build/outputs/apk/release');
  fs.mkdirSync(debugDir, { recursive: true });
  fs.mkdirSync(releaseDir, { recursive: true });

  const oldDebug = path.join(debugDir, 'app-debug.apk');
  const oldTest = path.join(releaseDir, 'app-release-androidTest.apk');
  const emptyRelease = path.join(releaseDir, 'app-release.apk');
  fs.writeFileSync(oldDebug, Buffer.from('non-empty-debug-apk'));
  fs.writeFileSync(oldTest, Buffer.from('non-empty-test-apk'));
  fs.writeFileSync(emptyRelease, Buffer.alloc(0));
  const past = new Date(Date.now() - 60_000);
  fs.utimesSync(oldDebug, past, past);
  fs.utimesSync(oldTest, past, past);

  // Release build with minMtimeMs > past must NOT pick 0-byte release, stale debug, or androidTest APK.
  const picked = findPackageInProject(projDir, 'android', {
    mode: 'release',
    minMtimeMs: Date.now() - 1000,
  });
  assert.equal(picked, null, `expected null for release fallback with only debug/test/0-byte APKs, got ${JSON.stringify(picked)}`);

  // Once a non-empty stale release APK exists, unchanged fallback accepts it.
  fs.writeFileSync(emptyRelease, Buffer.from('non-empty-release-apk'));
  fs.utimesSync(emptyRelease, past, past);
  const validRelease = findPackageInProject(projDir, 'android', {
    mode: 'release',
    minMtimeMs: Date.now() - 1000,
  });
  assert.ok(validRelease && validRelease.filePath.endsWith('app-release.apk') && validRelease.unchanged === true);
});

test('Review #8 & #10: config_changed waits for storage before saving selected project, and persistent poll error posts failure card + cancel re-checks build', async () => {
  const projA = path.join(tmp, 'r8-proj-a');
  const projB = path.join(tmp, 'r8-proj-b');
  fs.mkdirSync(projA, { recursive: true });
  fs.mkdirSync(projB, { recursive: true });

  // Part A (Review #8): config_changed with updated_project must wait for slow storage.get('last_project')
  // so the old stored project doesn't overwrite the newly selected project.
  const pluginA = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([projA, projB]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'r8a-data'),
    },
    answer: async (method, params) => {
      if (method === 'storage.get') {
        await new Promise((r) => setTimeout(r, 80));
        if (params?.key === 'last_project') return { value: projA };
        return { value: null };
      }
      return undefined;
    },
  });
  await pluginA.ask('initialize', {});
  await pluginA.ask('config_changed', { updated_project: projB });
  await new Promise((r) => setTimeout(r, 140));
  const stA = await pluginA.ask('tool_call', { tool: 'status', arguments: {} });
  assert.equal(stA.selectedProject, projB, 'config_changed updated_project must not be overwritten by slow initialize storage load');

  // Part B (Review #10): persistent poll failure must post a failure card instead of leaving card stuck on Building...
  const cards = [];
  const pluginB = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([projA]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'r10-data'),
      MOBILE_OTA_POLL_RETRY_MS: '10',
    },
    answer: (method, params) => {
      if (method === 'jobs.start') return { job_id: 'job-r10', command: 'sleep 60' };
      if (method === 'jobs.status') throw new Error('persistent host error');
      if (method === 'jobs.stop') return { ok: true };
      if (method === 'sessions.post_card') {
        cards.push(params);
        return { ok: true };
      }
      return undefined;
    },
  });
  await pluginB.ask('initialize', { config: { android_build_command: 'sleep 60' } });
  await pluginB.ask('tool_call', {
    tool: 'build_and_serve',
    arguments: { project: projA, platform: 'android', force_rebuild: true, provider: 'loopback' },
    session: 'w-r10',
  });
  await waitFor('failure card posted after persistent poll errors', () =>
    cards.some((c) => /Build Failed/i.test(String(c.title || ''))),
  );
  assert.ok(cards.some((c) => /persistent host error/i.test(String(c.body || ''))));

  // Part C (Review #10): cancelActiveBuild finishing after build already completed must NOT overwrite `done` with `stopped`.
  const outDirC = path.join(projA, 'app/build/outputs/apk/debug');
  fs.mkdirSync(outDirC, { recursive: true });
  const apkC = path.join(outDirC, 'app-debug.apk');
  fs.writeFileSync(
    apkC,
    storedZip('AndroidManifest.xml', Buffer.from('<manifest package="dev.example.r10c" android:versionName="1.0" android:versionCode="1"><application android:label="R10C" /></manifest>')),
  );
  let statusCallsC = 0;
  let releaseStop;
  const stopGate = new Promise((r) => {
    releaseStop = r;
  });
  let stopStarted;
  const stopStartedPromise = new Promise((r) => {
    stopStarted = r;
  });
  const pluginC = otaSubprocess({
    env: {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      ICEBOW_WORKSPACE_ROOTS: JSON.stringify([projA]),
      ICEBOW_PLUGIN_DATA_DIR: path.join(tmp, 'r10c-data'),
    },
    answer: async (method) => {
      if (method === 'jobs.start') return { job_id: 'job-r10c', command: 'true' };
      if (method === 'jobs.status') {
        statusCallsC += 1;
        if (statusCallsC === 1) {
          await new Promise((r) => setTimeout(r, 30));
          return { state: 'running', tail: '' };
        }
        return { state: 'done', exit_code: 0, tail: 'ok' };
      }
      if (method === 'jobs.stop') {
        stopStarted();
        await stopGate;
        return { ok: true };
      }
      return undefined;
    },
  });
  await pluginC.ask('initialize', { config: { android_build_command: 'true' } });
  await pluginC.ask('tool_call', {
    tool: 'build_and_serve',
    arguments: { project: projA, platform: 'android', force_rebuild: true, provider: 'loopback' },
  });
  const cancelPromise = pluginC.ask('call', { method: 'cancel_build', params: { job_id: 'job-r10c' } });
  await stopStartedPromise;
  // Wait for the build to complete while jobs.stop is still in flight.
  await waitFor('build completes before jobs.stop resolves', async () => {
    const st = await pluginC.ask('tool_call', { tool: 'status', arguments: {} });
    return st.activeBuild?.status === 'done';
  });
  releaseStop();
  const cancelOutcome = await cancelPromise;
  assert.equal(cancelOutcome.stopped, false);
  const afterCancel = await pluginC.ask('tool_call', { tool: 'status', arguments: {} });
  assert.equal(afterCancel.activeBuild.status, 'done', 'completed build must not be overwritten with stopped');
});
