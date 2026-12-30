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

// Shared helpers for chat-bridge plugins (Discord, Slack, and similar bots).

export function chunkMessage(text, maxLen = 1950, hardMax = maxLen + 50) {
  const clean = String(text || '').trim();
  if (!clean) return [];
  if (clean.length <= maxLen) return [clean];
  const chunks = [];
  let rest = clean;
  while (rest.length > maxLen) {
    let splitAt = rest.lastIndexOf('\n\n', maxLen);
    if (splitAt < maxLen * 0.4) splitAt = rest.lastIndexOf('\n', maxLen);
    if (splitAt < maxLen * 0.4) splitAt = rest.lastIndexOf(' ', maxLen);
    if (splitAt < maxLen * 0.2) splitAt = maxLen;
    let piece = rest.slice(0, splitAt).trimEnd();
    rest = rest.slice(splitAt).trimStart();
    const fenceCount = (piece.match(/```/g) || []).length;
    if (fenceCount % 2 === 1 && piece.length + 4 <= hardMax) {
      piece += '\n```';
      rest = '```\n' + rest;
    }
    if (piece) chunks.push(piece);
  }
  if (rest) chunks.push(rest);
  return chunks;
}

export function findMatchingProject(projects, target) {
  const clean = String(target || '').trim();
  if (!clean) return null;
  const lower = clean.toLowerCase();
  return (
    projects.find((p) => String(p?.path || '').trim() === clean) ||
    projects.find((p) => String(p?.name || '').trim().toLowerCase() === lower) ||
    projects.find((p) => String(p?.path || '').trim().toLowerCase().endsWith(`/${lower}`)) ||
    null
  );
}

export async function resolveExplicitProject(rawText) {
  const text = String(rawText || '').trim();
  const match = text.match(/^\[([^\]\r\n]{1,120})\]\s+([\s\S]+)$/);
  if (!match) return null;
  let projects = [];
  try {
    const res = await hostCall('projects.list', {});
    projects = Array.isArray(res?.projects) ? res.projects : [];
  } catch {
    projects = [];
  }
  const tagged = findMatchingProject(projects, match[1]);
  if (tagged?.path) {
    return { prompt: match[2].trim(), folders: [tagged.path] };
  }
  return null;
}

export async function resolveProjectAndPrompt(rawText, defaultProject = '') {
  const text = String(rawText || '').trim();
  const explicit = await resolveExplicitProject(text);
  if (explicit) return explicit;
  let projects = [];
  if (String(defaultProject || '').trim()) {
    try {
      const res = await hostCall('projects.list', {});
      projects = Array.isArray(res?.projects) ? res.projects : [];
    } catch {
      projects = [];
    }
  }
  const fallback = findMatchingProject(projects, defaultProject);
  return { prompt: text, folders: fallback?.path ? [fallback.path] : [] };
}

export async function isSessionLive(sessionId, { requireNoProject = false } = {}) {
  if (!sessionId) return false;
  try {
    const info = await hostCall('sessions.get', { session: sessionId });
    const sess = info?.session;
    if (!sess || sess.archived || sess.settled) return false;
    if (requireNoProject && Array.isArray(sess.projects) && sess.projects.length > 0) return false;
    return true;
  } catch {
    return false;
  }
}

export function createSerialLock() {
  let chain = Promise.resolve();
  return (fn) => {
    const next = chain.then(fn, fn);
    chain = next.catch(() => {});
    return next;
  };
}

export function createKeyedQueue(onError) {
  const chains = new Map();
  return (key, fn) => {
    const prev = chains.get(key) || Promise.resolve();
    let next = prev.then(fn, fn);
    if (onError) {
      next = next.catch((err) => onError(key, err));
    }
    next = next.finally(() => {
      if (chains.get(key) === next) chains.delete(key);
    });
    chains.set(key, next);
    return next;
  };
}

export function resolveHookTarget(payload, fallback, keyField) {
  const meta = payload?.origin_meta;
  if (meta && typeof meta === 'object' && typeof meta[keyField] === 'string' && meta[keyField].trim()) {
    return meta;
  }
  return fallback && typeof fallback === 'object' ? fallback : null;
}

export async function resolveTurnReplyText(session, payload) {
  if (payload?.finished === false) {
    const says = typeof payload?.says === 'string' ? payload.says.trim() : '';
    return `Session paused: ${says || 'turn did not finish.'}`;
  }
  let reply = typeof payload?.reply === 'string' ? payload.reply.trim() : '';
  if (!reply && typeof payload?.turn === 'number') {
    try {
      const fetched = await hostCall('sessions.last_reply', { session, turn: payload.turn });
      if (fetched?.reply?.turn === payload.turn && typeof fetched?.reply?.reply === 'string') {
        reply = fetched.reply.reply.trim();
      }
    } catch {
      // Fallback below.
    }
  }
  if (!reply) {
    const says = typeof payload?.says === 'string' ? payload.says.trim() : '';
    reply = says || 'Done.';
  }
  return reply;
}

export function formatQuestionNotice(items, { heading, bold = '**' }) {
  const lines = [heading];
  for (const q of items) {
    const header = q.header ? `${bold}${q.header}${bold} — ` : '';
    lines.push(`\n${header}${q.text || ''}`);
    if (Array.isArray(q.options) && q.options.length > 0) {
      q.options.forEach((opt, idx) => {
        lines.push(`${idx + 1}. ${opt.name || opt.value}`);
      });
    }
  }
  return lines.join('\n');
}

export function formatApprovalNotice(payload, { bold = '**' }) {
  const title = String(payload?.title || 'Approval needed').trim();
  const what = typeof payload?.what === 'string' ? payload.what.trim() : '';
  const detail = what && what.toLowerCase() !== title.toLowerCase() ? `\n> ${what.slice(0, 300)}` : '';
  return `Waiting for your approval in Icebow: ${bold}${title}${bold}${detail}`;
}

export function createBridgeStore({ targetMapKey, maxBindings = 200, maxHandledSeqs = 256, label = 'bridge' }) {
  let loaded = false;
  let bindings = { mainSessionId: '', [targetMapKey]: {}, bySession: {} };
  const handledSeqs = new Set();

  async function ensureLoaded() {
    if (loaded) return bindings;
    loaded = true;
    try {
      const saved = await hostCall('storage.get', { key: 'bindings' });
      if (saved?.value && typeof saved.value === 'object') {
        bindings = {
          mainSessionId: typeof saved.value.mainSessionId === 'string' ? saved.value.mainSessionId : '',
          [targetMapKey]:
            saved.value[targetMapKey] && typeof saved.value[targetMapKey] === 'object' ? saved.value[targetMapKey] : {},
          bySession: saved.value.bySession && typeof saved.value.bySession === 'object' ? saved.value.bySession : {},
        };
      }
    } catch {
      bindings = { mainSessionId: '', [targetMapKey]: {}, bySession: {} };
    }
    try {
      const seqs = await hostCall('storage.get', { key: 'handled_seqs' });
      if (Array.isArray(seqs?.value)) {
        for (const s of seqs.value) {
          if (typeof s === 'number') handledSeqs.add(s);
        }
      }
    } catch {
      // Ignore missing seq log.
    }
    return bindings;
  }

  async function save() {
    const entries = Object.entries(bindings.bySession).sort((a, b) => (b[1]?.updatedAt || 0) - (a[1]?.updatedAt || 0));
    if (entries.length > maxBindings) {
      const kept = entries.slice(0, maxBindings);
      if (
        bindings.mainSessionId &&
        bindings.bySession[bindings.mainSessionId] &&
        !kept.some(([sid]) => sid === bindings.mainSessionId)
      ) {
        kept.push([bindings.mainSessionId, bindings.bySession[bindings.mainSessionId]]);
      }
      const nextBySession = {};
      const nextTargets = {};
      const keptIds = new Set(kept.map(([sid]) => sid));
      for (const [sid, info] of kept) {
        nextBySession[sid] = info;
      }
      for (const [tk, info] of Object.entries(bindings[targetMapKey])) {
        if (info?.sessionId && keptIds.has(info.sessionId)) {
          nextTargets[tk] = info;
        }
      }
      bindings = { mainSessionId: bindings.mainSessionId, [targetMapKey]: nextTargets, bySession: nextBySession };
    }
    try {
      await hostCall('storage.set', { key: 'bindings', value: bindings });
    } catch (err) {
      process.stderr.write(`Could not save ${label} thread bindings: ${err?.message || err}\n`);
    }
  }

  async function recordHandledSeq(seq) {
    if (typeof seq !== 'number') return true;
    if (handledSeqs.has(seq)) return false;
    handledSeqs.add(seq);
    while (handledSeqs.size > maxHandledSeqs) {
      const oldest = handledSeqs.values().next().value;
      if (oldest === undefined) break;
      handledSeqs.delete(oldest);
    }
    try {
      await hostCall('storage.set', { key: 'handled_seqs', value: [...handledSeqs] });
    } catch {
      // Best effort persistence; in-memory set still deduplicates within this process.
    }
    return true;
  }

  function bind(targetKey, sessionId, targetMeta, extra = {}, { bindTarget = true } = {}) {
    const updatedAt = Date.now();
    const prevTarget = bindings[targetMapKey][targetKey] || {};
    const prevSession = bindings.bySession[sessionId] || {};
    const sessionRecord = { ...prevSession, ...extra, ...targetMeta, sessionId, updatedAt };
    delete sessionRecord.replyQueue;
    bindings.bySession[sessionId] = sessionRecord;
    if (bindTarget) {
      bindings[targetMapKey][targetKey] = { ...prevTarget, ...extra, ...targetMeta, sessionId, updatedAt };
    }
  }

  function setOpenQuestion(sessionId, targetKey, targetMeta, requestId = '') {
    const prev = bindings.bySession[sessionId] || { ...targetMeta, sessionId };
    bindings.bySession[sessionId] = {
      ...prev,
      updatedAt: Date.now(),
      openQuestion: { targetKey, requestId: String(requestId || '') },
    };
  }

  function clearOpenQuestion(sessionId) {
    const existing = bindings.bySession[sessionId];
    if (!existing || !existing.openQuestion) return false;
    delete existing.openQuestion;
    return true;
  }

  function hasOpenQuestion(sessionId, targetKey) {
    return bindings.bySession[sessionId]?.openQuestion?.targetKey === targetKey;
  }

  async function tryReplyOpenQuestion(sessionId, targetKey, text) {
    if (!hasOpenQuestion(sessionId, targetKey)) {
      return { handled: false, error: null };
    }
    try {
      const res = await hostCall('sessions.reply_question', { session: sessionId, text });
      clearOpenQuestion(sessionId);
      await save();
      return { handled: Boolean(res?.answered), error: null };
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      return { handled: true, error: msg };
    }
  }

  return {
    get bindings() {
      return bindings;
    },
    ensureLoaded,
    save,
    recordHandledSeq,
    bind,
    setOpenQuestion,
    clearOpenQuestion,
    hasOpenQuestion,
    tryReplyOpenQuestion,
  };
}
