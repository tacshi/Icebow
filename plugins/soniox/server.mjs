// Soniox plugin: has Soniox make out what is dictated while it is said. Each dictation has a WebSocket
// of its own, which takes the sound and gives back pieces of text, some of them still guesses.
import { hostCall, serve } from './sdk.mjs';

const RECOGNIZER = 'live';
/** Soniox's servers, by the region a key is from. */
const SERVERS = {
  us: 'stt-rt.soniox.com',
  eu: 'stt-rt.eu.soniox.com',
  jp: 'stt-rt.jp.soniox.com',
  in: 'stt-rt.in.soniox.com',
};
/** What it is asked for when the setting is left empty. */
const MODEL = 'stt-rt-v6';
const SOUND = { audio_format: 'pcm_s16le', sample_rate: 16000, num_channels: 1 };
/** Less than the host waits for either, so that the person is told what took too long. */
const BEGINS_WITHIN_MS = 8000;
const ENDS_WITHIN_MS = 55000;
/** Soniox hangs up after 20 s without a word from here, as when a call takes the microphone. */
const STILL_HERE_MS = 8000;
const NO_KEY = 'Set your Soniox API key in Settings → Plugins → Soniox.';
const WRONG_KEY = 'Soniox refused the API key. In Settings → Plugins → Soniox, check the key, and that the region is the one it is from.';

/** What is dictated now, by its id. */
const dictations = new Map();

async function apiKey() {
  const { value } = await hostCall('secrets.get', { key: 'SONIOX_API_KEY' });
  const key = String(value ?? '').trim();
  if (!key) throw new Error(NO_KEY);
  return key;
}

/** The codes in `list`, as Soniox takes them: each once, and without a script or country. */
function languageCodes(list) {
  const codes = list.toLowerCase().split(/[\s,，、;]+/).map((code) => code.split(/[-_]/)[0]);
  return [...new Set(codes.filter(Boolean))];
}

/** Where to connect, with which key, and what to ask for there. */
async function settings() {
  const [key, { config = {} }] = await Promise.all([apiKey(), hostCall('config.get', {})]);
  const text = (name) => String(config[name] ?? '').trim();
  const languages = languageCodes(text('languages'));
  return {
    url: `wss://${SERVERS[text('region')] ?? SERVERS.us}/transcribe-websocket`,
    key,
    asked: { model: text('model') || MODEL, ...SOUND, ...(languages.length ? { language_hints: languages } : {}) },
  };
}

/** One dictation, and Soniox's side of it. */
class Dictation {
  #id;
  #socket;
  #stillHere;
  #anySound = false;
  /** What Soniox changes no more, and its guess at what follows. */
  #settled = '';
  #guess = '';
  #shown = '';
  #showing = false;
  /** Settles what the host asked for last, while it waits for Soniox. */
  #waiting;
  /** Why there is no more to come, once it is over. */
  #over;

  constructor(id) {
    this.#id = id;
  }

  /**
   * Connects, and ends once Soniox takes the sound. It says nothing of a wrong key until then, and so
   * is asked for a sign of life right after what it refuses such a key at.
   */
  async begin() {
    const { url, key, asked } = await settings();
    if (this.#over) throw this.#over;
    try {
      this.#socket = new WebSocket(url, ['soniox-api-key', key]);
    } catch {
      // Not even written as a key may be.
      throw new Error(WRONG_KEY);
    }
    let connected = false;
    const lost = () => this.#fail(connected ? 'The connection to Soniox was lost.' : 'Soniox could not be reached.');
    this.#socket.onopen = () => {
      connected = true;
      this.#socket.send(JSON.stringify(asked));
      this.#socket.send(JSON.stringify({ type: 'ping', id: 1 }));
      this.#stillHere = setInterval(() => this.#socket.send(JSON.stringify({ type: 'keepalive' })), STILL_HERE_MS);
    };
    this.#socket.onmessage = ({ data }) => this.#hear(data);
    this.#socket.onerror = lost;
    this.#socket.onclose = lost;
    await this.#answered(BEGINS_WITHIN_MS);
  }

  sound(data) {
    // The host may have sent more before it heard that this is over.
    if (this.#over) return;
    this.#anySound = true;
    this.#socket.send(data);
  }

  /** All that was said, once Soniox has made out the last of it. */
  async finish() {
    if (this.#over) throw this.#over;
    if (this.#anySound) {
      clearInterval(this.#stillHere);
      // Nothing at all, as text, is how Soniox is told that this was all.
      this.#socket.send('');
      await this.#answered(ENDS_WITHIN_MS);
    }
    this.end('It is done.');
    return this.#settled.trim();
  }

  /** Lets go of Soniox, and of what the host waits for. Says whether it did wait. */
  end(why) {
    this.#over ??= new Error(why);
    clearInterval(this.#stillHere);
    this.#socket?.close();
    this.#waiting?.reject(this.#over);
    return Boolean(this.#waiting);
  }

  #answered(withinMs) {
    const late = setTimeout(() => this.#fail('Soniox took too long to answer.'), withinMs);
    return new Promise((resolve, reject) => {
      this.#waiting = { resolve, reject };
    }).finally(() => {
      clearTimeout(late);
      this.#waiting = undefined;
    });
  }

  /** Ends it, and has the person told why at once, also in the middle of what they say. */
  #fail(why) {
    if (this.#over || this.end(why)) return;
    hostCall('speech.failed', { dictation: this.#id, why }).catch((err) => console.error(err.message));
  }

  #hear(data) {
    if (this.#over) return;
    let said;
    try {
      said = JSON.parse(data);
    } catch {
      this.#fail('Soniox answered with something other than text it made out.');
      return;
    }
    const { error_code: code, error_message: message, type, tokens = [], finished } = said;
    if (code) {
      this.#fail(code === 401 ? WRONG_KEY : `Soniox answered ${code}: ${message}`);
      return;
    }
    this.#take(tokens);
    this.#show();
    if (type === 'pong' || finished) this.#waiting?.resolve();
  }

  /** Takes in what Soniox made out since the last time, and its new guess in place of the last. */
  #take(tokens) {
    const said = (settled) => tokens.filter((token) => token.is_final === settled).map((token) => token.text).join('');
    this.#settled += said(true);
    this.#guess = said(false);
  }

  /** Shows the text so far. What comes while the host takes it is shown next, at once. */
  async #show() {
    if (this.#showing) return;
    this.#showing = true;
    try {
      for (let text; !this.#over && (text = (this.#settled + this.#guess).trim()) !== this.#shown; ) {
        this.#shown = text;
        await hostCall('speech.partial', { dictation: this.#id, text });
      }
    } catch (err) {
      console.error(err.message);
    } finally {
      this.#showing = false;
    }
  }
}

serve({
  initialize() {
    // Once the host has its answer, as it takes nothing of a plugin before that. A new key starts this
    // program anew, so there is no more to tell later.
    setImmediate(async () => {
      try {
        const state = await apiKey().then(
          () => ({ state: 'ready' }),
          (err) => ({ state: 'unavailable', why: err.message }),
        );
        await hostCall('speech.status', { recognizer: RECOGNIZER, ...state });
      } catch (err) {
        console.error(err.message);
      }
    });
  },
  async 'speech.start'({ dictation }) {
    const begun = new Dictation(dictation);
    // Before it connects, as it may be called off meanwhile.
    dictations.set(dictation, begun);
    try {
      await begun.begin();
    } catch (err) {
      dictations.delete(dictation);
      throw err;
    }
  },
  'speech.sound'({ dictation, data }) {
    dictations.get(dictation)?.sound(Buffer.from(data, 'base64'));
  },
  async 'speech.finish'({ dictation }) {
    try {
      return { text: await dictations.get(dictation)?.finish() };
    } finally {
      dictations.delete(dictation);
    }
  },
  'speech.cancel'({ dictation }) {
    dictations.get(dictation)?.end('It was called off.');
    dictations.delete(dictation);
  },
});
