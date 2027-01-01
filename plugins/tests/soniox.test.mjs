// The Soniox plugin as the host talks with it, with a stand-in for Soniox.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { EventEmitter, once } from 'node:events';
import http from 'node:http';
import { after, test } from 'node:test';
import { installed } from './host.mjs';

const TEXT = 1;
const SOUND = 2;
const CLOSE = 8;

/** The plugin's side of one connection: what it sends comes as `heard`, and `says` answers it. */
class Connection extends EventEmitter {
  #socket;
  #rest = Buffer.alloc(0);

  constructor(request, socket) {
    super();
    this.#socket = socket;
    this.host = request.url.split('/')[1];
    this.path = request.url.slice(this.host.length + 1);
    this.protocols = request.headers['sec-websocket-protocol'].split(', ');
    const accept = createHash('sha1')
      .update(`${request.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest('base64');
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\n' +
        `sec-websocket-accept: ${accept}\r\nsec-websocket-protocol: ${this.protocols[0]}\r\n\r\n`,
    );
    socket.on('data', (data) => this.#read(data));
    socket.on('error', () => {});
    socket.on('close', () => this.emit('gone'));
  }

  #read(data) {
    this.#rest = Buffer.concat([this.#rest, data]);
    for (;;) {
      const long = (this.#rest[1] & 127) === 126;
      const head = long ? 8 : 6;
      if (this.#rest.length < head) return;
      const length = long ? this.#rest.readUInt16BE(2) : this.#rest[1] & 127;
      if (this.#rest.length < head + length) return;
      const mask = this.#rest.subarray(head - 4, head);
      const body = this.#rest.subarray(head, head + length).map((byte, at) => byte ^ mask[at % 4]);
      const kind = this.#rest[0] & 15;
      this.#rest = this.#rest.subarray(head + length);
      if (kind === CLOSE) this.#socket.end();
      else this.emit('heard', kind, kind === TEXT ? Buffer.from(body).toString() : [...body]);
    }
  }

  says(answer) {
    this.writes(JSON.stringify(answer));
  }

  writes(text) {
    const body = Buffer.from(text);
    const head = body.length < 126 ? [body.length] : [126, body.length >> 8, body.length & 255];
    this.#socket.write(Buffer.concat([Buffer.from([128 | TEXT, ...head]), body]));
  }

  /** Says that it made out `settled`, and may have made out `guess`. */
  makesOut(settled, guess = '') {
    const tokens = [...settled].map((text) => ({ text, is_final: true }));
    this.says({ tokens: [...tokens, ...(guess && [{ text: guess, is_final: false }])] });
  }

  drop() {
    this.#socket.destroy();
  }
}

/** Takes the key, and leaves the rest to the test. */
const willing = (connection, kind, body) => {
  if (kind === TEXT && body && JSON.parse(body).type === 'ping') connection.says({ type: 'pong', id: 1 });
};
/** What Soniox does with each thing it hears. */
let takes = willing;
const soniox = new EventEmitter();
const server = http.createServer().on('upgrade', (request, socket) => {
  const connection = new Connection(request, socket);
  connection.on('heard', (kind, body) => takes(connection, kind, body));
  soniox.emit('connection', connection);
});
await new Promise((up) => server.listen(0, '127.0.0.1', up));
after(() => server.close());

const KEEPALIVE = '{"type":"keepalive"}';
// The plugin names Soniox's servers itself, so its `WebSocket` is what leads here instead. What it
// does every few seconds it does a hundred times as often.
const redirected = `globalThis.WebSocket = class extends WebSocket {
  constructor(url, protocols) { super(url.replace('wss://', 'ws://127.0.0.1:${server.address().port}/'), protocols); }
};
const every = setInterval;
globalThis.setInterval = (act, ms) => every(act, ms / 100);`;
const plugin = installed('soniox', 'live', ['--import', `data:text/javascript,${encodeURIComponent(redirected)}`]);
const CONFIG = { region: 'us', languages: '', model: 'stt-rt-v6' };
const start = (config = {}, key = 'sk-1') =>
  plugin({ config: { ...CONFIG, ...config }, secrets: { SONIOX_API_KEY: key } });

/** Starts the plugin and a dictation, and gives it, Soniox's side, and all that this has heard. */
async function dictating(config) {
  takes = willing;
  const speech = start(config);
  const connected = once(soniox, 'connection').then(([connection]) => {
    const heard = [];
    connection.on('heard', (kind, body) => body !== KEEPALIVE && heard.push([kind, body]));
    return { connection, heard };
  });
  await speech.start();
  return { speech, ...(await connected) };
}

test('what is said shows as it is made out, and all of it is the text in the end', async () => {
  const { speech, connection, heard } = await dictating({ region: 'eu', languages: 'EN, zh-Hans zh', model: ' ' });
  assert.deepEqual([connection.host, connection.path], ['stt-rt.eu.soniox.com', '/transcribe-websocket']);
  assert.deepEqual(connection.protocols, ['soniox-api-key', 'sk-1']);
  assert.deepEqual(JSON.parse(heard.shift()[1]), {
    model: 'stt-rt-v6',
    audio_format: 'pcm_s16le',
    sample_rate: 16000,
    num_channels: 1,
    language_hints: ['en', 'zh'],
  });
  heard.shift();

  const shown = async (text) => assert.deepEqual(await speech.next('speech.partial'), { dictation: 'one', text });
  speech.say(Array(3200).fill(7));
  speech.say([3, 4]);
  connection.makesOut([], 'Hell');
  await shown('Hell');
  connection.makesOut(['Hello', ' '], 'their');
  await shown('Hello their');
  connection.makesOut(['there']);
  await shown('Hello there');

  takes = (_, kind, body) => {
    if (kind !== TEXT || body !== '') return;
    connection.makesOut(['.', ' ']);
    connection.says({ tokens: [], finished: true });
  };
  assert.equal(await speech.finish(), 'Hello there.');
  assert.deepEqual(heard, [[SOUND, Array(3200).fill(7)], [SOUND, [3, 4]], [TEXT, '']]);
});

test('without a key it says so, and connects to nothing', async () => {
  soniox.once('connection', () => assert.fail('it connected'));
  const unset = start({}, ' ');
  await unset.ask('initialize');
  const state = await unset.next('speech.status');
  assert.equal(state.state, 'unavailable');
  assert.match(state.why, /API key/);
  await assert.rejects(unset.start(), { message: state.why });
  soniox.removeAllListeners('connection');

  const set = start();
  await set.ask('initialize');
  assert.deepEqual(await set.next('speech.status'), { recognizer: 'live', state: 'ready' });
});

test('what Soniox refuses is told before anything is said', async () => {
  const refuses = (code, message) => (connection, kind, body) => {
    if (JSON.parse(body).model) connection.says({ tokens: [], error_code: code, error_message: message });
  };
  takes = refuses(401, 'Incorrect API key provided.');
  await assert.rejects(start().start(), /refused the API key.*region/);
  takes = refuses(402, 'Your balance is used up.');
  await assert.rejects(start().start(), { message: 'Soniox answered 402: Your balance is used up.' });
  await assert.rejects(start({}, 'not a\nkey').start(), /refused the API key/);
  takes = (connection) => connection.drop();
  await assert.rejects(start().start(), { message: 'The connection to Soniox was lost.' });
});

test('a connection lost while the person speaks is told at once', async () => {
  const { speech, connection } = await dictating();
  connection.makesOut(['Hello']);
  await speech.next('speech.partial');
  connection.drop();
  const why = 'The connection to Soniox was lost.';
  assert.deepEqual(await speech.next('speech.failed'), { dictation: 'one', why });
  speech.say([1, 2]);
  await assert.rejects(speech.finish(), { message: why });

  // As something between the two may answer. What is still said then goes nowhere, and ends nothing else.
  const garbled = await dictating();
  garbled.connection.writes('<html>Bad gateway</html>');
  assert.match((await garbled.speech.next('speech.failed')).why, /^Soniox answered with something other/);
  garbled.speech.say([1, 2]);
  takes = willing;
  await garbled.speech.start('two');

  const ending = await dictating();
  ending.speech.say([1, 2]);
  takes = (to, kind) => kind === TEXT && to.says({ error_code: 503, error_message: 'Try again.' });
  await assert.rejects(ending.speech.finish(), { message: 'Soniox answered 503: Try again.' });
});

test('a pause does not end it, and nothing follows the end of the sound', async () => {
  const { speech, connection } = await dictating();
  speech.say([1, 2]);
  for (let body; body !== KEEPALIVE; ) [, body] = await once(connection, 'heard');

  const late = [];
  takes = (to, kind, body) => {
    if (body !== '') return;
    to.on('heard', (_, more) => late.push(more));
    setTimeout(() => to.says({ tokens: [], finished: true }), 300);
  };
  assert.equal(await speech.finish(), '');
  assert.deepEqual(late, []);
});

test('nothing said is no text, and a dictation called off is let go of', async () => {
  const { speech, connection, heard } = await dictating();
  const gone = once(connection, 'gone');
  assert.equal(await speech.finish(), '');
  await gone;
  assert.equal(heard.length, 2);

  // Before Soniox has answered, and once it has.
  takes = () => {};
  const connecting = once(soniox, 'connection');
  const starting = speech.start('two');
  const [unanswered] = await connecting;
  const left = once(unanswered, 'gone');
  speech.tell('speech.cancel', { dictation: 'two' });
  await assert.rejects(starting);
  await left;

  const other = await dictating();
  const closed = once(other.connection, 'gone');
  other.speech.say([1, 2]);
  other.speech.tell('speech.cancel', { dictation: 'one' });
  await closed;
});
