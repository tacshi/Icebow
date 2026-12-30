import { formatThreadModelSwitch, hostCall, resolveChatFollowup, resolveChatNewSession, serve } from './sdk.mjs';

const DISCORD_API_URL = (process.env.DISCORD_API_URL || 'https://discord.com/api/v10').replace(/\/+$/, '');
const DISCORD_GATEWAY_OVERRIDE = (process.env.DISCORD_GATEWAY_URL || '').trim();
const NOT_CONNECTED_MSG = 'Discord is not connected. Connect your Discord account in Settings → Connectors.';
const MAX_BINDINGS = 200;
const MAX_HANDLED_SEQS = 256;
const MAX_RATE_LIMIT_RETRIES = 6;
const DEBOUNCE_MS = Math.max(0, Number(process.env.DISCORD_DEBOUNCE_MS ?? 750) || 0);
const CHUNK_PACE_MS = Math.max(0, Number(process.env.DISCORD_PACE_MS ?? 250) || 0);
const TYPING_INTERVAL_MS = 8000;
const TYPING_MAX_MS = 5 * 60 * 1000;
const INTENTS_BASE = (1 << 0) | (1 << 9) | (1 << 12); // GUILDS | GUILD_MESSAGES | DIRECT_MESSAGES
const INTENTS_WITH_CONTENT = INTENTS_BASE | (1 << 15); // + MESSAGE_CONTENT
const FATAL_CLOSE_CODES = new Set([4004, 4010, 4011, 4012, 4013]);

let ownsHost = true;
let config = {
  listen_enabled: false,
  allowed_user_ids: '',
  allowed_channels: '',
  default_project: '',
  reply_model: {},
  create_threads: true,
};
let storageLoaded = false;
let bindings = { byChannel: {}, bySession: {} };
const handledSeqs = new Set();
const debounceQueues = new Map();
const flushChains = new Map();
const sendChains = new Map();
const typingTimers = new Map();

const gw = {
  ws: null,
  connecting: false,
  epoch: 0,
  botUserId: '',
  sessionId: '',
  resumeUrl: '',
  lastSeq: null,
  heartbeatTimer: null,
  jitterTimer: null,
  heartbeatAcked: true,
  reconnectTimer: null,
  backoffMs: 1000,
  useContentIntent: true,
  pausedForAuth: false,
  warnedNoUsers: false,
  warnedAuth: false,
};

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function parseIdSet(raw) {
  const out = new Set();
  for (const part of String(raw || '').split(/[\s,;]+/)) {
    const id = part.trim();
    if (/^[0-9]{1,32}$/.test(id)) out.add(id);
  }
  return out;
}

async function requireAuth(requireBot = false) {
  let res;
  try {
    res = await hostCall('auth.get_token', { auth_id: 'discord' });
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (msg === NOT_CONNECTED_MSG || msg.includes('No connected ')) throw new Error(NOT_CONNECTED_MSG);
    throw err instanceof Error ? err : new Error(msg);
  }
  const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
  if (!token) throw new Error(NOT_CONNECTED_MSG);
  if (res.credential === 'api_key') {
    const raw = token.replace(/^bot\s+/i, '').trim();
    return `Bot ${raw}`;
  }
  if (requireBot) {
    throw new Error(
      'Discord channel tools and Gateway listening require a Discord Bot token. Connect a Bot token in Settings → Connectors → Discord.',
    );
  }
  return `Bearer ${token}`;
}

async function discordRequest(auth, method, path, body, { retryRateLimit = false } = {}) {
  for (let attempt = 0; attempt <= (retryRateLimit ? MAX_RATE_LIMIT_RETRIES : 0); attempt += 1) {
    const headers = { authorization: auth };
    const init = { method, headers, signal: AbortSignal.timeout(10000) };
    if (body !== undefined) {
      headers['content-type'] = 'application/json';
      init.body = JSON.stringify(body);
    }
    const resp = await fetch(`${DISCORD_API_URL}${path}`, init);
    let data = null;
    try {
      data = await resp.json();
    } catch {
      // Endpoints like /typing return 204 No Content.
    }
    if (resp.status === 429 && retryRateLimit && attempt < MAX_RATE_LIMIT_RETRIES) {
      const headerRetry = Number(resp.headers.get('retry-after') || 0);
      const bodyRetry = Number(data?.retry_after || 0);
      const retrySecs = Math.max(0.05, bodyRetry || headerRetry || 1);
      await sleep(Math.min(60000, Math.ceil(retrySecs * 1000) + 100));
      continue;
    }
    if (!resp.ok) {
      const detail = data?.message || '';
      throw new Error(detail ? `Discord API HTTP ${resp.status}: ${detail}` : `Discord API HTTP ${resp.status}`);
    }
    return data;
  }
  throw new Error('Discord API rate limit retries exhausted.');
}

function cleanSnowflake(raw, label) {
  const id = String(raw || '').trim();
  if (!id || id.length > 32 || !/^[0-9]+$/.test(id)) {
    throw new Error(`Invalid Discord ${label}.`);
  }
  return id;
}

async function ensureStorage() {
  if (storageLoaded) return;
  storageLoaded = true;
  try {
    const saved = await hostCall('storage.get', { key: 'bindings' });
    if (saved?.value && typeof saved.value === 'object') {
      bindings = {
        byChannel: saved.value.byChannel && typeof saved.value.byChannel === 'object' ? saved.value.byChannel : {},
        bySession: saved.value.bySession && typeof saved.value.bySession === 'object' ? saved.value.bySession : {},
      };
    }
  } catch {
    bindings = { byChannel: {}, bySession: {} };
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
    const nextByChannel = {};
    for (const [sid, info] of entries.slice(0, MAX_BINDINGS)) {
      nextBySession[sid] = info;
      if (info?.channelId) nextByChannel[info.channelId] = { ...info, sessionId: sid };
    }
    bindings = { byChannel: nextByChannel, bySession: nextBySession };
  }
  try {
    await hostCall('storage.set', { key: 'bindings', value: bindings });
  } catch (err) {
    process.stderr.write(`Could not save Discord thread bindings: ${err?.message || err}\n`);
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

function bindChannelSession(channelId, sessionId, extra = {}) {
  const updatedAt = Date.now();
  const prev = bindings.byChannel[channelId] || {};
  const record = { ...prev, ...extra, channelId, sessionId, updatedAt };
  bindings.byChannel[channelId] = record;
  bindings.bySession[sessionId] = record;
}

function chunkMessage(text, maxLen = 1950) {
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
    if (fenceCount % 2 === 1 && piece.length + 4 <= 2000) {
      piece += '\n```';
      rest = '```\n' + rest;
    }
    if (piece) chunks.push(piece);
  }
  if (rest) chunks.push(rest);
  return chunks;
}

function startTyping(sessionId, channelId) {
  stopTyping(sessionId);
  const startedAt = Date.now();
  const ping = async () => {
    if (Date.now() - startedAt > TYPING_MAX_MS) {
      stopTyping(sessionId);
      return;
    }
    try {
      const auth = await requireAuth(true);
      await discordRequest(auth, 'POST', `/channels/${channelId}/typing`);
    } catch {
      // Best effort.
    }
  };
  void ping();
  const timer = setInterval(ping, TYPING_INTERVAL_MS);
  typingTimers.set(sessionId, timer);
}

function stopTyping(sessionId) {
  const timer = typingTimers.get(sessionId);
  if (timer) {
    clearInterval(timer);
    typingTimers.delete(sessionId);
  }
}

function enqueueSend(channelId, fn) {
  const prev = sendChains.get(channelId) || Promise.resolve();
  const next = prev
    .then(fn, fn)
    .catch((err) => {
      process.stderr.write(`Discord outbound send failed for channel ${channelId}: ${err?.message || err}\n`);
    })
    .finally(() => {
      if (sendChains.get(channelId) === next) sendChains.delete(channelId);
    });
  sendChains.set(channelId, next);
  return next;
}

async function postToChannelNow(channelId, text, replyToId = '') {
  const auth = await requireAuth(true);
  const chunks = chunkMessage(text, 1950);
  for (let i = 0; i < chunks.length; i += 1) {
    if (i > 0 && CHUNK_PACE_MS > 0) await sleep(CHUNK_PACE_MS);
    const body = {
      content: chunks[i],
      allowed_mentions: { parse: [] },
    };
    if (i === 0 && replyToId) {
      body.message_reference = { message_id: replyToId, fail_if_not_exists: false };
    }
    await discordRequest(auth, 'POST', `/channels/${channelId}/messages`, body, { retryRateLimit: true });
  }
}

function postToChannel(channelId, text, replyToId = '') {
  return enqueueSend(channelId, () => postToChannelNow(channelId, text, replyToId));
}

function scheduleFlush(channelId) {
  const prev = flushChains.get(channelId) || Promise.resolve();
  const next = prev
    .then(() => flushQueuedMessages(channelId), () => flushQueuedMessages(channelId))
    .finally(() => {
      if (flushChains.get(channelId) === next) flushChains.delete(channelId);
    });
  flushChains.set(channelId, next);
}

async function flushQueuedMessages(channelId) {
  const item = debounceQueues.get(channelId);
  if (!item) return;
  debounceQueues.delete(channelId);
  const promptText = item.parts.join('\n').trim();
  if (!promptText || !config.listen_enabled || !ownsHost) return;

  await ensureStorage();
  const existing = bindings.byChannel[channelId];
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
          bindChannelSession(channelId, sessionId, {
            lastMessageId: item.lastMessageId,
            isThread: item.isThread,
          });
          await saveBindings();
          startTyping(sessionId, channelId);
          return;
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        void postToChannel(channelId, msg, item.isThread ? '' : item.lastMessageId);
        return;
      }
      const followup = await resolveChatFollowup(promptText, sessionSummary);
      if (followup.error) {
        void postToChannel(channelId, followup.error, item.isThread ? '' : item.lastMessageId);
        return;
      }
      if (followup.switchOnly) {
        const switchArgs = { session: sessionId };
        if (followup.reset) switchArgs.reset = true;
        if (followup.model) switchArgs.model = followup.model;
        if (followup.effort) switchArgs.effort = followup.effort;
        const switched = await hostCall('sessions.set_model', switchArgs);
        void postToChannel(channelId, formatThreadModelSwitch(switched), item.isThread ? '' : item.lastMessageId);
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
        void postToChannel(channelId, resolved.error, item.isThread ? '' : item.lastMessageId);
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
      bindChannelSession(channelId, sessionId, {
        lastMessageId: item.lastMessageId,
        isThread: item.isThread,
        parentChannelId: item.parentChannelId || existing?.parentChannelId || '',
      });
      await saveBindings();
      startTyping(sessionId, channelId);
    }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    process.stderr.write(`Discord wake failed for channel ${channelId}: ${msg}\n`);
    void postToChannel(channelId, `Could not start Icebow session: ${msg}`, item.isThread ? '' : item.lastMessageId);
  }
}

async function handleInboundMessage(msg) {
  if (!config.listen_enabled || !ownsHost) return;
  if (!msg || !msg.author || msg.author.bot) return;
  const authorId = String(msg.author.id || '');
  if (!authorId || authorId === gw.botUserId) return;

  const allowedUsers = parseIdSet(config.allowed_user_ids);
  if (allowedUsers.size === 0 || !allowedUsers.has(authorId)) return;

  await ensureStorage();
  const channelId = String(msg.channel_id || '');
  if (!channelId) return;

  const existingBinding = bindings.byChannel[channelId];
  const isDm = !msg.guild_id;
  const isBoundThread = Boolean(existingBinding?.isThread);
  const allowedChannels = parseIdSet(config.allowed_channels);
  const allowedThread = Boolean(
    isBoundThread && (!existingBinding?.parentChannelId || allowedChannels.has(existingBinding.parentChannelId)),
  );
  if (allowedChannels.size > 0 && !allowedChannels.has(channelId) && !allowedThread) {
    return;
  }

  const rawContent = String(msg.content || '');
  const mentioned =
    (Array.isArray(msg.mentions) && msg.mentions.some((u) => String(u?.id || '') === gw.botUserId)) ||
    (gw.botUserId && new RegExp(`<@!?${gw.botUserId}>`).test(rawContent));

  // Only continue without an @mention in DMs or dedicated bot-bound threads; never capture a whole
  // guild channel when `create_threads` is turned off.
  if (!isDm && !isBoundThread && !mentioned) return;

  const cleaned = (gw.botUserId ? rawContent.replace(new RegExp(`<@!?${gw.botUserId}>`, 'g'), '') : rawContent).trim();
  const attachments = Array.isArray(msg.attachments)
    ? msg.attachments
        .map((a) => (a?.url ? `[Attachment: ${a.filename || 'file'}](${a.url})` : ''))
        .filter(Boolean)
    : [];
  const combined = [cleaned, ...attachments].filter(Boolean).join('\n').trim();
  if (!combined) return;

  let targetChannelId = channelId;
  let isThread = isBoundThread;
  let parentChannelId = existingBinding?.parentChannelId || '';
  if (!isDm && !isBoundThread && config.create_threads !== false) {
    try {
      const auth = await requireAuth(true);
      const threadName = combined.replace(/\s+/g, ' ').slice(0, 90) || 'Icebow session';
      const thread = await discordRequest(auth, 'POST', `/channels/${channelId}/messages/${msg.id}/threads`, {
        name: threadName,
        auto_archive_duration: 1440,
      });
      if (thread?.id) {
        targetChannelId = String(thread.id);
        isThread = true;
        parentChannelId = channelId;
      }
    } catch {
      // Fall back to replying in the current channel if thread creation is unavailable.
    }
  }

  try {
    const auth = await requireAuth(true);
    void discordRequest(auth, 'POST', `/channels/${targetChannelId}/typing`).catch(() => {});
  } catch {
    // Best effort.
  }

  const existingQueue = debounceQueues.get(targetChannelId);
  if (existingQueue) {
    clearTimeout(existingQueue.timer);
    existingQueue.parts.push(combined);
    existingQueue.lastMessageId = String(msg.id || '');
    existingQueue.timer = setTimeout(() => scheduleFlush(targetChannelId), DEBOUNCE_MS);
  } else {
    const entry = {
      parts: [combined],
      lastMessageId: String(msg.id || ''),
      isThread,
      parentChannelId,
      timer: setTimeout(() => scheduleFlush(targetChannelId), DEBOUNCE_MS),
    };
    debounceQueues.set(targetChannelId, entry);
  }
}

function clearHeartbeat() {
  if (gw.jitterTimer) {
    clearTimeout(gw.jitterTimer);
    gw.jitterTimer = null;
  }
  if (gw.heartbeatTimer) {
    clearInterval(gw.heartbeatTimer);
    gw.heartbeatTimer = null;
  }
}

function closeGateway(resetSession = false) {
  gw.epoch += 1;
  if (gw.reconnectTimer) {
    clearTimeout(gw.reconnectTimer);
    gw.reconnectTimer = null;
  }
  clearHeartbeat();
  if (gw.ws) {
    const ws = gw.ws;
    gw.ws = null;
    try {
      ws.close(1000, 'closing');
    } catch {
      // Ignore close error.
    }
  }
  gw.connecting = false;
  if (resetSession) {
    gw.sessionId = '';
    gw.resumeUrl = '';
    gw.lastSeq = null;
  }
}

function scheduleReconnect(delayMs) {
  if (gw.reconnectTimer || gw.pausedForAuth || !config.listen_enabled || !ownsHost) return;
  const wait = delayMs ?? gw.backoffMs;
  gw.backoffMs = Math.min(30000, Math.max(1000, gw.backoffMs * 2));
  gw.reconnectTimer = setTimeout(() => {
    gw.reconnectTimer = null;
    void connectGateway();
  }, wait);
}

function gatewayWsUrl(base) {
  const clean = String(base || 'wss://gateway.discord.gg').replace(/\/+$/, '');
  return clean.includes('?') ? clean : `${clean}/?v=10&encoding=json`;
}

async function resolveGatewayUrl(auth) {
  if (DISCORD_GATEWAY_OVERRIDE) return gatewayWsUrl(DISCORD_GATEWAY_OVERRIDE);
  if (gw.resumeUrl && gw.sessionId) return gatewayWsUrl(gw.resumeUrl);
  try {
    const info = await discordRequest(auth, 'GET', '/gateway/bot');
    if (info?.url) return gatewayWsUrl(info.url);
  } catch {
    // Fall back to default Discord Gateway endpoint.
  }
  return gatewayWsUrl('wss://gateway.discord.gg');
}

async function connectGateway() {
  if (gw.ws || gw.connecting || !config.listen_enabled || !ownsHost || gw.pausedForAuth) return;
  const allowedUsers = parseIdSet(config.allowed_user_ids);
  if (allowedUsers.size === 0) {
    if (!gw.warnedNoUsers) {
      gw.warnedNoUsers = true;
      process.stderr.write(
        'Discord listening is enabled, but Allowed Discord user IDs is empty. Add your Discord user ID in Settings → Plugins → Discord.\n',
      );
    }
    return;
  }
  gw.warnedNoUsers = false;

  // Claim connecting synchronously BEFORE any await and pin to `epoch` so overlapping reconnects
  // or disabling listening mid-handshake can never open a duplicate or zombie socket.
  gw.connecting = true;
  const epoch = gw.epoch;
  let auth;
  let url;
  try {
    try {
      auth = await requireAuth(true);
      gw.warnedAuth = false;
    } catch (err) {
      if (!gw.warnedAuth) {
        gw.warnedAuth = true;
        process.stderr.write(`${err instanceof Error ? err.message : String(err)}\n`);
      }
      return;
    }
    if (epoch !== gw.epoch || !config.listen_enabled || !ownsHost) return;

    url = await resolveGatewayUrl(auth);
    if (epoch !== gw.epoch || !config.listen_enabled || !ownsHost) return;
  } catch (err) {
    process.stderr.write(`Discord Gateway setup failed: ${err?.message || err}\n`);
    scheduleReconnect();
    return;
  } finally {
    if (!gw.ws) gw.connecting = false;
  }

  const rawToken = auth.replace(/^Bot\s+/i, '').trim();
  let ws;
  try {
    ws = new WebSocket(url);
  } catch (err) {
    gw.connecting = false;
    process.stderr.write(`Discord Gateway connect failed: ${err?.message || err}\n`);
    scheduleReconnect();
    return;
  }
  gw.ws = ws;
  gw.connecting = true;

  const sendPayload = (payload) => {
    if (gw.ws === ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify(payload));
    }
  };

  ws.addEventListener('open', () => {
    if (gw.ws !== ws || epoch !== gw.epoch || !config.listen_enabled || !ownsHost) {
      try {
        ws.close(1000, 'stale');
      } catch {
        // Ignore.
      }
      return;
    }
    gw.connecting = false;
  });

  ws.addEventListener('message', (event) => {
    if (gw.ws !== ws || epoch !== gw.epoch) return;
    let msg;
    try {
      msg = JSON.parse(typeof event.data === 'string' ? event.data : String(event.data));
    } catch {
      return;
    }
    if (typeof msg.s === 'number') gw.lastSeq = msg.s;
    if (msg.op === 10) {
      const interval = Math.max(5000, Number(msg.d?.heartbeat_interval) || 41250);
      gw.heartbeatAcked = true;
      clearHeartbeat();
      const beat = () => {
        if (!gw.heartbeatAcked) {
          try {
            ws.close(4000, 'heartbeat_timeout');
          } catch {
            // Ignore.
          }
          return;
        }
        gw.heartbeatAcked = false;
        sendPayload({ op: 1, d: gw.lastSeq });
      };
      gw.jitterTimer = setTimeout(() => {
        gw.jitterTimer = null;
        beat();
      }, Math.floor(Math.random() * Math.min(interval, 5000)));
      gw.heartbeatTimer = setInterval(beat, interval);
      if (gw.sessionId && gw.lastSeq !== null) {
        sendPayload({ op: 6, d: { token: rawToken, session_id: gw.sessionId, seq: gw.lastSeq } });
      } else {
        sendPayload({
          op: 2,
          d: {
            token: rawToken,
            intents: gw.useContentIntent ? INTENTS_WITH_CONTENT : INTENTS_BASE,
            properties: { os: process.platform, browser: 'icebow', device: 'icebow' },
          },
        });
      }
      return;
    }
    if (msg.op === 11) {
      gw.heartbeatAcked = true;
      return;
    }
    if (msg.op === 1) {
      sendPayload({ op: 1, d: gw.lastSeq });
      return;
    }
    if (msg.op === 7) {
      try {
        ws.close(4000, 'reconnect');
      } catch {
        // Ignore.
      }
      return;
    }
    if (msg.op === 9) {
      if (msg.d === false) {
        gw.sessionId = '';
        gw.resumeUrl = '';
        gw.lastSeq = null;
      }
      try {
        ws.close(4000, 'invalid_session');
      } catch {
        // Ignore.
      }
      return;
    }
    if (msg.op === 0) {
      if (msg.t === 'READY') {
        gw.botUserId = String(msg.d?.user?.id || '');
        gw.sessionId = String(msg.d?.session_id || '');
        gw.resumeUrl = String(msg.d?.resume_gateway_url || '');
        gw.backoffMs = 1000;
      } else if (msg.t === 'MESSAGE_CREATE') {
        void handleInboundMessage(msg.d);
      }
    }
  });

  ws.addEventListener('close', (event) => {
    if (gw.ws !== ws) return;
    gw.ws = null;
    gw.connecting = false;
    clearHeartbeat();
    const code = Number(event.code || 0);
    if (code === 4014 && gw.useContentIntent) {
      gw.useContentIntent = false;
      gw.sessionId = '';
      gw.resumeUrl = '';
      gw.lastSeq = null;
      process.stderr.write(
        'Discord Gateway refused Message Content Intent (4014); falling back to @mentions and DMs. Enable Message Content Intent in the Discord Developer Portal for thread replies without @mentions.\n',
      );
      scheduleReconnect(1000);
      return;
    }
    if (FATAL_CLOSE_CODES.has(code) || code === 4014) {
      gw.pausedForAuth = true;
      process.stderr.write(`Discord Gateway closed with code ${code}; check your Bot token and intents.\n`);
      return;
    }
    scheduleReconnect();
  });

  ws.addEventListener('error', () => {
    // Close event handles cleanup and reconnect backoff.
  });
}

function reconcileGateway() {
  if (!config.listen_enabled || !ownsHost) {
    closeGateway(true);
    return;
  }
  gw.pausedForAuth = false;
  if (!gw.ws && !gw.connecting) {
    void connectGateway();
  }
}

function formatQuestionNotice(items) {
  const lines = ['Icebow has a question for you (reply here to answer):'];
  for (const q of items) {
    const header = q.header ? `**${q.header}** — ` : '';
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
  // Only relay turns originated by this Discord plugin — never leak human-typed Icebow turns.
  if (payload?.origin_plugin !== 'discord') return { ok: true };

  await ensureStorage();
  const binding = bindings.bySession[session];
  if (!binding?.channelId) return { ok: true };
  if (!(await recordHandledSeq(seq))) return { ok: true };

  const replyTo = binding.isThread ? '' : binding.lastMessageId || '';

  if (event === 'session.turn.after') {
    stopTyping(session);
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
    void postToChannel(binding.channelId, reply, replyTo);
  } else if (event === 'session.asked') {
    stopTyping(session);
    const items = Array.isArray(payload?.question_items) ? payload.question_items : [];
    if (items.length > 0) {
      void postToChannel(binding.channelId, formatQuestionNotice(items), replyTo);
    } else {
      const title = String(payload?.title || 'Approval needed').trim();
      const what = typeof payload?.what === 'string' ? payload.what.trim() : '';
      const detail = what && what.toLowerCase() !== title.toLowerCase() ? `\n> ${what.slice(0, 300)}` : '';
      void postToChannel(binding.channelId, `Waiting for your approval in Icebow: **${title}**${detail}`, replyTo);
    }
  }
  return { ok: true };
}

async function handleTool(tool, args = {}) {
  const auth = await requireAuth(tool !== 'list_guilds');
  if (tool === 'list_guilds') {
    const guilds = await discordRequest(auth, 'GET', '/users/@me/guilds');
    if (!Array.isArray(guilds) || guilds.length === 0) return { text: 'No Discord servers found.' };
    return { text: guilds.map((g) => `- ${g.name || 'Unnamed'} (${g.id})`).join('\n') };
  }
  if (tool === 'list_channels') {
    const guildId = cleanSnowflake(args.guild_id, 'guild ID');
    const channels = await discordRequest(auth, 'GET', `/guilds/${guildId}/channels`);
    if (!Array.isArray(channels) || channels.length === 0) return { text: 'No channels found.' };
    return { text: channels.map((c) => `- #${c.name || c.id} (${c.id}) [type=${c.type}]`).join('\n') };
  }
  if (tool === 'read_messages') {
    const channelId = cleanSnowflake(args.channel_id, 'channel ID');
    const limit = Math.min(100, Math.max(1, Number.parseInt(args.limit ?? 20, 10) || 20));
    const msgs = await discordRequest(auth, 'GET', `/channels/${channelId}/messages?limit=${limit}`);
    if (!Array.isArray(msgs) || msgs.length === 0) return { text: 'No messages in this channel.' };
    const lines = msgs
      .slice()
      .reverse()
      .map((m) => `- ${m?.author?.username || 'unknown'}: ${m.content || ''}`);
    return { text: lines.join('\n') };
  }
  if (tool === 'post_message') {
    const channelId = cleanSnowflake(args.channel_id, 'channel ID');
    const allowedChannels = parseIdSet(config.allowed_channels);
    if (allowedChannels.size > 0) {
      await ensureStorage();
      const bound = bindings.byChannel[channelId];
      const allowedThread = Boolean(bound?.isThread && (!bound.parentChannelId || allowedChannels.has(bound.parentChannelId)));
      if (!allowedChannels.has(channelId) && !allowedThread) {
        throw new Error(`Channel ${channelId} is not in Allowed channel IDs.`);
      }
    }
    const content = String(args.content || '').trim();
    if (!content) throw new Error('`content` is required.');
    if (content.length > 2000) throw new Error('Discord messages must be 2000 characters or fewer.');
    const created = await discordRequest(
      auth,
      'POST',
      `/channels/${channelId}/messages`,
      { content, allowed_mentions: { parse: [] } },
      { retryRateLimit: true },
    );
    return { text: `Posted Discord message ${created?.id || ''} to channel ${channelId}.` };
  }
  throw new Error(`Unknown discord tool: ${tool}`);
}

function cleanup() {
  closeGateway(false);
  for (const timer of typingTimers.values()) clearInterval(timer);
  typingTimers.clear();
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
      setImmediate(reconcileGateway);
      return { protocol: 'icebow-plugin/1', ready: true };
    },
    config_changed: (params) => {
      if (params?.config && typeof params.config === 'object') {
        const wasEnabled = Boolean(config.listen_enabled);
        config = { ...config, ...params.config };
        gw.warnedNoUsers = false;
        gw.warnedAuth = false;
        if (!config.listen_enabled || !ownsHost) {
          closeGateway(true);
        } else if (!wasEnabled || !gw.ws) {
          gw.pausedForAuth = false;
          setImmediate(reconcileGateway);
        }
      }
      return { ok: true };
    },
    host_changed: (params) => {
      if (typeof params?.owns_host === 'boolean') {
        ownsHost = params.owns_host;
        setImmediate(reconcileGateway);
      }
      return { ok: true };
    },
    connector_changed: () => {
      gw.pausedForAuth = false;
      gw.warnedAuth = false;
      gw.useContentIntent = true;
      closeGateway(true);
      setImmediate(reconcileGateway);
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
