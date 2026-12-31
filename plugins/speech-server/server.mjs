// Speech Server plugin: has a server with OpenAI's transcription API make out what is dictated. The
// server takes a whole recording, so the sound is held in memory until the person is done.
import { hostCall, serve } from './sdk.mjs';

const RECOGNIZER = 'server';
const SAMPLE_RATE = 16000;
const BYTES_PER_SAMPLE = 2;
/** Less than the host waits, so that the person is told what took too long. */
const ANSWERS_WITHIN_MS = 55000;
const NO_ADDRESS = "Set the server's address in Settings → Plugins → Speech Server.";

/** What is dictated now, by its id: the sound so far, and what gives up on the server. */
const dictations = new Map();

/** Where recordings go on the server at `address`, which may be all of it or only its start. */
function transcriptions(address) {
  let url;
  try {
    url = new URL(address);
  } catch {
    throw new Error(`${address} is not an address. It starts with http:// or https://.`);
  }
  if (!['http:', 'https:'].includes(url.protocol)) throw new Error("The server's address starts with http:// or https://.");
  const path = url.pathname.replace(/\/+$/, '');
  if (path === '') url.pathname = '/v1/audio/transcriptions';
  else if (path.endsWith('/v1')) url.pathname = `${path}/audio/transcriptions`;
  return url;
}

async function settings() {
  const { config = {} } = await hostCall('config.get', {});
  const text = (key) => String(config[key] ?? '').trim();
  const address = text('address');
  if (!address) throw new Error(NO_ADDRESS);
  return { url: transcriptions(address), model: text('model'), language: text('language') };
}

async function tellState() {
  const state = await settings().then(
    () => ({ state: 'ready' }),
    (err) => ({ state: 'unavailable', why: err.message }),
  );
  await hostCall('speech.status', { recognizer: RECOGNIZER, ...state });
}

/** Told once the host has its answer, as it takes nothing of a plugin before that. */
function tellStateSoon() {
  setImmediate(() => tellState().catch((err) => console.error(err.message)));
}

/** `sound`, 16-bit samples of one channel, as a WAV file. */
function wav(sound) {
  const head = Buffer.alloc(44);
  head.write('RIFF', 0);
  head.writeUInt32LE(36 + sound.length, 4);
  head.write('WAVEfmt ', 8);
  head.writeUInt32LE(16, 16);
  head.writeUInt16LE(1, 20);
  head.writeUInt16LE(1, 22);
  head.writeUInt32LE(SAMPLE_RATE, 24);
  head.writeUInt32LE(SAMPLE_RATE * BYTES_PER_SAMPLE, 28);
  head.writeUInt16LE(BYTES_PER_SAMPLE, 32);
  head.writeUInt16LE(8 * BYTES_PER_SAMPLE, 34);
  head.write('data', 36);
  head.writeUInt32LE(sound.length, 40);
  return Buffer.concat([head, sound]);
}

function parsed(body) {
  try {
    return JSON.parse(body);
  } catch {
    return undefined;
  }
}

async function transcribe(sound, gone) {
  const [{ url, model, language }, { value: key }] = await Promise.all([
    settings(),
    hostCall('secrets.get', { key: 'SPEECH_SERVER_KEY' }),
  ]);
  const form = new FormData();
  form.set('file', new Blob([wav(sound)], { type: 'audio/wav' }), 'dictation.wav');
  form.set('response_format', 'json');
  if (model) form.set('model', model);
  if (language) form.set('language', language);
  const late = AbortSignal.timeout(ANSWERS_WITHIN_MS);
  let response;
  let body;
  try {
    response = await fetch(url, {
      method: 'POST',
      headers: key ? { authorization: `Bearer ${key}` } : {},
      body: form,
      // What is dictated goes to the address the person set and no other.
      redirect: 'manual',
      signal: AbortSignal.any([gone, late]),
    });
    body = await response.text();
  } catch (err) {
    if (late.aborted) throw new Error(`${url.host} took too long.`);
    throw new Error(`${url.host} could not be reached: ${err.cause?.message || err.message}`);
  }
  const answer = parsed(body);
  if (!response.ok) {
    const why = answer?.error?.message ?? answer?.error ?? answer?.detail;
    throw new Error(`${url.host} answered ${response.status}${typeof why === 'string' ? `: ${why}` : '.'}`);
  }
  if (typeof answer?.text !== 'string') throw new Error(`${url.host} did not answer with text.`);
  return answer.text.trim();
}

serve({
  initialize() {
    tellStateSoon();
  },
  config_changed() {
    tellStateSoon();
  },
  async 'speech.start'({ dictation }) {
    // Before the settings are read, as it may be called off meanwhile.
    dictations.set(dictation, { pieces: [], gone: new AbortController() });
    try {
      await settings();
    } catch (err) {
      dictations.delete(dictation);
      throw err;
    }
  },
  'speech.sound'({ dictation, data }) {
    dictations.get(dictation)?.pieces.push(Buffer.from(data, 'base64'));
  },
  async 'speech.finish'({ dictation }) {
    const { pieces = [], gone } = dictations.get(dictation) ?? {};
    const sound = Buffer.concat(pieces);
    try {
      return { text: sound.length ? await transcribe(sound, gone.signal) : '' };
    } finally {
      dictations.delete(dictation);
    }
  },
  'speech.cancel'({ dictation }) {
    dictations.get(dictation)?.gone.abort();
    dictations.delete(dictation);
  },
});
