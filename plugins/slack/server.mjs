import { formatThreadModelSwitch, hostCall, resolveChatFollowup, resolveChatNewSession, serve } from './sdk.mjs';

const SLACK_API_URL = (process.env.SLACK_API_URL || 'https://slack.com/api').replace(/\/+$/, '');
const SLACK_SOCKET_OVERRIDE = (process.env.SLACK_SOCKET_URL || '').trim();
const NOT_CONNECTED_MSG = 'Slack is not connected. Connect your Slack account in Settings → Connectors.';
const MAX_BINDINGS = 200;
const MAX_SEEN_EVENTS = 256;
const MAX_HANDLED_SEQS = 256;
const MAX_RATE_LIMIT_RETRIES = 6;
const DEBOUNCE_MS = Math.max(0, Number(process.env.SLACK_DEBOUNCE_MS ?? 750) || 0);
const CHUNK_PACE_MS = Math.max(0, Number(process.env.SLACK_PACE_MS ?? 250) || 0);

let ownsHost = true;
let config = {
  listen_enabled: false,
  allowed_user_ids: '',
  allowed_channels: '',
  default_project: '',
  reply_model: {},
};
let storageLoaded = false;
let bindings = { byThread: {}, bySession: {} };
const seenEvents = new Set();
const handledSeqs = new Set();
const debounceQueues = new Map();
const flushChains = new Map();
const sendChains = new Map();

const sock = {
  ws: null,
  connecting: false,
  epoch: 0,
  botUserId: '',
  reconnectTimer: null,
  backoffMs: 1000,
  pausedForAuth: false,
  warnedConfig: false,
  warnedAuth: false,
};

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function parseIdSet(raw) {
  const out = new Set();
  for (const part of String(raw || '').split(/[\s,;]+/)) {
    const id = part.trim();
    if (/^[A-Za-z0-9_-]{1,32}$/.test(id)) out.add(id);
  }
  return out;
}

function sanitizeMentions(text) {
  return String(text || '').replace(/<!(channel|here|everyone)(?:\|[^>]*)?>/gi, (m) => `<\u200B${m.slice(1)}`);
}

async function requireAuth() {
  try {
    const res = await hostCall('auth.get_token', { auth_id: 'slack' });
    const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
    if (!token) throw new Error(NOT_CONNECTED_MSG);
    return `Bearer ${token}`;
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (msg === NOT_CONNECTED_MSG || msg.includes('No connected ')) throw new Error(NOT_CONNECTED_MSG);
    throw err instanceof Error ? err : new Error(msg);
  }
}

async function getAppToken() {
  try {
    const res = await hostCall('secrets.get', { key: 'SLACK_APP_TOKEN' });
    return typeof res?.value === 'string' ? res.value.trim() : '';
  } catch {
    return '';
  }
}

async function slackRequest(auth, method, path, body, { retryRateLimit = false } = {}) {
  for (let attempt = 0; attempt <= (retryRateLimit ? MAX_RATE_LIMIT_RETRIES : 0); attempt += 1) {
    const headers = { authorization: auth };
    const init = { method, headers, signal: AbortSignal.timeout(10000) };
    if (body !== undefined) {
      headers['content-type'] = 'application/json; charset=utf-8';
      init.body = JSON.stringify(body);
    }
    const resp = await fetch(`${SLACK_API_URL}${path}`, init);
    let data = null;
    try {
      data = await resp.json();
    } catch {
      // Handled below.
    }
    if (resp.status === 429 && retryRateLimit && attempt < MAX_RATE_LIMIT_RETRIES) {
      const headerRetry = Number(resp.headers.get('retry-after') || 0);
      const bodyRetry = Number(data?.retry_after || 0);
      const retrySecs = Math.max(0.05, bodyRetry || headerRetry || 1);
      await sleep(Math.min(60000, Math.ceil(retrySecs * 1000) + 100));
      continue;
    }
    if (!resp.ok) {
      throw new Error(`Slack API HTTP ${resp.status}`);
    }
    if (data?.ok !== true) {
      const needed = data?.needed ? ` (needed: ${data.needed})` : '';
      throw new Error(`Slack API error: ${data?.error || 'unknown_error'}${needed}`);
    }
    return data;
  }
  throw new Error('Slack API rate limit retries exhausted.');
}

function cleanChannel(raw) {
  const id = String(raw || '').trim();
  if (!id || id.length > 32 || !/^[A-Za-z0-9_-]+$/.test(id)) {
    throw new Error('Invalid Slack channel ID.');
  }
  return id;
}

function threadKeyOf(channel, threadTs) {
  return `${channel}:${threadTs}`;
}

function markSeenEvent(key) {
  if (seenEvents.has(key)) return false;
  seenEvents.add(key);
  if (seenEvents.size > MAX_SEEN_EVENTS) {
    const oldest = seenEvents.values().next().value;
    if (oldest !== undefined) seenEvents.delete(oldest);
  }
  return true;
}

async function ensureStorage() {
  if (storageLoaded) return;
  storageLoaded = true;
  try {
    const saved = await hostCall('storage.get', { key: 'bindings' });
    if (saved?.value && typeof saved.value === 'object') {
      bindings = {
        byThread: saved.value.byThread && typeof saved.value.byThread === 'object' ? saved.value.byThread : {},
        bySession: saved.value.bySession && typeof saved.value.bySession === 'object' ? saved.value.bySession : {},
      };
    }
  } catch {
    bindings = { byThread: {}, bySession: {} };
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
}

async function saveBindings() {
  const entries = Object.entries(bindings.bySession).sort((a, b) => (b[1]?.updatedAt || 0) - (a[1]?.updatedAt || 0));
  if (entries.length > MAX_BINDINGS) {
    const nextBySession = {};
    const nextByThread = {};
    for (const [sid, info] of entries.slice(0, MAX_BINDINGS)) {
      nextBySession[sid] = info;
      if (info?.channel && info?.threadTs) {
        nextByThread[threadKeyOf(info.channel, info.threadTs)] = { ...info, sessionId: sid };
      }
    }
    bindings = { byThread: nextByThread, bySession: nextBySession };
  }
  try {
    await hostCall('storage.set', { key: 'bindings', value: bindings });
  } catch (err) {
    process.stderr.write(`Could not save Slack thread bindings: ${err?.message || err}\n`);
  }
}

async function recordHandledSeq(seq) {
  if (typeof seq !== 'number') return true;
  if (handledSeqs.has(seq)) return false;
  handledSeqs.add(seq);
  while (handledSeqs.size > MAX_HANDLED_SEQS) {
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

function bindThreadSession(channel, threadTs, sessionId) {
  const record = { channel, threadTs, sessionId, updatedAt: Date.now() };
  bindings.byThread[threadKeyOf(channel, threadTs)] = record;
  bindings.bySession[sessionId] = record;
}

function chunkMessage(text, maxLen = 3800) {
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
    if (fenceCount % 2 === 1 && piece.length + 4 <= 3950) {
      piece += '\n```';
      rest = '```\n' + rest;
    }
    if (piece) chunks.push(piece);
  }
  if (rest) chunks.push(rest);
  return chunks;
}

function enqueueSend(key, fn) {
  const prev = sendChains.get(key) || Promise.resolve();
  const next = prev
    .then(fn, fn)
    .catch((err) => {
      process.stderr.write(`Slack outbound send failed for ${key}: ${err?.message || err}\n`);
    })
    .finally(() => {
      if (sendChains.get(key) === next) sendChains.delete(key);
    });
  sendChains.set(key, next);
  return next;
}

async function postReplyNow(channel, threadTs, text) {
  const auth = await requireAuth();
  const chunks = chunkMessage(sanitizeMentions(text), 3800);
  for (let i = 0; i < chunks.length; i += 1) {
    if (i > 0 && CHUNK_PACE_MS > 0) await sleep(CHUNK_PACE_MS);
    const body = { channel, text: chunks[i] };
    if (threadTs) body.thread_ts = threadTs;
    await slackRequest(auth, 'POST', '/chat.postMessage', body, { retryRateLimit: true });
  }
}

function postReply(channel, threadTs, text) {
  const key = threadKeyOf(channel, threadTs || '');
  return enqueueSend(key, () => postReplyNow(channel, threadTs, text));
}

function scheduleFlush(key) {
  const prev = flushChains.get(key) || Promise.resolve();
  const next = prev
    .then(() => flushQueuedMessages(key), () => flushQueuedMessages(key))
    .finally(() => {
      if (flushChains.get(key) === next) flushChains.delete(key);
    });
  flushChains.set(key, next);
}

async function flushQueuedMessages(key) {
  const item = debounceQueues.get(key);
  if (!item) return;
  debounceQueues.delete(key);
  const promptText = item.parts.join('\n').trim();
  if (!promptText || !config.listen_enabled || !ownsHost) return;

  await ensureStorage();
  const existing = bindings.byThread[key];
  let sessionId = existing?.sessionId || '';
  let sessionSummary = null;
  if (sessionId) {
    try {
      const info = await hostCall('sessions.get', { session: sessionId });
      const sess = info?.session;
      if (!sess || sess.archived || sess.settled) {
        sessionId = '';
      } else {
        sessionSummary = sess;
      }
    } catch {
      sessionId = '';
    }
  }

  try {
    if (sessionId) {
      try {
        const answered = await hostCall('sessions.reply_question', { session: sessionId, text: promptText });
        if (answered?.answered) {
          bindThreadSession(item.channel, item.threadTs, sessionId);
          await saveBindings();
          return;
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        void postReply(item.channel, item.threadTs, msg);
        return;
      }
      const followup = await resolveChatFollowup(promptText, sessionSummary);
      if (followup.error) {
        void postReply(item.channel, item.threadTs, followup.error);
        return;
      }
      if (followup.switchOnly) {
        const switchArgs = { session: sessionId };
        if (followup.reset) switchArgs.reset = true;
        if (followup.model) switchArgs.model = followup.model;
        if (followup.effort) switchArgs.effort = followup.effort;
        const switched = await hostCall('sessions.set_model', switchArgs);
        void postReply(item.channel, item.threadTs, formatThreadModelSwitch(switched));
        return;
      }
      if (!followup.prompt) return;
      if (followup.reset) {
        await hostCall('sessions.set_model', { session: sessionId, reset: true });
      }
      const sendArgs = { session: sessionId, prompt: followup.prompt };
      if (followup.model) sendArgs.model = followup.model;
      if (followup.effort) sendArgs.effort = followup.effort;
      if (followup.model || followup.effort) sendArgs.strict_model = true;
      await hostCall('sessions.send', sendArgs);
    } else {
      const resolved = await resolveChatNewSession(promptText, config);
      if (resolved.error) {
        void postReply(item.channel, item.threadTs, resolved.error);
        return;
      }
      if (!resolved.prompt) return;
      const createArgs = { prompt: resolved.prompt, folders: resolved.folders };
      if (resolved.agent) createArgs.agent = resolved.agent;
      if (resolved.model) createArgs.model = resolved.model;
      if (resolved.effort) createArgs.effort = resolved.effort;
      if (resolved.agent || resolved.model || resolved.effort) {
        createArgs.strict_model = resolved.strictModel;
      }
      const created = await hostCall('sessions.create', createArgs);
      sessionId = created?.session || '';
    }
    if (sessionId) {
      bindThreadSession(item.channel, item.threadTs, sessionId);
      await saveBindings();
    }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    process.stderr.write(`Slack wake failed for ${key}: ${msg}\n`);
    void postReply(item.channel, item.threadTs, `Could not start Icebow session: ${msg}`);
  }
}

async function handleSlackEvent(ev) {
  if (!config.listen_enabled || !ownsHost) return;
  if (!ev || (ev.type !== 'app_mention' && ev.type !== 'message')) return;
  if (ev.bot_id || ev.subtype) return;
  const userId = String(ev.user || '').trim();
  if (!userId || userId === sock.botUserId) return;

  const allowedUsers = parseIdSet(config.allowed_user_ids);
  if (allowedUsers.size === 0 || !allowedUsers.has(userId)) return;

  const channel = String(ev.channel || '').trim();
  const ts = String(ev.ts || '').trim();
  if (!channel || !ts) return;

  if (!markSeenEvent(`${channel}:${ts}`)) return;

  await ensureStorage();
  const threadTs = String(ev.thread_ts || ts);
  const key = threadKeyOf(channel, threadTs);
  const existingBinding = bindings.byThread[key];

  const allowedChannels = parseIdSet(config.allowed_channels);
  if (allowedChannels.size > 0 && !allowedChannels.has(channel)) {
    return;
  }

  const rawText = String(ev.text || '');
  const isDm = ev.channel_type === 'im';
  const mentioned =
    ev.type === 'app_mention' || (sock.botUserId && rawText.includes(`<@${sock.botUserId}>`));

  if (!isDm && !existingBinding && !mentioned) return;

  const cleaned = (sock.botUserId ? rawText.replace(new RegExp(`<@${sock.botUserId}>`, 'g'), '') : rawText).trim();
  if (!cleaned) return;

  // Best-effort 👀 reaction so the person sees immediate confirmation.
  try {
    const auth = await requireAuth();
    void slackRequest(auth, 'POST', '/reactions.add', { channel, name: 'eyes', timestamp: ts }).catch(() => {});
  } catch {
    // Best effort.
  }

  const existingQueue = debounceQueues.get(key);
  if (existingQueue) {
    clearTimeout(existingQueue.timer);
    existingQueue.parts.push(cleaned);
    existingQueue.timer = setTimeout(() => scheduleFlush(key), DEBOUNCE_MS);
  } else {
    debounceQueues.set(key, {
      channel,
      threadTs,
      parts: [cleaned],
      timer: setTimeout(() => scheduleFlush(key), DEBOUNCE_MS),
    });
  }
}

function closeSocket() {
  sock.epoch += 1;
  if (sock.reconnectTimer) {
    clearTimeout(sock.reconnectTimer);
    sock.reconnectTimer = null;
  }
  if (sock.ws) {
    const ws = sock.ws;
    sock.ws = null;
    try {
      ws.close(1000, 'closing');
    } catch {
      // Ignore.
    }
  }
  sock.connecting = false;
}

function scheduleReconnect(delayMs) {
  if (sock.reconnectTimer || sock.pausedForAuth || !config.listen_enabled || !ownsHost) return;
  const wait = delayMs ?? sock.backoffMs;
  sock.backoffMs = Math.min(30000, Math.max(1000, sock.backoffMs * 2));
  sock.reconnectTimer = setTimeout(() => {
    sock.reconnectTimer = null;
    void connectSocketMode();
  }, wait);
}

async function connectSocketMode() {
  if (sock.ws || sock.connecting || !config.listen_enabled || !ownsHost || sock.pausedForAuth) return;
  const allowedUsers = parseIdSet(config.allowed_user_ids);
  if (allowedUsers.size === 0) {
    if (!sock.warnedConfig) {
      sock.warnedConfig = true;
      process.stderr.write(
        'Slack listening is enabled, but Allowed Slack user IDs is empty. Add your Slack user ID in Settings → Plugins → Slack.\n',
      );
    }
    return;
  }

  // Claim connecting synchronously BEFORE any await and pin to `epoch` so overlapping reconnects
  // or disabling listening mid-handshake can never open a duplicate or zombie socket.
  sock.connecting = true;
  const epoch = sock.epoch;
  let auth;
  let wsUrl = SLACK_SOCKET_OVERRIDE;
  try {
    try {
      auth = await requireAuth();
      sock.warnedAuth = false;
    } catch (err) {
      if (!sock.warnedAuth) {
        sock.warnedAuth = true;
        process.stderr.write(`${err instanceof Error ? err.message : String(err)}\n`);
      }
      return;
    }
    if (epoch !== sock.epoch || !config.listen_enabled || !ownsHost) return;

    const appToken = await getAppToken();
    if (epoch !== sock.epoch || !config.listen_enabled || !ownsHost) return;

    if (!wsUrl && !appToken) {
      if (!sock.warnedConfig) {
        sock.warnedConfig = true;
        process.stderr.write(
          'Slack listening is enabled, but App-Level Token (SLACK_APP_TOKEN) is not set. Add an xapp-... token with connections:write scope in Settings → Plugins → Slack.\n',
        );
      }
      return;
    }
    sock.warnedConfig = false;

    try {
      const me = await slackRequest(auth, 'POST', '/auth.test');
      if (me?.user_id) sock.botUserId = String(me.user_id);
    } catch {
      // Non-fatal; app_mention events still carry explicit type.
    }
    if (epoch !== sock.epoch || !config.listen_enabled || !ownsHost) return;

    if (!wsUrl) {
      try {
        const opened = await slackRequest(`Bearer ${appToken}`, 'POST', '/apps.connections.open');
        wsUrl = String(opened?.url || '').trim();
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (msg.includes('invalid_auth') || msg.includes('not_authed') || msg.includes('missing_scope')) {
          sock.pausedForAuth = true;
          process.stderr.write(`Slack Socket Mode auth failed: ${msg}\n`);
          return;
        }
        scheduleReconnect();
        return;
      }
    }
    if (epoch !== sock.epoch || !config.listen_enabled || !ownsHost) return;
    if (!wsUrl) {
      scheduleReconnect();
      return;
    }
  } finally {
    if (!sock.ws) sock.connecting = false;
  }

  let ws;
  try {
    ws = new WebSocket(wsUrl);
  } catch (err) {
    sock.connecting = false;
    process.stderr.write(`Slack Socket Mode connect failed: ${err?.message || err}\n`);
    scheduleReconnect();
    return;
  }
  sock.ws = ws;
  sock.connecting = true;

  ws.addEventListener('open', () => {
    if (sock.ws !== ws || epoch !== sock.epoch || !config.listen_enabled || !ownsHost) {
      try {
        ws.close(1000, 'stale');
      } catch {
        // Ignore.
      }
      return;
    }
    sock.connecting = false;
  });

  ws.addEventListener('message', (event) => {
    if (sock.ws !== ws || epoch !== sock.epoch) return;
    let frame;
    try {
      frame = JSON.parse(typeof event.data === 'string' ? event.data : String(event.data));
    } catch {
      return;
    }
    if (frame?.envelope_id && sock.ws === ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ envelope_id: frame.envelope_id }));
    }
    if (frame?.type === 'hello') {
      sock.backoffMs = 1000;
      return;
    }
    if (frame?.type === 'disconnect') {
      try {
        ws.close(1000, 'disconnect_requested');
      } catch {
        // Ignore.
      }
      return;
    }
    if (frame?.type === 'events_api' && frame?.payload?.event) {
      void handleSlackEvent(frame.payload.event);
    }
  });

  ws.addEventListener('close', () => {
    if (sock.ws !== ws) return;
    sock.ws = null;
    sock.connecting = false;
    scheduleReconnect();
  });

  ws.addEventListener('error', () => {
    // Close event handles cleanup and reconnect backoff.
  });
}

function reconcileSocket() {
  if (!config.listen_enabled || !ownsHost) {
    closeSocket();
    return;
  }
  sock.pausedForAuth = false;
  if (!sock.ws && !sock.connecting) {
    void connectSocketMode();
  }
}

function formatQuestionNotice(items) {
  const lines = ['Icebow has a question for you (reply in this thread to answer):'];
  for (const q of items) {
    const header = q.header ? `*${q.header}* — ` : '';
    lines.push(`\n${header}${q.text || ''}`);
    if (Array.isArray(q.options) && q.options.length > 0) {
      q.options.forEach((opt, idx) => {
        lines.push(`${idx + 1}. ${opt.name || opt.value}`);
      });
    }
  }
  return lines.join('\n');
}

async function handleHook({ seq, event, session, payload }) {
  if (!session || !config.listen_enabled || !ownsHost) return { ok: true };
  // Only relay turns originated by this Slack plugin — never leak human-typed Icebow turns.
  if (payload?.origin_plugin !== 'slack') return { ok: true };

  await ensureStorage();
  const binding = bindings.bySession[session];
  if (!binding?.channel) return { ok: true };
  if (!(await recordHandledSeq(seq))) return { ok: true };

  if (event === 'session.turn.after') {
    let reply = '';
    if (payload?.finished === false) {
      const says = typeof payload?.says === 'string' ? payload.says.trim() : '';
      reply = `Session paused: ${says || 'turn did not finish.'}`;
    } else {
      reply = typeof payload?.reply === 'string' ? payload.reply.trim() : '';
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
    }
    // Acknowledge hook immediately; send chunks asynchronously with rate-limit backoff.
    void postReply(binding.channel, binding.threadTs, reply);
  } else if (event === 'session.asked') {
    const items = Array.isArray(payload?.question_items) ? payload.question_items : [];
    if (items.length > 0) {
      void postReply(binding.channel, binding.threadTs, formatQuestionNotice(items));
    } else {
      const title = String(payload?.title || 'Approval needed').trim();
      const what = typeof payload?.what === 'string' ? payload.what.trim() : '';
      const detail = what && what.toLowerCase() !== title.toLowerCase() ? `\n> ${what.slice(0, 300)}` : '';
      void postReply(binding.channel, binding.threadTs, `Waiting for your approval in Icebow: *${title}*${detail}`);
    }
  }
  return { ok: true };
}

async function handleTool(tool, args = {}) {
  const auth = await requireAuth();
  if (tool === 'list_channels') {
    const limit = Math.min(200, Math.max(1, Number.parseInt(args.limit ?? 100, 10) || 100));
    let data;
    try {
      data = await slackRequest(
        auth,
        'GET',
        `/conversations.list?types=public_channel,private_channel&exclude_archived=true&limit=${limit}`,
      );
    } catch (err) {
      if (String(err?.message || '').includes('missing_scope')) {
        data = await slackRequest(
          auth,
          'GET',
          `/conversations.list?types=public_channel&exclude_archived=true&limit=${limit}`,
        );
      } else {
        throw err;
      }
    }
    const q = String(args.query || '').trim().toLowerCase();
    const channels = (Array.isArray(data.channels) ? data.channels : []).filter((c) => {
      if (!q) return true;
      const name = String(c?.name || '').toLowerCase();
      const topic = String(c?.topic?.value || '').toLowerCase();
      return name.includes(q) || topic.includes(q);
    });
    if (channels.length === 0) return { text: 'No matching Slack channels found.' };
    const lines = channels.map((c) => {
      const prefix = c.is_private ? '[private] #' : '#';
      const topic = c?.topic?.value ? ` — ${c.topic.value}` : '';
      return `- ${prefix}${c.name} (${c.id})${topic}`;
    });
    return { text: lines.join('\n') };
  }
  if (tool === 'read_messages') {
    const channel = cleanChannel(args.channel);
    const limit = Math.min(100, Math.max(1, Number.parseInt(args.limit ?? 20, 10) || 20));
    const data = await slackRequest(
      auth,
      'GET',
      `/conversations.history?channel=${encodeURIComponent(channel)}&limit=${limit}`,
    );
    const msgs = Array.isArray(data.messages) ? data.messages.slice().reverse() : [];
    if (msgs.length === 0) return { text: 'No messages in this channel.' };
    const lines = msgs.map((m) => {
      const who = m.user || m.bot_id || 'unknown';
      return `- [${m.ts || ''}] ${who}: ${m.text || ''}`;
    });
    return { text: lines.join('\n') };
  }
  if (tool === 'post_message') {
    const channel = cleanChannel(args.channel);
    const allowedChannels = parseIdSet(config.allowed_channels);
    if (allowedChannels.size > 0 && !allowedChannels.has(channel)) {
      throw new Error(`Channel ${channel} is not in Allowed channel IDs.`);
    }
    const text = String(args.text || '').trim();
    if (!text) throw new Error('`text` is required.');
    const body = { channel, text: sanitizeMentions(text) };
    if (args.thread_ts) body.thread_ts = String(args.thread_ts).trim();
    const data = await slackRequest(auth, 'POST', '/chat.postMessage', body, { retryRateLimit: true });
    return { text: `Posted message to ${channel} (ts=${data.ts || ''}).` };
  }
  if (tool === 'search_messages') {
    const q = String(args.query || '').trim();
    if (!q) throw new Error('`query` is required.');
    const count = Math.min(50, Math.max(1, Number.parseInt(args.count ?? 20, 10) || 20));
    const data = await slackRequest(
      auth,
      'GET',
      `/search.messages?query=${encodeURIComponent(q)}&count=${count}`,
    );
    const matches = Array.isArray(data?.messages?.matches) ? data.messages.matches : [];
    if (matches.length === 0) return { text: 'No matching Slack messages found.' };
    const lines = matches.map((m) => {
      const ch = m?.channel?.name ? `#${m.channel.name}` : m?.channel?.id || '';
      const who = m.username || m.user || 'unknown';
      return `- [${ch}] ${who}: ${m.text || ''}`;
    });
    return { text: lines.join('\n') };
  }
  throw new Error(`Unknown slack tool: ${tool}`);
}

function cleanup() {
  closeSocket();
  for (const entry of debounceQueues.values()) clearTimeout(entry.timer);
  debounceQueues.clear();
}

serve(
  {
    initialize: (params) => {
      if (params?.config && typeof params.config === 'object') {
        config = { ...config, ...params.config };
      }
      if (typeof params?.owns_host === 'boolean') {
        ownsHost = params.owns_host;
      }
      setImmediate(reconcileSocket);
      return { protocol: 'icebow-plugin/1', ready: true };
    },
    config_changed: (params) => {
      if (params?.config && typeof params.config === 'object') {
        const wasEnabled = Boolean(config.listen_enabled);
        config = { ...config, ...params.config };
        sock.warnedConfig = false;
        sock.warnedAuth = false;
        if (!config.listen_enabled || !ownsHost) {
          closeSocket();
        } else if (!wasEnabled || !sock.ws) {
          sock.pausedForAuth = false;
          setImmediate(reconcileSocket);
        }
      }
      return { ok: true };
    },
    host_changed: (params) => {
      if (typeof params?.owns_host === 'boolean') {
        ownsHost = params.owns_host;
        setImmediate(reconcileSocket);
      }
      return { ok: true };
    },
    connector_changed: () => {
      sock.pausedForAuth = false;
      sock.warnedAuth = false;
      closeSocket();
      setImmediate(reconcileSocket);
      return { ok: true };
    },
    hook: (params) => handleHook(params),
    tool_call: ({ tool, arguments: args }) => handleTool(tool, args),
    shutdown: () => {
      cleanup();
      return { ok: true };
    },
  },
  { onExit: cleanup },
);
