// The Speech Server plugin as the host talks with it, with a stand-in for the server.
import assert from 'node:assert/strict';
import http from 'node:http';
import { after, afterEach, test } from 'node:test';
import { installed } from './host.mjs';

const plugin = installed('speech-server', 'server');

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

/** Starts the plugin with `config` and `key`, and gives it as its host has it. */
const start = (config, key) => plugin({ config, secrets: { SPEECH_SERVER_KEY: key } });

/** Dictates `sound` to the plugin `speech`, and gives the text. */
async function dictate(speech, sound) {
  await speech.start();
  sound.forEach((piece) => speech.say(piece));
  return speech.finish();
}

afterEach(() => (asked = []));
after(() => server.close());

test('a dictation is sent as one recording and comes back as text', async () => {
  answer = says(200, { text: ' Hello there. ' });
  const speech = start({ address: `${origin}/v1`, model: 'large', language: 'en' }, 'sk-1');
  assert.equal(await dictate(speech, [[1, 2], [3, 4]]), 'Hello there.');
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
    await dictate(start({ address }), [[1, 2]]);
    const { url, headers } = asked.pop();
    assert.deepEqual([url, headers.authorization], [path_, undefined]);
  }
});

test('without an address it says so before anything is dictated', async () => {
  const unset = start({ address: '' });
  await unset.ask('initialize');
  const state = await unset.next('speech.status');
  assert.equal(state.state, 'unavailable');
  assert.match(state.why, /address/);
  await assert.rejects(dictate(unset, [[1, 2]]), /address/);
  const set = start({ address: origin });
  await set.ask('initialize');
  assert.deepEqual(await set.next('speech.status'), { recognizer: 'server', state: 'ready' });
});

test('what went wrong at the server is told, and nothing is sent elsewhere', async () => {
  const { host } = new URL(origin);
  const speech = start({ address: origin });
  answer = says(401, { error: { message: 'Wrong key.' } });
  await assert.rejects(dictate(speech, [[1, 2]]), { message: `${host} answered 401: Wrong key.` });
  answer = says(200, { words: [] });
  await assert.rejects(dictate(speech, [[1, 2]]), { message: `${host} did not answer with text.` });
  answer = (response) => response.writeHead(307, { location: `${origin}/elsewhere` }).end();
  asked = [];
  await assert.rejects(dictate(speech, [[1, 2]]), { message: `${host} answered 307.` });
  assert.equal(asked.length, 1);
});

test('nothing said is no text, and a dictation called off is let go of', async () => {
  const speech = start({ address: origin });
  assert.equal(await dictate(speech, []), '');
  assert.equal(asked.length, 0);

  const closed = new Promise((gone) => {
    answer = (response) => {
      response.on('close', gone);
      speech.tell('speech.cancel', { dictation: 'one' });
    };
  });
  await assert.rejects(dictate(speech, [[1, 2]]));
  await closed;
});
