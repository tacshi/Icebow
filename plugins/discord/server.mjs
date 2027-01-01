import crypto from 'node:crypto';

import {
  buildSessionCreateArgs,
  chunkMessage,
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
  safeSlice,
  serve,
  sleep,
} from './sdk.mjs';

const DISCORD_API_URL = (process.env.DISCORD_API_URL || 'https://discord.com/api/v10').replace(/\/+$/, '');
const DISCORD_GATEWAY_OVERRIDE = (process.env.DISCORD_GATEWAY_URL || '').trim();
const NOT_CONNECTED_MSG = 'Discord is not connected. Connect your Discord account in Settings → Connectors.';
const NOT_BOT_TOKEN_MSG =
  'Discord channel tools and Gateway listening require a Discord Bot token. Connect a Bot token in Settings → Connectors → Discord.';
const MAX_BINDINGS = 200;
const MAX_HANDLED_SEQS = 256;
const MAX_RATE_LIMIT_RETRIES = 6;
const MAX_TRANSIENT_RETRIES = 3;
const RETRY_BASE_MS = Math.max(10, Number(process.env.DISCORD_RETRY_MS ?? 200) || 200);
const DEBOUNCE_MS = Math.max(0, Number(process.env.DISCORD_DEBOUNCE_MS ?? 750) || 0);
const CHUNK_PACE_MS = Math.max(0, Number(process.env.DISCORD_PACE_MS ?? 250) || 0);
const MIN_HEARTBEAT_MS = Math.max(20, Number(process.env.DISCORD_MIN_HEARTBEAT_MS ?? 5000) || 5000);
const INITIAL_BACKOFF_MS = Math.max(20, Number(process.env.DISCORD_BACKOFF_MS ?? 1000) || 1000);
const TYPING_INTERVAL_MS = 8000;
const TYPING_MAX_MS = 5 * 60 * 1000;
const STEPS_INTERVAL_MS = Math.max(20, Number(process.env.DISCORD_STEPS_MS ?? 2500) || 2500);
/** How many looks in a row must find a session at rest on an older host that polls. */
const STEPS_REST_LOOKS = 2;
/** How long to wait before folding/unfollowing a quiet end, or drawing turn N+1 before turn N's reply. */
const STEPS_SETTLE_MS = Math.min(3000, Math.max(500, STEPS_INTERVAL_MS * STEPS_REST_LOOKS));
const STEPS_SHOWN = 8;
const STEP_CHARS = 100;
const SUPPRESS_EMBEDS = 1 << 2;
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
  show_steps: true,
};
const bridge = createBridgeStore({
  targetMapKey: 'byChannel',
  maxBindings: MAX_BINDINGS,
  maxHandledSeqs: MAX_HANDLED_SEQS,
  label: 'Discord',
});
const debounceQueues = new Map();
const withMainSessionLock = createSerialLock();
const enqueueFlush = createKeyedQueue();
const enqueueSend = createKeyedQueue((channelId, err) => {
  process.stderr.write(`Discord outbound send failed for channel ${channelId}: ${err?.message || err}\n`);
});
const enqueueSteps = createKeyedQueue();
const typingTimers = new Map();
/** The sessions whose steps are followed, by id. */
const watches = new Map();
/** Whether this host supports `sessions.follow`; cleared on -32601 to fall back to polling. */
let canFollow = true;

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
  backoffMs: INITIAL_BACKOFF_MS,
  useContentIntent: true,
  pausedForAuth: false,
  warnedNoUsers: false,
  warnedAuth: false,
};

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
    if (isNotConnectedError(err, NOT_CONNECTED_MSG)) throw new Error(NOT_CONNECTED_MSG);
    throw err instanceof Error ? err : new Error(String(err));
  }
  const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
  if (!token) throw new Error(NOT_CONNECTED_MSG);
  if (res.credential === 'api_key') {
    const raw = token.replace(/^bot\s+/i, '').trim();
    return `Bot ${raw}`;
  }
  if (requireBot) {
    throw new Error(NOT_BOT_TOKEN_MSG);
  }
  return `Bearer ${token}`;
}

async function discordRequest(auth, method, path, body, { retryRateLimit = false, retryTransient = false } = {}) {
  const headers = { authorization: auth };
  const init = { method, headers };
  if (body !== undefined) {
    headers['content-type'] = 'application/json';
    init.body = JSON.stringify(body);
  }
  const { resp, data } = await fetchJsonWithRetry(`${DISCORD_API_URL}${path}`, init, {
    timeoutMs: 10000,
    retryRateLimit,
    retryTransient,
    maxRateLimitRetries: MAX_RATE_LIMIT_RETRIES,
    maxTransientRetries: MAX_TRANSIENT_RETRIES,
    baseDelayMs: RETRY_BASE_MS,
  });
  if (!resp.ok) {
    const detail = data?.message || '';
    const said = detail ? `Discord API HTTP ${resp.status}: ${detail}` : `Discord API HTTP ${resp.status}`;
    throw Object.assign(new Error(said), { status: resp.status });
  }
  return data;
}

function cleanSnowflake(raw, label) {
  const id = String(raw || '').trim();
  if (!id || id.length > 32 || !/^[0-9]+$/.test(id)) {
    throw new Error(`Invalid Discord ${label}.`);
  }
  return id;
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
  typingTimers.set(sessionId, { timer, channelId });
}

/** Stops typing for `sessionId`, or only where that is in `channelId`. */
function stopTyping(sessionId, channelId = '') {
  const typing = typingTimers.get(sessionId);
  if (!typing || (channelId && typing.channelId !== channelId)) return;
  clearInterval(typing.timer);
  typingTimers.delete(sessionId);
}

function stopAllTyping() {
  for (const { timer } of typingTimers.values()) clearInterval(timer);
  typingTimers.clear();
}

function createNonce() {
  return crypto.randomBytes(8).toString('hex');
}

function messageBody(content, replyToId = '') {
  const body = { content, allowed_mentions: { parse: [] } };
  if (replyToId) body.message_reference = { message_id: replyToId, fail_if_not_exists: false };
  return body;
}

async function postToChannelNow(channelId, text, replyToId = '') {
  const auth = await requireAuth(true);
  const chunks = chunkMessage(text, 1950, 2000);
  for (let i = 0; i < chunks.length; i += 1) {
    if (i > 0 && CHUNK_PACE_MS > 0) await sleep(CHUNK_PACE_MS);
    const body = { ...messageBody(chunks[i], i === 0 ? replyToId : ''), nonce: createNonce(), enforce_nonce: true };
    await discordRequest(auth, 'POST', `/channels/${channelId}/messages`, body, {
      retryRateLimit: true,
      retryTransient: true,
    });
  }
}

function postToChannel(channelId, text, replyToId = '') {
  return enqueueSend(channelId, () => postToChannelNow(channelId, text, replyToId));
}

function lasted(ms) {
  const secs = Math.max(1, Math.round(ms / 1000));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  return mins < 60 ? `${mins}m ${secs % 60}s` : `${Math.floor(mins / 60)}h ${mins % 60}m`;
}

function countSteps(total) {
  if (!total) return '';
  return total === 1 ? ' · 1 step' : ` · ${total} steps`;
}

/** The words of a step on one line, as plain text to Discord. */
function plainStep(text) {
  const line = String(text || '').replace(/\s+/g, ' ').trim();
  const cut = [...line].length > STEP_CHARS ? `${[...line].slice(0, STEP_CHARS - 1).join('').trimEnd()}…` : line;
  return cut.replace(/[\\`*_~|<>[\]]/g, '\\$&');
}

/** What a turn at work is doing: its last steps in small print, and the one it is on. */
function formatWorking(turn) {
  const steps = Array.isArray(turn.steps) ? [...turn.steps] : [];
  const total = Number(turn.total) || steps.length;
  let earlier = total - steps.length;
  if (turn.busy) steps.push({ text: turn.busy, status: 'running' });
  if (steps.length === 0) return '';
  earlier += Math.max(0, steps.length - STEPS_SHOWN);
  const shown = steps.slice(-STEPS_SHOWN);
  const now = shown.pop();
  const mark = (status) => ({ failed: '✗', running: '▸' })[status] || '✓';
  const began = turn.since_ms ? ` · started <t:${Math.floor(turn.since_ms / 1000)}:R>` : '';
  return [
    `**Working**${countSteps(total)}${began}`,
    ...(earlier > 0 ? [`-# … ${earlier} earlier`] : []),
    ...shown.map((step) => `-# ${mark(step.status)} ${plainStep(step.text)}`),
    `${now.status === 'failed' ? '✗' : '▸'} ${plainStep(now.text)}`,
  ].join('\n');
}

/**
 * The message with the steps of the turn `sessionId` is on, if there is one: `turn`, `channelId`,
 * `messageId` and `sinceMs`. Kept with the bindings, so that a restart finds it again.
 */
function stepsMessage(sessionId) {
  return bridge.bindings.bySession[sessionId]?.steps || null;
}

async function keepStepsMessage(sessionId, steps) {
  const binding = bridge.bindings.bySession[sessionId];
  if (!binding) return;
  if (steps) binding.steps = steps;
  else delete binding.steps;
  await bridge.save();
}

/** Types in `channelId` until `sessionId` has a step to show there, and then shows its steps. */
function showWorking(sessionId, channelId) {
  startTyping(sessionId, channelId);
  watchSteps(sessionId);
}

function clearWatchTimers(watch) {
  if (watch.timer) {
    clearTimeout(watch.timer);
    watch.timer = null;
  }
  if (watch.restTimer) {
    clearTimeout(watch.restTimer);
    watch.restTimer = null;
  }
  if (watch.pendingTimer) {
    clearTimeout(watch.pendingTimer);
    watch.pendingTimer = null;
  }
}

function clearRest(watch) {
  if (watch.restTimer) {
    clearTimeout(watch.restTimer);
    watch.restTimer = null;
  }
  watch.rested = 0;
}

function clearPending(watch) {
  if (watch.pendingTimer) {
    clearTimeout(watch.pendingTimer);
    watch.pendingTimer = null;
  }
  watch.pending = null;
  watch.late = 0;
}

function stopWatch(sessionId, { remove = false, unfollow = true } = {}) {
  const watch = watches.get(sessionId);
  if (watch) {
    clearWatchTimers(watch);
    watches.delete(sessionId);
    if (unfollow && watch.following) {
      void hostCall('sessions.unfollow', { session: sessionId }).catch(() => {});
    }
  }
  if (remove) {
    const posted = stepsMessage(sessionId);
    if (posted) void removeSteps(sessionId, posted.channelId);
  }
}

async function stopAllSteps({ remove = false } = {}) {
  await bridge.ensureLoaded();
  const sessionIds = new Set([
    ...watches.keys(),
    ...(remove ? Object.keys(bridge.bindings.bySession).filter((id) => Boolean(stepsMessage(id))) : []),
  ]);
  for (const sessionId of sessionIds) {
    stopWatch(sessionId, { remove });
  }
}

function finishWatch(sessionId, watch) {
  if (watches.get(sessionId) !== watch) return;
  stopTyping(sessionId);
  stopWatch(sessionId);
  const left = stepsMessage(sessionId);
  if (left) {
    void foldSteps(sessionId, left.channelId, watch.ends.get(left.turn));
  }
}

function flushPending(sessionId, watch, forced = false) {
  if (watches.get(sessionId) !== watch) return;
  const pending = watch.pending;
  clearPending(watch);
  if (pending) {
    void enqueueSteps(sessionId, () => applySteps(sessionId, watch, pending, { live: true, forced }));
  }
}

/** Follows the steps of `sessionId` until it rests. */
function watchSteps(sessionId) {
  if (!config.show_steps || !config.listen_enabled || !ownsHost) {
    const posted = stepsMessage(sessionId);
    if (posted) void removeSteps(sessionId, posted.channelId);
    return;
  }
  const known = watches.get(sessionId);
  if (known) {
    clearRest(known);
    return;
  }
  // Turns by number: `turn` is the last seen here, `ended` the last known to be over, `answered` the
  // last whose answer is on its way to Discord, and `hidden` one whose steps cannot be shown.
  const watch = {
    timer: null,
    restTimer: null,
    pendingTimer: null,
    pending: null,
    following: false,
    rested: 0,
    turn: stepsMessage(sessionId)?.turn || 0,
    ended: 0,
    answered: 0,
    hidden: 0,
    late: 0,
    drawn: '',
    /** How each turn ended, by its number. */
    ends: new Map(),
  };
  watches.set(sessionId, watch);
  if (canFollow) void beginFollow(sessionId, watch);
  else schedulePoll(sessionId, watch);
}

async function beginFollow(sessionId, watch) {
  let res;
  try {
    res = await hostCall('sessions.follow', { session: sessionId });
  } catch (err) {
    if (watches.get(sessionId) !== watch) return;
    if (err?.code === -32601) canFollow = false;
    if (!watch.timer) schedulePoll(sessionId, watch);
    return;
  }
  if (watches.get(sessionId) !== watch) {
    void hostCall('sessions.unfollow', { session: sessionId }).catch(() => {});
    return;
  }
  if (watch.timer) {
    clearTimeout(watch.timer);
    watch.timer = null;
  }
  watch.following = true;
  void enqueueSteps(sessionId, () => applySteps(sessionId, watch, res?.turn, { live: true }));
}

function schedulePoll(sessionId, watch) {
  if (watches.get(sessionId) !== watch) return;
  watch.timer = setTimeout(async () => {
    watch.timer = null;
    if (watches.get(sessionId) !== watch) return;
    let turn = null;
    let failed = false;
    try {
      ({ turn } = await hostCall('sessions.steps', { session: sessionId }));
    } catch {
      failed = true;
    }
    if (watches.get(sessionId) !== watch) return;
    if (failed) {
      watch.rested += 1;
    } else {
      await enqueueSteps(sessionId, () => applySteps(sessionId, watch, turn, { live: false }));
    }
    if (watches.get(sessionId) !== watch) return;
    if (watch.rested < STEPS_REST_LOOKS) schedulePoll(sessionId, watch);
    else finishWatch(sessionId, watch);
  }, STEPS_INTERVAL_MS);
}

async function applySteps(sessionId, watch, turn, { live, forced = false } = {}) {
  if (watches.get(sessionId) !== watch) return;
  const posted = stepsMessage(sessionId);
  if (!config.show_steps || !config.listen_enabled || !ownsHost) {
    stopWatch(sessionId, { remove: true });
    return;
  }
  if (turn?.state !== 'running' && turn?.state !== 'waiting') {
    clearPending(watch);
    if (turn?.number) {
      watch.ends.set(turn.number, { finished: turn.state !== 'stopped', total: Number(turn.total) || 0 });
    }
    if (live) {
      if (!watch.restTimer) {
        watch.restTimer = setTimeout(() => finishWatch(sessionId, watch), STEPS_SETTLE_MS);
      }
    } else {
      watch.rested += 1;
    }
    return;
  }
  clearRest(watch);
  if (turn.state === 'waiting') {
    if (posted) await removeSteps(sessionId, posted.channelId);
    return;
  }
  // Only turns this plugin began are shown, as only those are answered here.
  if (turn.origin_plugin !== 'discord' || turn.number <= watch.ended || turn.number === watch.hidden) return;
  const target = resolveHookTarget(turn, bridge.bindings.bySession[sessionId], 'channelId');
  const text = formatWorking(turn);
  if (!target?.channelId || !text) return;
  const channelId = String(target.channelId);
  if (watch.turn !== turn.number) {
    // A message that waited begins its turn before the end of the last is heard of here. That one's
    // answer goes above these steps, unless it does not come.
    if (watch.answered < watch.turn && !forced) {
      if (live) {
        watch.pending = turn;
        if (!watch.pendingTimer) {
          watch.pendingTimer = setTimeout(() => flushPending(sessionId, watch, true), STEPS_SETTLE_MS);
        }
        return;
      }
      if (watch.late < STEPS_REST_LOOKS) {
        watch.late += 1;
        return;
      }
    }
    clearPending(watch);
    watch.turn = turn.number;
  }
  if (posted && posted.turn !== turn.number) {
    await foldSteps(sessionId, posted.channelId, {
      ...watch.ends.get(posted.turn),
      turn: posted.turn,
    });
  }
  if (!stepsMessage(sessionId) || text !== watch.drawn) await drawSteps(sessionId, watch, turn, target, text);
  if (stepsMessage(sessionId)) stopTyping(sessionId, channelId);
}

function drawSteps(sessionId, watch, turn, target, text) {
  const channelId = String(target.channelId);
  return enqueueSend(channelId, async () => {
    // It may have ended, and been answered, while this waited its turn.
    if (turn.number <= watch.ended) return;
    const posted = stepsMessage(sessionId);
    try {
      const auth = await requireAuth(true);
      const path = `/channels/${channelId}/messages`;
      const body = { ...messageBody(text), flags: SUPPRESS_EMBEDS };
      if (posted) {
        await discordRequest(auth, 'PATCH', `${path}/${posted.messageId}`, body);
      } else {
        const replyTo = target.isThread ? '' : String(target.lastMessageId || '');
        const made = await discordRequest(auth, 'POST', path, { ...body, ...messageBody(text, replyTo) });
        const messageId = String(made?.id || '');
        const sinceMs = Number(turn.since_ms) || Date.now();
        if (messageId) await keepStepsMessage(sessionId, { turn: turn.number, channelId, messageId, sinceMs });
        else watch.hidden = turn.number;
      }
      watch.drawn = text;
    } catch (err) {
      // It may not post there, or someone deleted the message. Anything else may work next time.
      if (err?.status === 403 || err?.status === 404) {
        watch.hidden = turn.number;
        if (posted) await keepStepsMessage(sessionId, null);
      }
    }
  });
}

/** Takes the steps of `sessionId` out of `channelId`. */
function removeSteps(sessionId, channelId) {
  return enqueueSend(channelId, async () => {
    const posted = stepsMessage(sessionId);
    if (posted?.channelId !== channelId) return;
    try {
      const auth = await requireAuth(true);
      await discordRequest(auth, 'DELETE', `/channels/${channelId}/messages/${posted.messageId}`, undefined, {
        retryRateLimit: true,
        retryTransient: true,
      });
    } catch {
      // Best effort.
    }
    await keepStepsMessage(sessionId, null);
  });
}

/**
 * Folds the steps of `sessionId` in `channelId` into a line that says how long they took: those of
 * `turn`, or of whichever turn they are. Takes them out instead once they are not to be shown.
 */
function foldSteps(sessionId, channelId, { turn = 0, finished = true, total = null } = {}) {
  if (!config.show_steps) return removeSteps(sessionId, channelId);
  return enqueueSend(channelId, async () => {
    const posted = stepsMessage(sessionId);
    if (posted?.channelId !== channelId || (turn && posted.turn !== turn)) return;
    try {
      const took = lasted(Date.now() - posted.sinceMs);
      let count = typeof total === 'number' ? total : null;
      if (count === null) {
        const over = await hostCall('sessions.steps', { session: sessionId, turn: posted.turn }).catch(() => null);
        count = over?.turn?.total;
      }
      const line = `-# ${finished ? 'Worked for' : 'Stopped after'} ${took}${countSteps(count)}`;
      const auth = await requireAuth(true);
      const path = `/channels/${channelId}/messages/${posted.messageId}`;
      await discordRequest(auth, 'PATCH', path, messageBody(line), {
        retryRateLimit: true,
        retryTransient: true,
      });
    } catch {
      // Best effort.
    }
    await keepStepsMessage(sessionId, null);
  });
}

/** Goes on with the steps that were shown when this last stopped. */
async function resumeSteps() {
  if (!config.listen_enabled || !ownsHost) return;
  await bridge.ensureLoaded();
  for (const sessionId of Object.keys(bridge.bindings.bySession)) {
    const posted = stepsMessage(sessionId);
    if (!posted) continue;
    if (!config.show_steps) void removeSteps(sessionId, posted.channelId);
    else watchSteps(sessionId);
  }
}

function scheduleFlush(channelId) {
  enqueueFlush(channelId, () => flushQueuedMessages(channelId));
}

async function flushQueuedMessages(channelId) {
  const item = debounceQueues.get(channelId);
  if (!item) return;
  debounceQueues.delete(channelId);
  const promptText = item.parts.join('\n').trim();
  if (!promptText || !config.listen_enabled || !ownsHost) return;

  await bridge.ensureLoaded();
  const existing = bridge.bindings.byChannel[channelId];
  let sessionId = existing?.sessionId || '';
  let sessionSummary = null;
  if (sessionId) {
    sessionSummary = await getLiveSession(sessionId);
    if (!sessionSummary) {
      sessionId = '';
    }
  }

  const originMeta = {
    channelId,
    lastMessageId: item.lastMessageId || '',
    isThread: Boolean(item.isThread),
    parentChannelId: item.parentChannelId || existing?.parentChannelId || '',
  };
  const replyTo = item.isThread ? '' : item.lastMessageId;

  try {
    // If a channel is bound to the shared main chat and the person explicitly tags `[project]`,
    // launch an isolated project side-chat without hijacking the channel's main-chat binding.
    if (sessionId && existing?.isMain) {
      const explicit = await resolveExplicitProjectWithModel(promptText, config);
      if (explicit) {
        if (explicit.error) {
          void postToChannel(channelId, explicit.error, replyTo);
          return;
        }
        if (explicit.prompt) {
          const created = await hostCall('sessions.create', buildSessionCreateArgs(explicit, originMeta));
          const sideSessionId = created?.session || '';
          if (sideSessionId) {
            bridge.bind(channelId, sideSessionId, originMeta, { isMain: false }, { bindTarget: item.isThread });
            if (!item.isThread && bridge.bindings.byChannel[channelId]) {
              bridge.bindings.byChannel[channelId].lastSideSessionId = sideSessionId;
            }
            await bridge.save();
            showWorking(sideSessionId, channelId);
          }
          return;
        }
      }
    }

    // Only answer an open question on a recent side-chat if the question was posted to this channel.
    if (
      !item.isThread &&
      existing?.lastSideSessionId &&
      existing.lastSideSessionId !== sessionId &&
      bridge.hasOpenQuestion(existing.lastSideSessionId, channelId) &&
      (await isSessionLive(existing.lastSideSessionId))
    ) {
      const replyResult = await bridge.tryReplyOpenQuestion(existing.lastSideSessionId, channelId, promptText);
      if (replyResult.error) {
        void postToChannel(channelId, replyResult.error, replyTo);
        return;
      }
      if (replyResult.handled) {
        showWorking(existing.lastSideSessionId, channelId);
        return;
      }
    }

    if (sessionId) {
      if (bridge.hasOpenQuestion(sessionId, channelId)) {
        const replyResult = await bridge.tryReplyOpenQuestion(sessionId, channelId, promptText);
        if (replyResult.error) {
          void postToChannel(channelId, replyResult.error, replyTo);
          return;
        }
        if (replyResult.handled) {
          showWorking(sessionId, channelId);
          return;
        }
      }
      const followup = await resolveChatFollowup(promptText, sessionSummary);
      if (followup.error) {
        void postToChannel(channelId, followup.error, replyTo);
        return;
      }
      if (followup.switchOnly) {
        const switchArgs = { session: sessionId };
        if (followup.reset) switchArgs.reset = true;
        if (followup.model) switchArgs.model = followup.model;
        if (followup.effort) switchArgs.effort = followup.effort;
        const switched = await hostCall('sessions.set_model', switchArgs);
        void postToChannel(channelId, formatThreadModelSwitch(switched), replyTo);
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
      bridge.bind(channelId, sessionId, originMeta, { isMain: Boolean(existing?.isMain) });
      await bridge.save();
      showWorking(sessionId, channelId);
      return;
    }

    const resolved = await resolveChatNewSession(promptText, config);
    if (resolved.error) {
      void postToChannel(channelId, resolved.error, replyTo);
      return;
    }
    if (!resolved.prompt) return;

    // Muse-style hybrid: general chats (no project targeted and no per-message model override)
    // share one persistent Discord main session; `[project]`, `default_project`, or explicit
    // `[agent/model]` tasks get their own isolated session.
    if (resolved.folders.length === 0 && !resolved.hasModelOverride) {
      await withMainSessionLock(async () => {
        let mainId = bridge.bindings.mainSessionId || '';
        if (mainId && !(await isSessionLive(mainId, { requireNoProject: true }))) {
          mainId = '';
          bridge.bindings.mainSessionId = '';
        }
        if (mainId) {
          if (bridge.hasOpenQuestion(mainId, channelId)) {
            const replyResult = await bridge.tryReplyOpenQuestion(mainId, channelId, resolved.prompt);
            if (replyResult.error) {
              void postToChannel(channelId, replyResult.error, replyTo);
              return;
            }
            if (replyResult.handled) {
              showWorking(mainId, channelId);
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
          bridge.bind(channelId, mainId, originMeta, { isMain: true });
          await bridge.save();
          showWorking(mainId, channelId);
        }
      });
      return;
    }

    const created = await hostCall('sessions.create', buildSessionCreateArgs(resolved, originMeta));
    sessionId = created?.session || '';
    if (sessionId) {
      bridge.bind(channelId, sessionId, originMeta, { isMain: false });
      await bridge.save();
      showWorking(sessionId, channelId);
    }
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    process.stderr.write(`Discord wake failed for channel ${channelId}: ${msg}\n`);
    void postToChannel(channelId, `Could not start Icebow session: ${msg}`, replyTo);
  }
}

async function handleInboundMessage(msg) {
  if (!config.listen_enabled || !ownsHost) return;
  if (!msg || !msg.author || msg.author.bot) return;
  const authorId = String(msg.author.id || '');
  if (!authorId || authorId === gw.botUserId) return;

  const allowedUsers = parseIdSet(config.allowed_user_ids);
  if (allowedUsers.size === 0 || !allowedUsers.has(authorId)) return;

  await bridge.ensureLoaded();
  const channelId = String(msg.channel_id || '');
  if (!channelId) return;

  const existingBinding = bridge.bindings.byChannel[channelId];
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
      const threadName = safeSlice(combined.replace(/\s+/g, ' '), 90).trimEnd() || 'Icebow session';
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
  gw.backoffMs = Math.min(30000, Math.max(INITIAL_BACKOFF_MS, gw.backoffMs * 2));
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
  if (DISCORD_GATEWAY_OVERRIDE) return { url: gatewayWsUrl(DISCORD_GATEWAY_OVERRIDE), usedResumeUrl: false };
  if (gw.resumeUrl && gw.sessionId) return { url: gatewayWsUrl(gw.resumeUrl), usedResumeUrl: true };
  try {
    const info = await discordRequest(auth, 'GET', '/gateway/bot', undefined, { retryTransient: true });
    if (info?.url) return { url: gatewayWsUrl(info.url), usedResumeUrl: false };
  } catch {
    // Fall back to default Discord Gateway endpoint.
  }
  return { url: gatewayWsUrl('wss://gateway.discord.gg'), usedResumeUrl: false };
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
  let usedResumeUrl = false;
  try {
    try {
      auth = await requireAuth(true);
      gw.warnedAuth = false;
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (!gw.warnedAuth) {
        gw.warnedAuth = true;
        process.stderr.write(`${msg}\n`);
      }
      if (!isNotConnectedError(err, NOT_CONNECTED_MSG) && msg !== NOT_BOT_TOKEN_MSG) {
        scheduleReconnect();
      }
      return;
    }
    if (epoch !== gw.epoch || !config.listen_enabled || !ownsHost) return;

    ({ url, usedResumeUrl } = await resolveGatewayUrl(auth));
    if (epoch !== gw.epoch || !config.listen_enabled || !ownsHost) return;
  } catch (err) {
    process.stderr.write(`Discord Gateway setup failed: ${err?.message || err}\n`);
    scheduleReconnect();
    return;
  } finally {
    if (epoch === gw.epoch && !gw.ws) gw.connecting = false;
  }

  const rawToken = auth.replace(/^Bot\s+/i, '').trim();
  let ws;
  try {
    ws = new WebSocket(url);
  } catch (err) {
    if (epoch === gw.epoch) gw.connecting = false;
    if (usedResumeUrl) gw.resumeUrl = '';
    process.stderr.write(`Discord Gateway connect failed: ${err?.message || err}\n`);
    scheduleReconnect();
    return;
  }
  gw.ws = ws;
  gw.connecting = true;
  let handshakeSucceeded = false;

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
      const interval = Math.max(MIN_HEARTBEAT_MS, Number(msg.d?.heartbeat_interval) || 41250);
      gw.heartbeatAcked = true;
      clearHeartbeat();
      const beat = () => {
        if (gw.ws !== ws || epoch !== gw.epoch) return;
        if (!gw.heartbeatAcked) {
          // Immediately abandon dead half-open socket without waiting for its close handshake.
          gw.ws = null;
          gw.connecting = false;
          clearHeartbeat();
          if (usedResumeUrl && !handshakeSucceeded) gw.resumeUrl = '';
          scheduleReconnect();
          try {
            ws.close(4000, 'heartbeat_timeout');
          } catch {
            // Ignore close error on dead socket.
          }
          return;
        }
        gw.heartbeatAcked = false;
        sendPayload({ op: 1, d: gw.lastSeq });
      };
      gw.jitterTimer = setTimeout(() => {
        gw.jitterTimer = null;
        if (gw.ws !== ws || epoch !== gw.epoch) return;
        beat();
        if (gw.ws === ws && epoch === gw.epoch) {
          gw.heartbeatTimer = setInterval(beat, interval);
        }
      }, Math.floor(Math.random() * Math.min(interval, 5000)));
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
        handshakeSucceeded = true;
        gw.botUserId = String(msg.d?.user?.id || '');
        gw.sessionId = String(msg.d?.session_id || '');
        gw.resumeUrl = String(msg.d?.resume_gateway_url || '');
        gw.backoffMs = INITIAL_BACKOFF_MS;
      } else if (msg.t === 'RESUMED') {
        handshakeSucceeded = true;
        gw.backoffMs = INITIAL_BACKOFF_MS;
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
    if (usedResumeUrl && !handshakeSucceeded) {
      gw.resumeUrl = '';
    }
    const code = Number(event.code || 0);
    if (code === 4014 && gw.useContentIntent) {
      gw.useContentIntent = false;
      gw.sessionId = '';
      gw.resumeUrl = '';
      gw.lastSeq = null;
      process.stderr.write(
        'Discord Gateway refused Message Content Intent (4014); falling back to @mentions and DMs. Enable Message Content Intent in the Discord Developer Portal for thread replies without @mentions.\n',
      );
      scheduleReconnect(INITIAL_BACKOFF_MS);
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

async function handleHook({ seq, event, session, payload }) {
  if (!session || !config.listen_enabled || !ownsHost) return { ok: true };
  // Only relay turns originated by this Discord plugin — never leak human-typed Icebow turns.
  if (payload?.origin_plugin !== 'discord') return { ok: true };

  await bridge.ensureLoaded();
  const binding = bridge.bindings.bySession[session];
  const target = resolveHookTarget(payload, binding, 'channelId');
  if (!target?.channelId) return { ok: true };
  if (!(await bridge.recordHandledSeq(seq))) return { ok: true };

  const targetChannelId = String(target.channelId);
  const replyTo = target.isThread ? '' : String(target.lastMessageId || '');

  if (event === 'session.turn.after') {
    stopTyping(session, targetChannelId);
    const turn = Number(payload?.turn) || 0;
    const watch = watches.get(session);
    if (watch) watch.ended = Math.max(watch.ended, turn);
    if (bridge.clearOpenQuestion(session)) {
      await bridge.save();
    }
    const reply = await resolveTurnReplyText(session, payload);
    // Acknowledge hook immediately; send chunks asynchronously with rate-limit backoff.
    void postToChannel(targetChannelId, reply, replyTo);
    void foldSteps(session, targetChannelId, {
      turn,
      finished: payload?.finished !== false,
      total: watch?.ends.get(turn)?.total,
    });
    if (watch) {
      watch.answered = Math.max(watch.answered, turn);
      flushPending(session, watch);
    }
  } else if (event === 'session.asked') {
    stopTyping(session, targetChannelId);
    const items = Array.isArray(payload?.question_items) ? payload.question_items : [];
    let notice = formatApprovalNotice(payload, { bold: '**' });
    if (items.length > 0) {
      bridge.setOpenQuestion(session, targetChannelId, target, payload?.request_id);
      await bridge.save();
      notice = formatQuestionNotice(items, {
        heading: 'Icebow has a question for you (reply here to answer):',
        bold: '**',
      });
    }
    // Its steps make way for what it asks, and come back below that once it goes on.
    void removeSteps(session, targetChannelId);
    void postToChannel(targetChannelId, notice, replyTo);
    const watch = watches.get(session);
    if (watch && config.show_steps) {
      watch.drawn = '';
      if (watch.following) void beginFollow(session, watch);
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
      await bridge.ensureLoaded();
      const bound = bridge.bindings.byChannel[channelId];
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
      { content, allowed_mentions: { parse: [] }, nonce: createNonce(), enforce_nonce: true },
      { retryRateLimit: true, retryTransient: true },
    );
    return { text: `Posted Discord message ${created?.id || ''} to channel ${channelId}.` };
  }
  throw new Error(`Unknown discord tool: ${tool}`);
}

function cleanup() {
  closeGateway(false);
  stopAllTyping();
  for (const watch of watches.values()) clearWatchTimers(watch);
  watches.clear();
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
      setImmediate(() => {
        reconcileGateway();
        void resumeSteps();
      });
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
          stopAllTyping();
          setImmediate(() => void stopAllSteps({ remove: true }));
        } else {
          if (!config.show_steps) {
            setImmediate(() => void stopAllSteps({ remove: true }));
          }
          if (!wasEnabled || !gw.ws) {
            gw.pausedForAuth = false;
            setImmediate(reconcileGateway);
          }
        }
      }
      return { ok: true };
    },
    host_changed: (params) => {
      if (typeof params?.owns_host === 'boolean') {
        ownsHost = params.owns_host;
        if (!ownsHost) {
          stopAllTyping();
          setImmediate(() => void stopAllSteps({ remove: true }));
        } else if (config.listen_enabled) {
          setImmediate(() => void resumeSteps());
        }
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
    steps: ({ session, turn }) => {
      const sessionId = String(session || '').trim();
      const watch = sessionId ? watches.get(sessionId) : null;
      if (!watch) return;
      if (watch.timer) {
        clearTimeout(watch.timer);
        watch.timer = null;
      }
      void enqueueSteps(sessionId, () => applySteps(sessionId, watch, turn, { live: true }));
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
