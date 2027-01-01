import diagnosticsChannel from 'node:diagnostics_channel';

import {
  buildSessionCreateArgs,
  createBridgeStore,
  createKeyedQueue,
  createSerialLock,
  fetchJsonWithRetry,
  formatApprovalNotice,
  formatQuestionNotice,
  formatThreadModelSwitch,
  getLiveSession,
  hostCall,
  isNotConnectedError,
  isSessionLive,
  resolveChatFollowup,
  resolveChatNewSession,
  resolveExplicitProjectWithModel,
  resolveHookTarget,
  resolveTurnReplyText,
  serve,
  sleep,
} from './sdk.mjs';

const SLACK_API_URL = (process.env.SLACK_API_URL || 'https://slack.com/api').replace(/\/+$/, '');
const SLACK_SOCKET_OVERRIDE = (process.env.SLACK_SOCKET_URL || '').trim();
const NOT_CONNECTED_MSG = 'Slack is not connected. Connect your Slack account in Settings → Connectors.';
const MAX_BINDINGS = 200;
const MAX_SEEN_EVENTS = 256;
const MAX_HANDLED_SEQS = 256;
const MAX_RATE_LIMIT_RETRIES = 6;
const MAX_TRANSIENT_RETRIES = 3;
const MAX_CHANNEL_PAGES = 20;
const RETRY_BASE_MS = Math.max(10, Number(process.env.SLACK_RETRY_MS ?? 200) || 200);
const DEBOUNCE_MS = Math.max(0, Number(process.env.SLACK_DEBOUNCE_MS ?? 750) || 0);
const CHUNK_PACE_MS = Math.max(0, Number(process.env.SLACK_PACE_MS ?? 250) || 0);
const IDLE_TIMEOUT_MS = Math.max(100, Number(process.env.SLACK_IDLE_TIMEOUT_MS ?? 60000) || 60000);
const INITIAL_BACKOFF_MS = Math.max(20, Number(process.env.SLACK_BACKOFF_MS ?? 1000) || 1000);
const ALLOWED_SUBTYPES = new Set(['file_share', 'thread_broadcast']);

let ownsHost = true;
let config = {
  listen_enabled: false,
  allowed_user_ids: '',
  allowed_channels: '',
  default_project: '',
  reply_model: {},
};
const bridge = createBridgeStore({
  targetMapKey: 'byThread',
  maxBindings: MAX_BINDINGS,
  maxHandledSeqs: MAX_HANDLED_SEQS,
  label: 'Slack',
});
const seenEvents = new Set();
const debounceQueues = new Map();
const withMainSessionLock = createSerialLock();
const enqueueFlush = createKeyedQueue();
const enqueueSend = createKeyedQueue((key, err) => {
  process.stderr.write(`Slack outbound send failed for ${key}: ${err?.message || err}\n`);
});

const sock = {
  ws: null,
  connecting: false,
  epoch: 0,
  botUserId: '',
  reconnectTimer: null,
  idleTimer: null,
  pingListener: null,
  backoffMs: INITIAL_BACKOFF_MS,
  pausedForAuth: false,
  warnedConfig: false,
  warnedAuth: false,
};

function parseIdSet(raw) {
  const out = new Set();
  for (const part of String(raw || '').split(/[\s,;]+/)) {
    const id = part.trim();
    if (/^[A-Za-z0-9_-]{1,32}$/.test(id)) out.add(id);
  }
  return out;
}

function unescapeSlackText(text) {
  return String(text || '')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&amp;/g, '&');
}

function escapeSlackSegment(str) {
  return str.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

/**
 * Escapes `&`, `<`, and `>` for Slack mrkdwn (neutralizing `<!subteam^...>`, `<@U...>`,
 * `<!channel>`, etc.) while preserving intended `<https://...|label>` / `<mailto:...>` links.
 */
function escapeSlackOutbound(text) {
  const input = String(text || '');
  const linkRe = /<((?:https?:\/\/|mailto:)[^<>\s|]+)(?:\|([^<>]+))?>/gi;
  let out = '';
  let last = 0;
  for (const match of input.matchAll(linkRe)) {
    const idx = match.index ?? 0;
    out += escapeSlackSegment(input.slice(last, idx));
    const href = escapeSlackSegment(match[1]);
    const label = match[2] !== undefined ? `|${escapeSlackSegment(match[2])}` : '';
    out += `<${href}${label}>`;
    last = idx + match[0].length;
  }
  out += escapeSlackSegment(input.slice(last));
  return out;
}

async function requireAuth() {
  try {
    const res = await hostCall('auth.get_token', { auth_id: 'slack' });
    const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
    if (!token) throw new Error(NOT_CONNECTED_MSG);
    return `Bearer ${token}`;
  } catch (err) {
    if (isNotConnectedError(err, NOT_CONNECTED_MSG)) throw new Error(NOT_CONNECTED_MSG);
    throw err instanceof Error ? err : new Error(String(err));
  }
}

async function getAppToken() {
  const res = await hostCall('secrets.get', { key: 'SLACK_APP_TOKEN' });
  return typeof res?.value === 'string' ? res.value.trim() : '';
}

async function slackRequest(
  auth,
  method,
  path,
  body,
  { retryRateLimit = false, retryTransient = false, retryNetwork = retryTransient } = {},
) {
  const headers = { authorization: auth };
  const init = { method, headers };
  if (body !== undefined) {
    headers['content-type'] = 'application/json; charset=utf-8';
    init.body = JSON.stringify(body);
  }
  const { resp, data } = await fetchJsonWithRetry(`${SLACK_API_URL}${path}`, init, {
    timeoutMs: 10000,
    retryRateLimit,
    retryTransient,
    retryNetwork,
    maxRateLimitRetries: MAX_RATE_LIMIT_RETRIES,
    maxTransientRetries: MAX_TRANSIENT_RETRIES,
    baseDelayMs: RETRY_BASE_MS,
  });
  if (!resp.ok) {
    throw new Error(`Slack API HTTP ${resp.status}`);
  }
  if (data?.ok !== true) {
    const needed = data?.needed ? ` (needed: ${data.needed})` : '';
    throw new Error(`Slack API error: ${data?.error || 'unknown_error'}${needed}`);
  }
  return data;
}

function adjustSlackBoundary(rest, splitAt) {
  if (splitAt <= 0 || splitAt >= rest.length) return splitAt;
  const lastOpen = rest.lastIndexOf('<', splitAt - 1);
  const lastClose = rest.lastIndexOf('>', splitAt - 1);
  if (lastOpen > lastClose && lastOpen > 0) {
    splitAt = lastOpen;
  }
  const lastAmp = rest.lastIndexOf('&', splitAt - 1);
  if (lastAmp >= Math.max(0, splitAt - 4) && lastAmp > 0 && /^&(?:amp|lt|gt);/.test(rest.slice(lastAmp))) {
    splitAt = lastAmp;
  }
  return splitAt;
}

function chunkSlackOutbound(text, maxLen = 3800, hardMax = 3950) {
  const escaped = escapeSlackOutbound(text).trim();
  if (!escaped) return [];
  const limit = Math.max(8, maxLen);
  const hardLimit = Math.max(limit + 4, hardMax);
  if (escaped.length <= limit) return [escaped];
  const chunks = [];
  let rest = escaped;
  while (rest.length > limit) {
    let splitMode = 'hard';
    let splitAt = rest.lastIndexOf('\n\n', limit);
    if (splitAt >= limit * 0.4) {
      splitMode = 'paragraph';
    } else {
      splitAt = rest.lastIndexOf('\n', limit);
      if (splitAt >= limit * 0.4) {
        splitMode = 'line';
      } else {
        splitAt = rest.lastIndexOf(' ', limit);
        if (splitAt >= limit * 0.2) {
          splitMode = 'space';
        } else {
          splitAt = limit;
          splitMode = 'hard';
        }
      }
    }
    const adjusted = adjustSlackBoundary(rest, splitAt);
    if (adjusted !== splitAt) {
      splitAt = adjusted;
      splitMode = 'hard';
    }
    if (splitAt > 0 && splitAt < rest.length) {
      const prev = rest.charCodeAt(splitAt - 1);
      const next = rest.charCodeAt(splitAt);
      if (prev >= 0xd800 && prev <= 0xdbff && next >= 0xdc00 && next <= 0xdfff) {
        splitAt = splitAt > 1 ? splitAt - 1 : 2;
      }
    }
    let piece = splitMode === 'hard' ? rest.slice(0, splitAt) : rest.slice(0, splitAt).trimEnd();
    if (splitMode === 'paragraph') rest = rest.slice(splitAt).replace(/^(?:\r?\n)+/, '');
    else if (splitMode === 'line') rest = rest.slice(splitAt + 1);
    else if (splitMode === 'space') rest = rest.slice(splitAt).replace(/^ +/, '');
    else rest = rest.slice(splitAt);
    const fenceCount = (piece.match(/```/g) || []).length;
    if (fenceCount % 2 === 1 && piece.length + 4 <= hardLimit) {
      piece += '\n```';
      rest = '```\n' + rest;
    }
    if (piece) chunks.push(piece);
  }
  if (rest) chunks.push(rest);
  return chunks;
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

async function postReplyNow(channel, threadTs, text) {
  const auth = await requireAuth();
  const chunks = chunkSlackOutbound(text, 3800, 3950);
  for (let i = 0; i < chunks.length; i += 1) {
    if (i > 0 && CHUNK_PACE_MS > 0) await sleep(CHUNK_PACE_MS);
    const body = { channel, text: chunks[i] };
    if (threadTs) body.thread_ts = threadTs;
    await slackRequest(auth, 'POST', '/chat.postMessage', body, {
      retryRateLimit: true,
      retryTransient: true,
      retryNetwork: false,
    });
  }
}

function postReply(channel, threadTs, text) {
  const key = threadKeyOf(channel, threadTs || '');
  return enqueueSend(key, () => postReplyNow(channel, threadTs, text));
}

function scheduleFlush(key) {
  enqueueFlush(key, () => flushQueuedMessages(key));
}

async function flushQueuedMessages(key) {
  const item = debounceQueues.get(key);
  if (!item) return;
  debounceQueues.delete(key);
  const promptText = item.parts.join('\n').trim();
  if (!promptText || !config.listen_enabled || !ownsHost) return;

  await bridge.ensureLoaded();
  const existing = bridge.bindings.byThread[key];
  let sessionId = existing?.sessionId || '';
  let sessionSummary = null;
  if (sessionId) {
    sessionSummary = await getLiveSession(sessionId);
    if (!sessionSummary) {
      sessionId = '';
    }
  }

  const originMeta = {
    channel: item.channel,
    threadTs: item.threadTs || '',
  };

  try {
    if (sessionId && existing?.isMain) {
      const explicit = await resolveExplicitProjectWithModel(promptText, config);
      if (explicit) {
        if (explicit.error) {
          void postReply(item.channel, item.threadTs, explicit.error);
          return;
        }
        if (explicit.prompt) {
          const created = await hostCall('sessions.create', buildSessionCreateArgs(explicit, originMeta));
          const sideSessionId = created?.session || '';
          if (sideSessionId) {
            bridge.bind(key, sideSessionId, originMeta, { isMain: false });
            await bridge.save();
          }
          return;
        }
      }
    }

    if (sessionId) {
      if (bridge.hasOpenQuestion(sessionId, key)) {
        const replyResult = await bridge.tryReplyOpenQuestion(sessionId, key, promptText);
        if (replyResult.error) {
          void postReply(item.channel, item.threadTs, replyResult.error);
          return;
        }
        if (replyResult.handled) {
          return;
        }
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
      const sendArgs = { session: sessionId, prompt: followup.prompt, origin_meta: originMeta };
      if (followup.model) sendArgs.model = followup.model;
      if (followup.effort) sendArgs.effort = followup.effort;
      if (followup.model || followup.effort) sendArgs.strict_model = true;
      await hostCall('sessions.send', sendArgs);
      bridge.bind(key, sessionId, originMeta, { isMain: Boolean(existing?.isMain) });
      await bridge.save();
      return;
    }

    const resolved = await resolveChatNewSession(promptText, config);
    if (resolved.error) {
      void postReply(item.channel, item.threadTs, resolved.error);
      return;
    }
    if (!resolved.prompt) return;

    // Muse-style hybrid: general chats (no project targeted and no per-message model override)
    // share one persistent Slack main session; `[project]`, `default_project`, or explicit
    // `[agent/model]` tasks get their own isolated session.
    if (resolved.folders.length === 0 && !resolved.hasModelOverride) {
      await withMainSessionLock(async () => {
        let mainId = bridge.bindings.mainSessionId || '';
        if (mainId && !(await isSessionLive(mainId, { requireNoProject: true }))) {
          mainId = '';
          bridge.bindings.mainSessionId = '';
        }
        if (mainId) {
          if (bridge.hasOpenQuestion(mainId, key)) {
            const replyResult = await bridge.tryReplyOpenQuestion(mainId, key, resolved.prompt);
            if (replyResult.error) {
              void postReply(item.channel, item.threadTs, replyResult.error);
              return;
            }
            if (replyResult.handled) {
              return;
            }
          }
          await hostCall('sessions.send', { session: mainId, prompt: resolved.prompt, origin_meta: originMeta });
        } else {
          const created = await hostCall('sessions.create', buildSessionCreateArgs(resolved, originMeta));
          mainId = created?.session || '';
          if (mainId) {
            bridge.bindings.mainSessionId = mainId;
          }
        }
        if (mainId) {
          bridge.bind(key, mainId, originMeta, { isMain: true });
          await bridge.save();
        }
      });
      return;
    }

    const created = await hostCall('sessions.create', buildSessionCreateArgs(resolved, originMeta));
    sessionId = created?.session || '';
    if (sessionId) {
      bridge.bind(key, sessionId, originMeta, { isMain: false });
      await bridge.save();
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
  if (ev.bot_id || (ev.subtype && !ALLOWED_SUBTYPES.has(ev.subtype))) return;
  const userId = String(ev.user || '').trim();
  if (!userId || userId === sock.botUserId) return;

  const allowedUsers = parseIdSet(config.allowed_user_ids);
  if (allowedUsers.size === 0 || !allowedUsers.has(userId)) return;

  const channel = String(ev.channel || '').trim();
  const ts = String(ev.ts || '').trim();
  if (!channel || !ts) return;

  await bridge.ensureLoaded();
  const threadTs = String(ev.thread_ts || ts);
  const key = threadKeyOf(channel, threadTs);
  const existingBinding = bridge.bindings.byThread[key];

  const allowedChannels = parseIdSet(config.allowed_channels);
  if (allowedChannels.size > 0 && !allowedChannels.has(channel)) {
    return;
  }

  const rawText = String(ev.text || '');
  const isDm = ev.channel_type === 'im';
  const mentioned =
    ev.type === 'app_mention' || (sock.botUserId && rawText.includes(`<@${sock.botUserId}>`));

  if (!isDm && !existingBinding && !mentioned) return;

  const withoutMention = sock.botUserId ? rawText.replace(new RegExp(`<@${sock.botUserId}>`, 'g'), '') : rawText;
  const cleaned = unescapeSlackText(withoutMention).trim();
  const files = Array.isArray(ev.files)
    ? ev.files
        .map((f) => {
          const label = f?.name || f?.title || 'file';
          const link = f?.permalink || f?.url_private || '';
          return link ? `[Attachment: ${label}](${link})` : `[Attachment: ${label}]`;
        })
        .filter(Boolean)
    : [];
  const combined = [cleaned, ...files].filter(Boolean).join('\n').trim();
  if (!combined) return;

  // Mark as seen only after accepting so an ignored `message` (e.g. when auth.test failed) never
  // suppresses the matching `app_mention` event with the same timestamp.
  if (!markSeenEvent(`${channel}:${ts}`)) return;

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
    existingQueue.parts.push(combined);
    existingQueue.timer = setTimeout(() => scheduleFlush(key), DEBOUNCE_MS);
  } else {
    debounceQueues.set(key, {
      channel,
      threadTs,
      parts: [combined],
      timer: setTimeout(() => scheduleFlush(key), DEBOUNCE_MS),
    });
  }
}

function clearLivenessWatchdog() {
  if (sock.idleTimer) {
    clearTimeout(sock.idleTimer);
    sock.idleTimer = null;
  }
  if (sock.pingListener) {
    try {
      diagnosticsChannel.unsubscribe('undici:websocket:ping', sock.pingListener);
    } catch {
      // Ignore if diagnostics channel unsubscribe fails.
    }
    sock.pingListener = null;
  }
}

function closeSocket() {
  sock.epoch += 1;
  if (sock.reconnectTimer) {
    clearTimeout(sock.reconnectTimer);
    sock.reconnectTimer = null;
  }
  clearLivenessWatchdog();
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
  sock.backoffMs = Math.min(30000, Math.max(INITIAL_BACKOFF_MS, sock.backoffMs * 2));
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
      const msg = err instanceof Error ? err.message : String(err);
      if (!sock.warnedAuth) {
        sock.warnedAuth = true;
        process.stderr.write(`${msg}\n`);
      }
      if (!isNotConnectedError(err, NOT_CONNECTED_MSG)) {
        scheduleReconnect();
      }
      return;
    }
    if (epoch !== sock.epoch || !config.listen_enabled || !ownsHost) return;

    let appToken = '';
    if (!wsUrl) {
      try {
        appToken = await getAppToken();
      } catch (err) {
        if (!sock.warnedAuth) {
          sock.warnedAuth = true;
          process.stderr.write(`Could not read SLACK_APP_TOKEN: ${err instanceof Error ? err.message : String(err)}\n`);
        }
        scheduleReconnect();
        return;
      }
    }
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
        const opened = await slackRequest(`Bearer ${appToken}`, 'POST', '/apps.connections.open', undefined, {
          retryTransient: true,
        });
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
    if (epoch === sock.epoch && !sock.ws) sock.connecting = false;
  }

  let ws;
  try {
    ws = new WebSocket(wsUrl);
  } catch (err) {
    if (epoch === sock.epoch) sock.connecting = false;
    process.stderr.write(`Slack Socket Mode connect failed: ${err?.message || err}\n`);
    scheduleReconnect();
    return;
  }
  sock.ws = ws;
  sock.connecting = true;

  const armIdleWatchdog = () => {
    if (sock.ws !== ws || epoch !== sock.epoch) return;
    if (sock.idleTimer) clearTimeout(sock.idleTimer);
    sock.idleTimer = setTimeout(() => {
      if (sock.ws !== ws || epoch !== sock.epoch) return;
      // Abandon silent half-open socket immediately without waiting for its close handshake.
      sock.ws = null;
      sock.connecting = false;
      clearLivenessWatchdog();
      scheduleReconnect();
      try {
        ws.close(4000, 'idle_timeout');
      } catch {
        // Ignore close error on dead socket.
      }
    }, IDLE_TIMEOUT_MS);
  };

  clearLivenessWatchdog();
  sock.pingListener = (msg) => {
    if (!msg || !msg.websocket || msg.websocket === ws) {
      armIdleWatchdog();
    }
  };
  try {
    diagnosticsChannel.subscribe('undici:websocket:ping', sock.pingListener);
  } catch {
    sock.pingListener = null;
  }
  armIdleWatchdog();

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
    armIdleWatchdog();
  });

  ws.addEventListener('message', (event) => {
    if (sock.ws !== ws || epoch !== sock.epoch) return;
    armIdleWatchdog();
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
      sock.backoffMs = INITIAL_BACKOFF_MS;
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
    clearLivenessWatchdog();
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

async function handleHook({ seq, event, session, payload }) {
  if (!session || !config.listen_enabled || !ownsHost) return { ok: true };
  // Only relay turns originated by this Slack plugin — never leak human-typed Icebow turns.
  if (payload?.origin_plugin !== 'slack') return { ok: true };

  await bridge.ensureLoaded();
  const binding = bridge.bindings.bySession[session];
  const target = resolveHookTarget(payload, binding, 'channel');
  if (!target?.channel) return { ok: true };
  if (!(await bridge.recordHandledSeq(seq))) return { ok: true };

  const targetChannel = String(target.channel);
  const targetThreadTs = String(target.threadTs ?? '');

  if (event === 'session.turn.after') {
    if (bridge.clearOpenQuestion(session)) {
      await bridge.save();
    }
    const reply = await resolveTurnReplyText(session, payload);
    // Acknowledge hook immediately; send chunks asynchronously with rate-limit backoff.
    void postReply(targetChannel, targetThreadTs, reply);
  } else if (event === 'session.asked') {
    const items = Array.isArray(payload?.question_items) ? payload.question_items : [];
    if (items.length > 0) {
      bridge.setOpenQuestion(session, threadKeyOf(targetChannel, targetThreadTs), target, payload?.request_id);
      await bridge.save();
      void postReply(
        targetChannel,
        targetThreadTs,
        formatQuestionNotice(items, {
          heading: 'Icebow has a question for you (reply in this thread to answer):',
          bold: '*',
        }),
      );
    } else {
      void postReply(targetChannel, targetThreadTs, formatApprovalNotice(payload, { bold: '*' }));
    }
  }
  return { ok: true };
}

async function handleTool(tool, args = {}) {
  const auth = await requireAuth();
  if (tool === 'list_channels') {
    const limit = Math.min(200, Math.max(1, Number.parseInt(args.limit ?? 100, 10) || 100));
    const q = String(args.query || '').trim().toLowerCase();
    let types = 'public_channel,private_channel';
    const matched = [];
    let cursor = '';
    for (let page = 0; page < MAX_CHANNEL_PAGES; page += 1) {
      const qs = new URLSearchParams({
        types,
        exclude_archived: 'true',
        limit: String(q ? 200 : limit),
      });
      if (cursor) qs.set('cursor', cursor);
      let data;
      try {
        data = await slackRequest(auth, 'GET', `/conversations.list?${qs}`, undefined, {
          retryRateLimit: true,
          retryTransient: true,
        });
      } catch (err) {
        if (types !== 'public_channel' && String(err?.message || '').includes('missing_scope')) {
          types = 'public_channel';
          cursor = '';
          matched.length = 0;
          page -= 1;
          continue;
        }
        throw err;
      }
      const list = Array.isArray(data.channels) ? data.channels : [];
      for (const c of list) {
        if (q) {
          const name = String(c?.name || '').toLowerCase();
          const topic = String(c?.topic?.value || '').toLowerCase();
          if (!name.includes(q) && !topic.includes(q)) continue;
        }
        matched.push(c);
        if (matched.length >= limit) break;
      }
      if (matched.length >= limit) break;
      const nextCursor = String(data?.response_metadata?.next_cursor || '').trim();
      if (!nextCursor || nextCursor === cursor) break;
      cursor = nextCursor;
    }
    if (matched.length === 0) return { text: 'No matching Slack channels found.' };
    const lines = matched.map((c) => {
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
    const body = { channel, text: escapeSlackOutbound(text) };
    if (args.thread_ts) body.thread_ts = String(args.thread_ts).trim();
    const data = await slackRequest(auth, 'POST', '/chat.postMessage', body, {
      retryRateLimit: true,
      retryTransient: true,
      retryNetwork: false,
    });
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
