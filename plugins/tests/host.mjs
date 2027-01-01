// A stand-in for `icebowd`, for the tests of plugins that recognize speech.
import { spawn } from 'node:child_process';
import { EventEmitter, once } from 'node:events';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { after, afterEach } from 'node:test';
import { fileURLToPath } from 'node:url';

const plugins = fileURLToPath(new URL('..', import.meta.url));

/**
 * Installs the plugin `id` as `icebowd` does, with the SDK beside its `server.mjs`. Gives a function
 * that starts it with its `config` and `secrets`, and gives how to ask it, tell it, and hear of it.
 * `node` is what Node.js is given before the program.
 */
export function installed(id, recognizer, node = []) {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), `icebow-${id}-test-`));
  fs.cpSync(path.join(plugins, id), folder, { recursive: true });
  fs.copyFileSync(path.join(plugins, 'sdk.mjs'), path.join(folder, 'sdk.mjs'));
  const running = [];
  // Windows removes no folder that a program still runs in.
  const gone = async (program) => {
    if (program.exitCode !== null || program.signalCode !== null) return;
    const exited = once(program, 'exit');
    program.kill();
    await exited;
  };
  afterEach(() => Promise.all(running.splice(0).map(gone)));
  after(() => fs.rmSync(folder, { recursive: true, force: true }));

  return ({ config = {}, secrets = {} } = {}) => {
    const program = spawn(process.execPath, [...node, 'server.mjs'], { cwd: folder, stdio: ['pipe', 'pipe', 'inherit'] });
    running.push(program);
    const answers = new Map();
    /** What it told of itself and of what it hears, by method, and word of each as it comes. */
    const told = { 'speech.status': [], 'speech.partial': [], 'speech.failed': [] };
    const news = new EventEmitter();
    let next = 1;
    const send = (frame) => program.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...frame })}\n`);
    const answer = ({ method, params }) => {
      if (method === 'config.get') return { config };
      if (method === 'secrets.get') return { value: secrets[params.key] ?? null };
      told[method].push(params);
      news.emit(method);
      return { wanted: true };
    };
    createInterface({ input: program.stdout }).on('line', (line) => {
      const frame = JSON.parse(line);
      if (frame.method) send({ id: frame.id, result: answer(frame) });
      else answers.get(frame.id)(frame);
    });
    const ask = (method, params = {}) =>
      new Promise((resolve, reject) => {
        const id = next++;
        answers.set(id, ({ error, result }) => (error ? reject(new Error(error.message)) : resolve(result)));
        send({ id, method: `plugin.${method}`, params });
      });
    const tell = (method, params) => send({ method: `plugin.${method}`, params });
    return {
      ask,
      tell,
      /** The next thing it tells by `method`. */
      async next(method) {
        while (!told[method].length) await once(news, method);
        return told[method].shift();
      },
      start: (dictation = 'one') => ask('speech.start', { dictation, recognizer, language: 'en' }),
      say: (sound, dictation = 'one') =>
        tell('speech.sound', { dictation, data: Buffer.from(sound).toString('base64') }),
      finish: async (dictation = 'one') => (await ask('speech.finish', { dictation })).text,
    };
  };
}
