// The Speech Server plugin as the host talks with it, with a stand-in for the server. It is beside the
// plugin because everything inside is bundled with it.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const plugin = fs.mkdtempSync(path.join(os.tmpdir(), 'icebow-speech-test-'));
// As `icebowd` installs it: the SDK beside `server.mjs`.
fs.cpSync(path.join(here, 'speech-server'), plugin, { recursive: true });
fs.copyFileSync(path.join(here, 'sdk.mjs'), path.join(plugin, 'sdk.mjs'));

let asked = [];
let answer = () => {};
const server = http.createServer(async (request, response) => {
  const pieces = [];
  for await (const piece of request) pieces.push(piece);
  asked.push({ url: request.url, headers: request.headers, body: Buffer.concat(pieces) });
  answer(response);
});
await new Promise((up) => server.listen(0, '127.0.0.1', up));
const origin = `http://127.0.0.1:${server.address().port}`;
const says = (status, body) => (response) => response.writeHead(status).end(JSON.stringify(body));

const running = [];

/** Starts the plugin with `config` and `key`, and gives how to ask it, tell it, and hear its states. */
function start(config, key = null) {
  const program = spawn(process.execPath, ['server.mjs'], { cwd: plugin, stdio: ['pipe', 'pipe', 'inherit'] });
  running.push(program);
  const waiting = new Map();
  const states = [];
  let heardState = () => {};
  let next = 1;
  const send = (frame) => program.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...frame })}\n`);
  const host = {
    'config.get': () => ({ config }),
    'secrets.get': (params) => ({ value: params.key === 'SPEECH_SERVER_KEY' ? key : assert.fail(params.key) }),
    'speech.status'(params) {
      states.push(params);
      heardState();
      return {};
    },
  };
  createInterface({ input: program.stdout }).on('line', (line) => {
    const frame = JSON.parse(line);
    if (frame.method) send({ id: frame.id, result: host[frame.method](frame.params) });
    else waiting.get(frame.id)(frame);
  });
  const ask = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = next++;
      waiting.set(id, ({ error, result }) => (error ? reject(new Error(error.message)) : resolve(result)));
      send({ id, method: `plugin.${method}`, params });
    });
  return {
    ask,
    tell: (method, params) => send({ method: `plugin.${method}`, params }),
    async state() {
      if (!states.length) await new Promise((heard) => (heardState = heard));
      return states.shift();
    },
    /** Dictates `sound`, and gives the text. */
    async dictate(sound, dictation = 'one') {
      await ask('speech.start', { dictation, recognizer: 'server', language: 'en' });
      for (const piece of sound) {
        this.tell('speech.sound', { dictation, data: Buffer.from(piece).toString('base64') });
      }
      return (await ask('speech.finish', { dictation })).text;
    },
  };
}

afterEach(() => {
  asked = [];
  for (const program of running.splice(0)) program.kill();
});
after(() => {
  server.close();
  fs.rmSync(plugin, { recursive: true, force: true });
});

test('a dictation is sent as one recording and comes back as text', async () => {
  answer = says(200, { text: ' Hello there. ' });
  const speech = start({ address: `${origin}/v1`, model: 'large', language: 'en' }, 'sk-1');
  assert.equal(await speech.dictate([[1, 2], [3, 4]]), 'Hello there.');
  const [{ url, headers, body }] = asked;
  assert.equal(url, '/v1/audio/transcriptions');
  assert.equal(headers.authorization, 'Bearer sk-1');
  const form = await new Response(body, { headers: { 'content-type': headers['content-type'] } }).formData();
  assert.deepEqual([form.get('model'), form.get('language')], ['large', 'en']);
  const recording = Buffer.from(await form.get('file').arrayBuffer());
  assert.equal(recording.toString('latin1', 0, 4), 'RIFF');
  assert.equal(recording.readUInt32LE(24), 16000);
  assert.deepEqual([...recording.subarray(44)], [1, 2, 3, 4]);
});

test('an address is taken as it is once it names more than a version', async () => {
  answer = says(200, { text: 'ok' });
  for (const [address, path_] of [
    [origin, '/v1/audio/transcriptions'],
    [`${origin}/openai/v1/`, '/openai/v1/audio/transcriptions'],
    [`${origin}/inference`, '/inference'],
  ]) {
    await start({ address }).dictate([[1, 2]]);
    const { url, headers } = asked.pop();
    assert.deepEqual([url, headers.authorization], [path_, undefined]);
  }
});

test('without an address it says so before anything is dictated', async () => {
  const unset = start({ address: '' });
  await unset.ask('initialize');
  const state = await unset.state();
  assert.equal(state.state, 'unavailable');
  assert.match(state.why, /address/);
  await assert.rejects(unset.dictate([[1, 2]]), /address/);
  const set = start({ address: origin });
  await set.ask('initialize');
  assert.deepEqual(await set.state(), { recognizer: 'server', state: 'ready' });
});

test('what went wrong at the server is told, and nothing is sent elsewhere', async () => {
  const { host } = new URL(origin);
  const speech = start({ address: origin });
  answer = says(401, { error: { message: 'Wrong key.' } });
  await assert.rejects(speech.dictate([[1, 2]]), { message: `${host} answered 401: Wrong key.` });
  answer = says(200, { words: [] });
  await assert.rejects(speech.dictate([[1, 2]]), { message: `${host} did not answer with text.` });
  answer = (response) => response.writeHead(307, { location: `${origin}/elsewhere` }).end();
  asked = [];
  await assert.rejects(speech.dictate([[1, 2]]), { message: `${host} answered 307.` });
  assert.equal(asked.length, 1);
});

test('nothing said is no text, and a dictation called off is let go of', async () => {
  const speech = start({ address: origin });
  assert.equal(await speech.dictate([]), '');
  assert.equal(asked.length, 0);

  const closed = new Promise((gone) => {
    answer = (response) => {
      response.on('close', gone);
      speech.tell('speech.cancel', { dictation: 'one' });
    };
  });
  await assert.rejects(speech.dictate([[1, 2]]));
  await closed;
});
