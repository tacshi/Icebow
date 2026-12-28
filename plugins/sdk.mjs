// What Icebow's built-in plugins share: the `icebow-plugin/1` conversation with the host over
// stdin and stdout. `icebowd` puts a copy beside each plugin's `server.mjs` when it installs it.
import { createInterface } from 'node:readline';

const HOST_CALL_TIMEOUT_MS = 30000;

/** What every plugin answers, with or without a handler of its own. */
const DEFAULT_REPLIES = { initialize: { protocol: 'icebow-plugin/1' }, shutdown: { ok: true } };

const pendingHostCalls = new Map();
let nextCallId = 1;
let inFlight = 0;
let hostGone = false;
let exiting = false;
let cleanUp = () => {};

function send(frame, sent) {
  process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', ...frame })}\n`, sent);
}

function exit() {
  if (exiting) return;
  exiting = true;
  cleanUp();
  process.exit(0);
}

function exitIfDone() {
  if (hostGone && inFlight === 0) exit();
}

/** Asks the host for `method`, and gives its result. */
export function hostCall(method, params, timeoutMs = HOST_CALL_TIMEOUT_MS) {
  return new Promise((resolve, reject) => {
    if (hostGone) {
      reject(new Error('Host stdin closed'));
      return;
    }
    const id = nextCallId++;
    const timer = setTimeout(() => {
      pendingHostCalls.delete(id);
      reject(new Error(`Host RPC ${method} timed out`));
    }, timeoutMs);
    pendingHostCalls.set(id, (error, result) => {
      clearTimeout(timer);
      pendingHostCalls.delete(id);
      if (error) reject(error);
      else resolve(result);
    });
    send({ id, method, params });
  });
}

function settleHostCall(frame) {
  const settle = pendingHostCalls.get(frame.id);
  if (!settle) return;
  if (frame.error) settle(new Error(frame.error.message || 'Host RPC error'));
  else settle(null, frame.result);
}

async function answer(frame, handlers, strict) {
  const hasId = frame.id !== undefined && frame.id !== null;
  const name = frame.method.replace(/^plugin\./, '');
  let reply;
  try {
    const handler = Object.hasOwn(handlers, name) ? handlers[name] : undefined;
    const standard = Object.hasOwn(DEFAULT_REPLIES, name) ? DEFAULT_REPLIES[name] : undefined;
    if (!handler && !standard && strict) throw new Error(`Unsupported RPC: ${frame.method}`);
    const result = await handler?.(frame.params ?? {});
    reply = { result: result === undefined ? (standard ?? { ok: true }) : result };
  } catch (err) {
    reply = { error: { code: -32000, message: err instanceof Error ? err.message : String(err) } };
  }
  const sent = name === 'shutdown' ? exit : undefined;
  if (hasId) send({ id: frame.id, ...reply }, sent);
  else sent?.();
}

/**
 * Answers the host until it goes away. `handlers` has one function for each `plugin.<name>` the
 * plugin answers, by `<name>`: it takes the params, and what it returns is the reply. Returning
 * nothing replies that all went well. For work to do once the reply is out, use `setImmediate`.
 *
 * `strict` fails requests without a handler, which otherwise get the same reply. `onExit` lets go
 * of what must not outlive the plugin, such as programs it started, however the plugin ends.
 */
export function serve(handlers, { strict = false, onExit } = {}) {
  if (onExit) {
    cleanUp = onExit;
    process.on('SIGTERM', exit);
    process.on('SIGINT', exit);
  }
  // The host may go in the middle of a reply.
  process.stdout.on('error', exit);
  const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
  lines.on('line', async (line) => {
    let frame;
    try {
      frame = JSON.parse(line);
    } catch {
      return;
    }
    if (!frame?.method) {
      if (frame) settleHostCall(frame);
      return;
    }
    inFlight += 1;
    try {
      await answer(frame, handlers, strict);
    } finally {
      inFlight -= 1;
      exitIfDone();
    }
  });
  lines.on('close', () => {
    hostGone = true;
    for (const settle of [...pendingHostCalls.values()]) settle(new Error('Host stdin closed'));
    exitIfDone();
  });
}
