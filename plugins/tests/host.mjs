// A stand-in for `icebowd`, for plugin subprocess tests.
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { EventEmitter, once } from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { after, afterEach } from 'node:test';
import { fileURLToPath } from 'node:url';

const plugins = fileURLToPath(new URL('..', import.meta.url));

/** Splits a readable stream strictly on LF (`0x0a`), never on U+2028/U+2029. */
export function onLfLine(stream, handler) {
  let pending = [];
  let len = 0;
  const emit = (buf) => {
    const end = buf.length > 0 && buf[buf.length - 1] === 0x0d ? buf.length - 1 : buf.length;
    const text = buf.subarray(0, end).toString('utf8');
    if (text) handler(text);
  };
  stream.on('data', (chunk) => {
    const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, 'utf8');
    let start = 0;
    for (;;) {
      const nl = buf.indexOf(0x0a, start);
      if (nl === -1) break;
      const piece = buf.subarray(start, nl);
      if (len > 0) {
        pending.push(piece);
        emit(Buffer.concat(pending, len + piece.length));
        pending = [];
        len = 0;
      } else {
        emit(piece);
      }
      start = nl + 1;
    }
    if (start < buf.length) {
      const tail = buf.subarray(start);
      pending.push(tail);
      len += tail.length;
    }
  });
  stream.on('end', () => {
    if (len > 0) {
      emit(Buffer.concat(pending, len));
      pending = [];
      len = 0;
    }
  });
}

export async function waitFor(what, predicate, { timeoutMs = 5000, intervalMs = 20 } = {}) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const value = await predicate();
    if (value) return value;
    await new Promise((r) => setTimeout(r, intervalMs));
  }
  throw new Error(`Timed out waiting for: ${what}`);
}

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
    onLfLine(program.stdout, (line) => {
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

/**
 * Stages a built-in plugin (or inline script with `sdk.mjs`) and spawns it under a fake host.
 * `answer(method, params)` handles plugin->host RPCs; throw an Error to reply with a JSON-RPC error.
 */
export function createPluginHost(idOrScript, { isScript = false } = {}) {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), `icebow-plugin-test-`));
  if (isScript) {
    fs.writeFileSync(path.join(folder, 'server.mjs'), idOrScript, 'utf8');
  } else {
    fs.cpSync(path.join(plugins, idOrScript), folder, { recursive: true });
  }
  fs.copyFileSync(path.join(plugins, 'sdk.mjs'), path.join(folder, 'sdk.mjs'));
  const running = [];
  const gone = async (program) => {
    if (program.exitCode !== null || program.signalCode !== null) return;
    const exited = once(program, 'exit');
    program.kill();
    await exited;
  };
  afterEach(() => Promise.all(running.splice(0).map(gone)));
  after(() => fs.rmSync(folder, { recursive: true, force: true }));

  return ({ env = {}, node = [], config = {}, secrets = {}, storage = new Map(), answer } = {}) => {
    const program = spawn(process.execPath, [...node, 'server.mjs'], {
      cwd: folder,
      env: { ...process.env, ...env },
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    running.push(program);
    const answers = new Map();
    const stderr = [];
    const calls = [];
    let next = 1;
    program.stderr.on('data', (chunk) => stderr.push(chunk.toString('utf8')));
    const writeRaw = (raw) => program.stdin.write(raw);
    const send = (frame) => writeRaw(`${JSON.stringify({ jsonrpc: '2.0', ...frame })}\n`);
    const defaultAnswer = async (method, params) => {
      if (method === 'config.get') return { config };
      if (method === 'secrets.get') return { value: secrets[params?.key] ?? null };
      if (method === 'storage.get') return { value: storage.has(params?.key) ? storage.get(params.key) : null };
      if (method === 'storage.set') {
        storage.set(params?.key, params?.value);
        return { ok: true };
      }
      if (method === 'storage.delete') {
        storage.delete(params?.key);
        return { ok: true };
      }
      if (method === 'canvas.update' || method === 'dock.set_badge') return { ok: true };
      return {};
    };
    onLfLine(program.stdout, async (line) => {
      let frame;
      try {
        frame = JSON.parse(line);
      } catch {
        return;
      }
      if (frame.method) {
        calls.push({ method: frame.method, params: frame.params });
        try {
          const custom = answer ? await answer(frame.method, frame.params, defaultAnswer) : undefined;
          const result = custom === undefined ? await defaultAnswer(frame.method, frame.params) : custom;
          send({ id: frame.id, result });
        } catch (err) {
          send({
            id: frame.id,
            error: {
              code: typeof err?.code === 'number' ? err.code : -32000,
              message: err instanceof Error ? err.message : String(err),
            },
          });
        }
      } else if (answers.has(frame.id)) {
        const cb = answers.get(frame.id);
        answers.delete(frame.id);
        cb(frame);
      }
    });
    const ask = (method, params = {}, timeoutMs = 10000) =>
      new Promise((resolve, reject) => {
        const id = next++;
        const timer = setTimeout(() => {
          answers.delete(id);
          reject(new Error(`Timed out waiting for plugin.${method} (id=${id})`));
        }, timeoutMs);
        answers.set(id, ({ error, result }) => {
          clearTimeout(timer);
          if (error) reject(new Error(error.message));
          else resolve(result);
        });
        send({ id, method: `plugin.${method}`, params });
      });
    const askRaw = (rawJsonLine, expectedId, timeoutMs = 5000) =>
      new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          answers.delete(expectedId);
          reject(new Error(`Timed out waiting for raw frame id=${expectedId}`));
        }, timeoutMs);
        answers.set(expectedId, ({ error, result }) => {
          clearTimeout(timer);
          if (error) reject(new Error(error.message));
          else resolve(result);
        });
        writeRaw(`${rawJsonLine}\n`);
      });
    const tell = (method, params) => send({ method: `plugin.${method}`, params });
    const stop = () => gone(program);
    return { program, folder, ask, askRaw, tell, writeRaw, stop, calls, storage, stderr: () => stderr.join('') };
  };
}

/** Minimal RFC 6455 WebSocket + HTTP test server supporting text, ping, pong, close, and silent drops. */
export class FakeWsConnection extends EventEmitter {
  #socket;
  #buf = Buffer.alloc(0);

  constructor(req, socket) {
    super();
    this.#socket = socket;
    this.req = req;
    this.received = [];
    this.closed = false;
    const accept = createHash('sha1')
      .update(`${req.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest('base64');
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n' +
        `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    socket.on('data', (chunk) => this.#onData(chunk));
    socket.on('error', () => {});
    socket.on('close', () => {
      this.closed = true;
      this.emit('close');
    });
  }

  #onData(chunk) {
    this.#buf = Buffer.concat([this.#buf, chunk]);
    for (;;) {
      if (this.#buf.length < 2) return;
      const opcode = this.#buf[0] & 0x0f;
      const masked = (this.#buf[1] & 0x80) !== 0;
      let payloadLen = this.#buf[1] & 0x7f;
      let offset = 2;
      if (payloadLen === 126) {
        if (this.#buf.length < 4) return;
        payloadLen = this.#buf.readUInt16BE(2);
        offset = 4;
      } else if (payloadLen === 127) {
        if (this.#buf.length < 10) return;
        payloadLen = Number(this.#buf.readBigUInt64BE(2));
        offset = 10;
      }
      const maskLen = masked ? 4 : 0;
      if (this.#buf.length < offset + maskLen + payloadLen) return;
      const mask = masked ? this.#buf.subarray(offset, offset + 4) : null;
      const raw = Buffer.from(this.#buf.subarray(offset + maskLen, offset + maskLen + payloadLen));
      if (mask) {
        for (let i = 0; i < raw.length; i += 1) raw[i] ^= mask[i % 4];
      }
      this.#buf = this.#buf.subarray(offset + maskLen + payloadLen);
      if (opcode === 0x08) {
        this.emit('closeFrame', raw.length >= 2 ? raw.readUInt16BE(0) : 1005);
        if (!this.ignoreCloseHandshake) {
          this.sendFrame(0x08, raw.subarray(0, 2));
          this.#socket.end();
        }
      } else if (opcode === 0x09) {
        this.sendFrame(0x0a, raw);
        this.emit('ping', raw);
      } else if (opcode === 0x0a) {
        this.emit('pong', raw);
      } else if (opcode === 0x01) {
        const text = raw.toString('utf8');
        this.received.push(text);
        this.emit('message', text);
      }
    }
  }

  sendFrame(opcode, payload = Buffer.alloc(0)) {
    if (this.#socket.destroyed) return;
    const body = Buffer.isBuffer(payload) ? payload : Buffer.from(payload);
    let head;
    if (body.length < 126) {
      head = Buffer.from([0x80 | opcode, body.length]);
    } else if (body.length < 65536) {
      head = Buffer.alloc(4);
      head[0] = 0x80 | opcode;
      head[1] = 126;
      head.writeUInt16BE(body.length, 2);
    } else {
      head = Buffer.alloc(10);
      head[0] = 0x80 | opcode;
      head[1] = 127;
      head.writeBigUInt64BE(BigInt(body.length), 2);
    }
    this.#socket.write(Buffer.concat([head, body]));
  }

  sendJson(obj) {
    this.sendFrame(0x01, JSON.stringify(obj));
  }

  ping(data = '') {
    this.sendFrame(0x09, data);
  }

  close(code = 1000) {
    const buf = Buffer.alloc(2);
    buf.writeUInt16BE(code, 0);
    this.sendFrame(0x08, buf);
    this.#socket.end();
  }

  destroy() {
    this.#socket.destroy();
  }
}

export async function createMockServer({ onHttp, onWs } = {}) {
  const connections = [];
  const server = http.createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const bodyText = Buffer.concat(chunks).toString('utf8');
    let bodyJson = null;
    try {
      bodyJson = bodyText ? JSON.parse(bodyText) : null;
    } catch {
      bodyJson = null;
    }
    if (onHttp) {
      await onHttp(req, res, { bodyText, bodyJson });
    } else {
      res.writeHead(404).end();
    }
  });
  server.on('upgrade', (req, socket) => {
    const conn = new FakeWsConnection(req, socket);
    connections.push(conn);
    onWs?.(conn, req);
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  return {
    port,
    httpUrl: `http://127.0.0.1:${port}`,
    wsUrl: `ws://127.0.0.1:${port}`,
    connections,
    async close() {
      for (const conn of connections) conn.destroy();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}
