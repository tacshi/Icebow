// What Icebow's built-in plugins share: the `icebow-plugin/1` conversation with the host over
// stdin and stdout. `icebowd` puts a copy beside each plugin's `server.mjs` when it installs it.

const HOST_CALL_TIMEOUT_MS = 30000;
const BRIDGE_STORAGE_BUDGET_BYTES = 240 * 1024;

/** What every plugin answers, with or without a handler of its own. */
const DEFAULT_REPLIES = { initialize: { protocol: 'icebow-plugin/1' }, shutdown: { ok: true } };

/** Promise-based delay helper shared by built-in plugins. */
export function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** Returns whether an `auth.get_token` failure means no account is connected (vs a transient failure). */
export function isNotConnectedError(err, notConnectedMsg = '') {
  const msg = err instanceof Error ? err.message : String(err || '');
  return Boolean((notConnectedMsg && msg === notConnectedMsg) || msg.includes('No connected '));
}

/**
 * Slices `text` to at most `maxUnits` UTF-16 code units without splitting a UTF-16 surrogate pair.
 */
export function safeSlice(text, maxUnits) {
  const str = String(text ?? '');
  if (maxUnits <= 0) return '';
  if (str.length <= maxUnits) return str;
  let end = maxUnits;
  const prev = str.charCodeAt(end - 1);
  const next = str.charCodeAt(end);
  if (prev >= 0xd800 && prev <= 0xdbff && next >= 0xdc00 && next <= 0xdfff) {
    end -= 1;
  }
  return str.slice(0, end);
}

/**
 * Splits `text` into chunks of at most `maxUnits` UTF-16 code units without splitting surrogate pairs.
 */
export function splitTextChunks(text, maxUnits) {
  const str = String(text ?? '');
  if (!str) return [];
  const cap = Math.max(2, Number(maxUnits) || 2000);
  if (str.length <= cap) return [str];
  const out = [];
  let offset = 0;
  while (offset < str.length) {
    let end = Math.min(str.length, offset + cap);
    if (end < str.length) {
      const prev = str.charCodeAt(end - 1);
      const next = str.charCodeAt(end);
      if (prev >= 0xd800 && prev <= 0xdbff && next >= 0xdc00 && next <= 0xdfff) {
        end -= 1;
      }
    }
    if (end <= offset) end = Math.min(str.length, offset + 2);
    out.push(str.slice(offset, end));
    offset = end;
  }
  return out;
}

/**
 * Splits a readable stream strictly on LF (`0x0a`) bytes (stripping a preceding CR `0x0d`),
 * never splitting on Unicode U+2028 / U+2029 line separators that JSON payloads may contain raw.
 */
export function splitNewlineStream(stream, onLine, onClose) {
  let pending = [];
  let pendingLen = 0;
  let closed = false;

  const emitLine = (buf) => {
    const end = buf.length > 0 && buf[buf.length - 1] === 0x0d ? buf.length - 1 : buf.length;
    const line = buf.subarray(0, end).toString('utf8');
    if (line.length > 0) onLine(line);
  };

  stream.on('data', (chunk) => {
    const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, 'utf8');
    let start = 0;
    for (;;) {
      const nl = buf.indexOf(0x0a, start);
      if (nl === -1) break;
      const piece = buf.subarray(start, nl);
      if (pendingLen > 0) {
        pending.push(piece);
        emitLine(Buffer.concat(pending, pendingLen + piece.length));
        pending = [];
        pendingLen = 0;
      } else {
        emitLine(piece);
      }
      start = nl + 1;
    }
    if (start < buf.length) {
      const tail = buf.subarray(start);
      pending.push(tail);
      pendingLen += tail.length;
    }
  });

  const finish = () => {
    if (closed) return;
    closed = true;
    if (pendingLen > 0) {
      emitLine(Buffer.concat(pending, pendingLen));
      pending = [];
      pendingLen = 0;
    }
    onClose?.();
  };

  stream.on('end', finish);
  stream.on('close', finish);
  stream.on('error', finish);
}

/**
 * Performs an HTTP `fetch` returning `{ resp, data }` (JSON-parsed when possible) with bounded
 * retries on HTTP 429 rate limits, HTTP 5xx server errors, and transient network failures.
 */
export async function fetchJsonWithRetry(
  url,
  init,
  {
    timeoutMs = 10000,
    retryRateLimit = false,
    retryTransient = false,
    retryNetwork = retryTransient,
    maxRateLimitRetries = 6,
    maxTransientRetries = 3,
    baseDelayMs = 200,
  } = {},
) {
  let rateLimitAttempts = 0;
  let transientAttempts = 0;
  for (;;) {
    let resp;
    let rawText = '';
    try {
      resp = await fetch(url, { ...init, signal: AbortSignal.timeout(timeoutMs) });
      rawText = await resp.text();
    } catch (err) {
      if (retryNetwork && transientAttempts < maxTransientRetries) {
        const delay = Math.min(5000, baseDelayMs * 2 ** transientAttempts);
        transientAttempts += 1;
        await sleep(delay);
        continue;
      }
      throw err;
    }
    let data = null;
    if (rawText) {
      try {
        data = JSON.parse(rawText);
      } catch {
        // Non-JSON response body (e.g. gateway HTML 502/503 or plain text).
      }
    }
    if (resp.status === 429 && retryRateLimit && rateLimitAttempts < maxRateLimitRetries) {
      const headerRetry = Number(resp.headers.get('retry-after') || 0);
      const bodyRetry = Number(data?.retry_after || 0);
      const retrySecs = Math.max(0.05, bodyRetry || headerRetry || 1);
      rateLimitAttempts += 1;
      await sleep(Math.min(60000, Math.ceil(retrySecs * 1000) + 100));
      continue;
    }
    if (resp.status >= 500 && resp.status < 600 && retryTransient && transientAttempts < maxTransientRetries) {
      const headerRetry = Number(resp.headers.get('retry-after') || 0);
      const delay = headerRetry > 0
        ? Math.min(10000, Math.ceil(headerRetry * 1000))
        : Math.min(5000, baseDelayMs * 2 ** transientAttempts);
      transientAttempts += 1;
      await sleep(delay);
      continue;
    }
    return { resp, data };
  }
}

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
  if (frame.error) {
    const err = new Error(frame.error.message || 'Host RPC error');
    if (typeof frame.error.code === 'number') err.code = frame.error.code;
    settle(err);
  } else {
    settle(null, frame.result);
  }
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
 * of what must not outlive the plugin, such as programs it started, on shutdown, stdin close, or
 * SIGTERM/SIGINT.
 */
export function serve(handlers, { strict = false, onExit } = {}) {
  if (onExit) {
    cleanUp = onExit;
    process.on('SIGTERM', exit);
    process.on('SIGINT', exit);
  }
  // The host may go in the middle of a reply.
  process.stdout.on('error', exit);
  splitNewlineStream(
    process.stdin,
    async (line) => {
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
    },
    () => {
      hostGone = true;
      for (const settle of [...pendingHostCalls.values()]) settle(new Error('Host stdin closed'));
      exitIfDone();
    },
  );
}

// Shared helpers for chat-bridge plugins (Discord, Slack, and similar bots).

function adjustSurrogateSplit(str, index) {
  if (index <= 0 || index >= str.length) return index;
  const prev = str.charCodeAt(index - 1);
  const next = str.charCodeAt(index);
  if (prev >= 0xd800 && prev <= 0xdbff && next >= 0xdc00 && next <= 0xdfff) {
    return index > 1 ? index - 1 : 2;
  }
  return index;
}

export function chunkMessage(text, maxLen = 1950, hardMax = maxLen + 50) {
  const clean = String(text || '').trim();
  if (!clean) return [];
  const limit = Math.max(8, Number.isFinite(Number(maxLen)) ? Math.floor(Number(maxLen)) : 1950);
  const hardLimit = Math.max(limit + 4, Number.isFinite(Number(hardMax)) ? Math.floor(Number(hardMax)) : limit + 50);
  if (clean.length <= limit) return [clean];
  const chunks = [];
  let rest = clean;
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
          splitAt = adjustSurrogateSplit(rest, limit);
          splitMode = 'hard';
        }
      }
    }
    let piece = splitMode === 'hard' ? rest.slice(0, splitAt) : rest.slice(0, splitAt).trimEnd();
    if (splitMode === 'paragraph') {
      rest = rest.slice(splitAt).replace(/^(?:\r?\n)+/, '');
    } else if (splitMode === 'line') {
      rest = rest.slice(splitAt + 1);
    } else if (splitMode === 'space') {
      rest = rest.slice(splitAt).replace(/^ +/, '');
    } else {
      rest = rest.slice(splitAt);
    }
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

export function findMatchingProject(projects, target) {
  const clean = String(target || '').trim();
  if (!clean || !Array.isArray(projects)) return null;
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

function slugifyProvider(raw) {
  return String(raw || '')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
}

export function normalizeReplyModel(raw) {
  if (!raw || typeof raw !== 'object') return { agent: '', model: '', effort: '' };
  const agent = typeof raw.agent === 'string' ? raw.agent.trim() : '';
  if (!agent || agent.toLowerCase() === 'auto') return { agent: '', model: '', effort: '' };
  return {
    agent,
    model: typeof raw.model === 'string' ? raw.model.trim() : '',
    effort: typeof raw.effort === 'string' ? raw.effort.trim() : '',
  };
}

function normalizeEffortAlias(raw) {
  const clean = String(raw || '').trim().toLowerCase();
  const compact = clean.replace(/[\s_-]+/g, '');
  if (compact === 'xhigh' || compact === 'extrahigh' || compact === 'veryhigh') return 'extra high';
  if (compact === 'med' || compact === 'medium') return 'medium';
  return clean;
}

function matchesSessionProject(sessionSummary, tag) {
  const clean = String(tag || '').trim();
  if (!clean || !sessionSummary || typeof sessionSummary !== 'object') return false;
  const lower = clean.toLowerCase();
  const names = Array.isArray(sessionSummary.projects) ? sessionSummary.projects : [];
  if (names.some((n) => String(n || '').trim().toLowerCase() === lower)) return true;
  const paths = Array.isArray(sessionSummary.project_paths) ? sessionSummary.project_paths : [];
  return paths.some((p) => {
    const norm = String(p || '').trim().replace(/\\/g, '/');
    return norm === clean.replace(/\\/g, '/') || norm.toLowerCase().endsWith(`/${lower}`);
  });
}

function findMatchingAgent(agents, target) {
  const clean = String(target || '').trim().replace(/^@/, '');
  if (!clean || !Array.isArray(agents)) return null;
  const lower = clean.toLowerCase();
  const slug = slugifyProvider(clean);
  return (
    agents.find((a) => String(a?.id || '').trim().toLowerCase() === lower) ||
    agents.find((a) => String(a?.handle || '').trim().toLowerCase() === lower) ||
    agents.find(
      (a) => Array.isArray(a?.aliases) && a.aliases.some((al) => String(al || '').trim().toLowerCase() === lower),
    ) ||
    agents.find((a) => String(a?.name || '').trim().toLowerCase() === lower) ||
    (slug ? agents.find((a) => slugifyProvider(a?.name) === slug) : null) ||
    null
  );
}

function findMatchingOption(choices, wanted, isEffort = false) {
  const clean = String(wanted || '').trim();
  if (!clean || !Array.isArray(choices)) return null;
  const lower = clean.toLowerCase();
  const direct =
    choices.find((c) => String(c?.value || '') === clean) ||
    choices.find((c) => String(c?.value || '').toLowerCase() === lower) ||
    choices.find((c) => String(c?.name || '').toLowerCase() === lower);
  if (direct || !isEffort) return direct || null;
  const norm = normalizeEffortAlias(clean);
  return choices.find((c) => normalizeEffortAlias(c?.name || c?.value) === norm) || null;
}

function formatAvailableModels(agent) {
  const models = Array.isArray(agent?.models) ? agent.models.map((m) => m.name || m.value).filter(Boolean) : [];
  const efforts = Array.isArray(agent?.efforts) ? agent.efforts.map((e) => e.name || e.value).filter(Boolean) : [];
  const parts = [];
  if (models.length > 0) parts.push(`Models: ${models.join(', ')}`);
  if (efforts.length > 0) parts.push(`Effort: ${efforts.join(', ')}`);
  return parts.length > 0 ? `${parts.join('. ')}.` : 'No selectable models are advertised on this host.';
}

function formatAvailableAgents(agents) {
  const list = (Array.isArray(agents) ? agents : [])
    .map((a) => (a?.handle ? `${a.name} (${a.handle})` : a?.name || a?.id || ''))
    .filter(Boolean);
  return list.length > 0 ? `Available agents: ${list.join(', ')}.` : 'No agents are enabled on this host.';
}

function matchAgentOptions(agentObj, rest, allowBareEffort) {
  const model = findMatchingOption(agentObj?.models, rest, false);
  if (model) return { model: model.value, effort: '' };
  if (allowBareEffort) {
    const effort = findMatchingOption(agentObj?.efforts, rest, true);
    if (effort) return { model: '', effort: effort.value };
  }
  const lastSlash = rest.lastIndexOf('/');
  if (lastSlash > 0) {
    const head = rest.slice(0, lastSlash).trim();
    const tail = rest.slice(lastSlash + 1).trim();
    const effort = findMatchingOption(agentObj?.efforts, tail, true);
    if (effort) {
      if (!head) return { model: '', effort: effort.value };
      const headModel = findMatchingOption(agentObj?.models, head, false);
      if (headModel) return { model: headModel.value, effort: effort.value };
    }
  }
  return null;
}

function parseLeadingBracket(text, allowStandalone) {
  const withRest = text.match(/^\[([^\]\r\n]{1,120})\]\s+([\s\S]+)$/);
  if (withRest) return { tag: withRest[1].trim(), after: withRest[2].trim(), standalone: false };
  if (allowStandalone) {
    const alone = text.match(/^\[([^\]\r\n]{1,120})\]$/);
    if (alone) return { tag: alone[1].trim(), after: '', standalone: true };
  }
  return null;
}

function resolveModelTag(rawTag, { agents, defaultAgentId, configuredAgentId, lockedAgent }) {
  const trimmed = String(rawTag || '').trim();
  const explicitMatch = trimmed.match(/^(?:model|agent)\s*:\s*(.*)$/i);
  const explicit = Boolean(explicitMatch);
  const body = (explicitMatch ? explicitMatch[1] : trimmed).trim();
  const lowerBody = body.toLowerCase();

  if (explicit && (!body || lowerBody === 'default' || lowerBody === 'auto')) {
    if (lockedAgent) {
      return { matched: true, reset: true, agent: lockedAgent.id, model: '', effort: '' };
    }
    return { matched: true, clearDefault: true, agent: '', model: '', effort: '' };
  }

  const slashIdx = body.indexOf('/');
  const hasSlash = slashIdx > 0;
  const firstSeg = hasSlash ? body.slice(0, slashIdx).trim() : body;
  const afterSlash = hasSlash ? body.slice(slashIdx + 1).trim() : '';

  if (lockedAgent) {
    // Only treat an agent name as an override when qualified by `/` or `agent:`/`model:` so bare
    // subject tags like `[Codex] is failing in CI` pass through as normal text.
    if (explicit || hasSlash) {
      const namedAgent = findMatchingAgent(agents, firstSeg);
      if (namedAgent) {
        if (namedAgent.id !== lockedAgent.id) {
          return {
            matched: true,
            error: `This thread is already running on ${lockedAgent.name}. Start a new mention or thread to use ${namedAgent.name}.`,
          };
        }
        const lowerRest = afterSlash.toLowerCase();
        if (!afterSlash || lowerRest === 'default' || lowerRest === 'auto') {
          return { matched: true, reset: true, agent: lockedAgent.id, model: '', effort: '' };
        }
        const opt = matchAgentOptions(lockedAgent, afterSlash, true);
        if (opt) return { matched: true, agent: lockedAgent.id, model: opt.model, effort: opt.effort };
        return {
          matched: true,
          error: `Unknown model or effort "${afterSlash}" for ${lockedAgent.name}. ${formatAvailableModels(lockedAgent)}`,
        };
      }
    }
    const opt = matchAgentOptions(lockedAgent, body, explicit);
    if (opt) return { matched: true, agent: lockedAgent.id, model: opt.model, effort: opt.effort };
    if (explicit) {
      return {
        matched: true,
        error: `Unknown model or effort "${body}" for ${lockedAgent.name}. ${formatAvailableModels(lockedAgent)}`,
      };
    }
    return { matched: false };
  }

  // New session: require `agent:`/`model:` prefix or `/` before matching an agent name so bare
  // subject tags like `[Codex] is failing in CI` are never hijacked.
  if (explicit && !hasSlash) {
    const exactAgent = findMatchingAgent(agents, body);
    if (exactAgent) {
      return { matched: true, agent: exactAgent.id, model: '', effort: '', effortOnly: false };
    }
  }

  if (hasSlash) {
    const prefixAgent = findMatchingAgent(agents, firstSeg);
    if (prefixAgent) {
      const lowerRest = afterSlash.toLowerCase();
      if (!afterSlash || lowerRest === 'default' || lowerRest === 'auto') {
        return { matched: true, agent: prefixAgent.id, model: '', effort: '', effortOnly: false };
      }
      const opt = matchAgentOptions(prefixAgent, afterSlash, true);
      if (opt) {
        return {
          matched: true,
          agent: prefixAgent.id,
          model: opt.model,
          effort: opt.effort,
          effortOnly: Boolean(opt.effort && !opt.model),
        };
      }
      return {
        matched: true,
        error: `Unknown model or effort "${afterSlash}" for ${prefixAgent.name}. ${formatAvailableModels(prefixAgent)}`,
      };
    }
  }

  const preferred =
    findMatchingAgent(agents, configuredAgentId) || findMatchingAgent(agents, defaultAgentId) || null;
  if (preferred) {
    const opt = matchAgentOptions(preferred, body, explicit);
    if (opt) {
      return {
        matched: true,
        agent: preferred.id,
        model: opt.model,
        effort: opt.effort,
        effortOnly: Boolean(opt.effort && !opt.model),
      };
    }
  }

  const uniqueMatches = [];
  for (const agentObj of agents) {
    if (preferred && agentObj.id === preferred.id) continue;
    const opt = matchAgentOptions(agentObj, body, explicit);
    if (opt) uniqueMatches.push({ agentObj, opt });
  }
  if (uniqueMatches.length === 1) {
    const { agentObj, opt } = uniqueMatches[0];
    return {
      matched: true,
      agent: agentObj.id,
      model: opt.model,
      effort: opt.effort,
      effortOnly: Boolean(opt.effort && !opt.model),
    };
  }
  if (uniqueMatches.length > 1 && explicit) {
    const names = uniqueMatches.map((m) => m.agentObj.handle || m.agentObj.name).join(', ');
    return {
      matched: true,
      error: `"${body}" matches multiple agents (${names}). Specify [agent/model].`,
    };
  }
  if (explicit) {
    return {
      matched: true,
      error: `Unknown agent or model "${body}". ${formatAvailableAgents(agents)}`,
    };
  }
  return { matched: false };
}

async function fetchAgentCatalog() {
  try {
    const res = await hostCall('agents.list', {});
    if (res && typeof res === 'object') {
      return {
        default_agent: typeof res.default_agent === 'string' ? res.default_agent : '',
        agents: Array.isArray(res.agents) ? res.agents : [],
      };
    }
  } catch {
    // Ignore when host doesn't support `agents.list`.
  }
  return { default_agent: '', agents: [] };
}

export async function resolveChatNewSession(rawText, cfg, preloadedProjects = null) {
  let rest = String(rawText || '').trim();
  const hasLeadingTag = /^\[[^\]\r\n]{1,120}\]\s+[\s\S]+$/.test(rest);
  let projects = Array.isArray(preloadedProjects) ? preloadedProjects : [];
  let agentCatalog = { default_agent: '', agents: [] };

  if (!Array.isArray(preloadedProjects) && (hasLeadingTag || String(cfg?.default_project || '').trim())) {
    try {
      const res = await hostCall('projects.list', {});
      projects = Array.isArray(res?.projects) ? res.projects : [];
    } catch {
      projects = [];
    }
  }
  if (hasLeadingTag) {
    agentCatalog = await fetchAgentCatalog();
  }

  const configured = normalizeReplyModel(cfg?.reply_model);
  const configuredAgent = findMatchingAgent(agentCatalog.agents, configured.agent);
  let chosenProject = null;
  let hasExplicitProject = false;
  let chosenModelOverride = null;

  for (let i = 0; i < 2; i += 1) {
    const parsed = parseLeadingBracket(rest, false);
    if (!parsed) break;
    const { tag, after } = parsed;
    const explicitModel = /^(?:model|agent)\s*:/i.test(tag);

    if (!chosenProject && !explicitModel) {
      const proj = findMatchingProject(projects, tag);
      if (proj?.path) {
        chosenProject = proj;
        hasExplicitProject = true;
        rest = after;
        continue;
      }
    }
    if (!chosenModelOverride) {
      const resolved = resolveModelTag(tag, {
        agents: agentCatalog.agents,
        defaultAgentId: agentCatalog.default_agent,
        configuredAgentId: configured.agent,
        lockedAgent: null,
      });
      if (resolved.matched) {
        if (resolved.error) return { error: resolved.error };
        chosenModelOverride = resolved;
        rest = after;
        continue;
      }
    }
    break;
  }

  if (!chosenProject) {
    chosenProject = findMatchingProject(projects, cfg?.default_project);
  }
  const folders = chosenProject?.path ? [chosenProject.path] : [];

  if (chosenModelOverride) {
    if (chosenModelOverride.clearDefault) {
      return {
        prompt: rest,
        folders,
        hasExplicitProject,
        hasModelOverride: true,
        agent: '',
        model: '',
        effort: '',
        strictModel: false,
      };
    }
    const targetId = String(chosenModelOverride.agent || '').toLowerCase();
    const sameConfiguredAgent =
      Boolean(configured.agent) &&
      (configured.agent.toLowerCase() === targetId ||
        (configuredAgent && String(configuredAgent.id || '').toLowerCase() === targetId));
    const inheritedModel =
      chosenModelOverride.effortOnly && !chosenModelOverride.model && sameConfiguredAgent ? configured.model : '';
    return {
      prompt: rest,
      folders,
      hasExplicitProject,
      hasModelOverride: true,
      agent: chosenModelOverride.agent || '',
      model: chosenModelOverride.model || inheritedModel,
      effort: chosenModelOverride.effort || '',
      strictModel: true,
    };
  }
  return {
    prompt: rest,
    folders,
    hasExplicitProject,
    hasModelOverride: false,
    agent: configured.agent,
    model: configured.model,
    effort: configured.effort,
    strictModel: false,
  };
}

export async function resolveExplicitProjectWithModel(rawText, cfg) {
  const text = String(rawText || '').trim();
  const first = parseLeadingBracket(text, false);
  if (!first) return null;
  let projects = [];
  try {
    const res = await hostCall('projects.list', {});
    projects = Array.isArray(res?.projects) ? res.projects : [];
  } catch {
    projects = [];
  }
  if (projects.length === 0) return null;
  const firstIsProject = Boolean(findMatchingProject(projects, first.tag)?.path);
  let secondIsProject = false;
  if (!firstIsProject) {
    const second = parseLeadingBracket(first.after, false);
    secondIsProject = Boolean(second && findMatchingProject(projects, second.tag)?.path);
  }
  if (!firstIsProject && !secondIsProject) return null;
  const resolved = await resolveChatNewSession(text, cfg, projects);
  if (resolved.error || resolved.hasExplicitProject) return resolved;
  return null;
}

export function buildSessionCreateArgs(resolved, originMeta) {
  const args = { prompt: resolved.prompt, folders: resolved.folders };
  if (originMeta) args.origin_meta = originMeta;
  if (resolved.agent) args.agent = resolved.agent;
  if (resolved.model) args.model = resolved.model;
  if (resolved.effort) args.effort = resolved.effort;
  if (resolved.agent || resolved.model || resolved.effort) {
    args.strict_model = resolved.strictModel;
  }
  return args;
}

export async function resolveChatFollowup(rawText, sessionSummary) {
  const text = String(rawText || '').trim();
  const first = parseLeadingBracket(text, true);
  if (!first) return { prompt: text, model: '', effort: '', reset: false, switchOnly: false };

  let candidate = first;
  if (!first.standalone && matchesSessionProject(sessionSummary, first.tag)) {
    const second = parseLeadingBracket(first.after, true);
    if (second) candidate = second;
  }

  const agentCatalog = await fetchAgentCatalog();
  const lockedAgent = findMatchingAgent(agentCatalog.agents, sessionSummary?.agent || '');
  if (!lockedAgent) {
    if (/^(?:model|agent)\s*:/i.test(candidate.tag)) {
      return { error: 'Could not determine the active agent for this thread to switch models.' };
    }
    return { prompt: text, model: '', effort: '', reset: false, switchOnly: false };
  }
  const resolved = resolveModelTag(candidate.tag, {
    agents: agentCatalog.agents,
    defaultAgentId: agentCatalog.default_agent,
    configuredAgentId: '',
    lockedAgent,
  });
  if (!resolved.matched) {
    return { prompt: text, model: '', effort: '', reset: false, switchOnly: false };
  }
  if (resolved.error) return { error: resolved.error };
  return {
    prompt: candidate.after,
    model: resolved.model || '',
    effort: resolved.effort || '',
    reset: Boolean(resolved.reset),
    switchOnly: candidate.standalone,
  };
}

export function formatThreadModelSwitch(res) {
  const agent = String(res?.agent || '').trim();
  if (res?.reset) {
    return agent ? `Switched this thread back to ${agent} defaults.` : 'Switched this thread back to default model settings.';
  }
  const model = String(res?.model || '').trim();
  const effort = String(res?.effort || '').trim();
  if (model && effort) {
    return agent ? `Switched this thread to ${agent} · ${model} (${effort}).` : `Switched this thread to ${model} (${effort}).`;
  }
  if (model) {
    return agent ? `Switched this thread to ${agent} · ${model}.` : `Switched this thread to ${model}.`;
  }
  if (effort) {
    return `Switched this thread to ${effort} effort.`;
  }
  return 'Updated thread model settings.';
}

export async function getLiveSession(sessionId, { requireNoProject = false } = {}) {
  if (!sessionId) return null;
  try {
    const info = await hostCall('sessions.get', { session: sessionId });
    const sess = info?.session;
    if (!sess || sess.archived || sess.settled) return null;
    if (requireNoProject && Array.isArray(sess.projects) && sess.projects.length > 0) return null;
    return sess;
  } catch {
    return null;
  }
}

export async function isSessionLive(sessionId, opts = {}) {
  return Boolean(await getLiveSession(sessionId, opts));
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
  let loading = null;
  let loadedBindings = false;
  let loadedSeqs = false;
  let bindings = { mainSessionId: '', [targetMapKey]: {}, bySession: {} };
  const handledSeqs = new Set();

  /** Reads what is kept, once: whoever asks while it is read waits for it too. Retries after failure. */
  function ensureLoaded() {
    if (loadedBindings && loadedSeqs) return Promise.resolve();
    if (!loading) {
      loading = load().finally(() => {
        if (!loadedBindings || !loadedSeqs) loading = null;
      });
    }
    return loading;
  }

  async function load() {
    if (!loadedBindings) {
      try {
        const saved = await hostCall('storage.get', { key: 'bindings' });
        if (saved?.value && typeof saved.value === 'object') {
          bindings = {
            mainSessionId: typeof saved.value.mainSessionId === 'string' ? saved.value.mainSessionId : '',
            [targetMapKey]:
              saved.value[targetMapKey] && typeof saved.value[targetMapKey] === 'object' ? saved.value[targetMapKey] : {},
            bySession: saved.value.bySession && typeof saved.value.bySession === 'object' ? saved.value.bySession : {},
          };
        } else {
          bindings = { mainSessionId: '', [targetMapKey]: {}, bySession: {} };
        }
        loadedBindings = true;
      } catch (err) {
        process.stderr.write(`Could not load ${label} thread bindings: ${err?.message || err}\n`);
      }
    }
    if (!loadedSeqs) {
      try {
        const seqs = await hostCall('storage.get', { key: 'handled_seqs' });
        if (Array.isArray(seqs?.value)) {
          for (const s of seqs.value) {
            if (typeof s === 'number') handledSeqs.add(s);
          }
        }
        loadedSeqs = true;
      } catch (err) {
        process.stderr.write(`Could not load ${label} handled seqs: ${err?.message || err}\n`);
      }
    }
  }

  function sortNewestFirst(recordMap) {
    return Object.entries(recordMap)
      .reverse()
      .sort((a, b) => (b[1]?.updatedAt || 0) - (a[1]?.updatedAt || 0));
  }

  function mapFromNewestFirst(entries) {
    // Store oldest-first so repeated trims preserve insertion-order tie-breaking.
    const out = {};
    for (const [k, v] of entries.slice().reverse()) {
      out[k] = v;
    }
    return out;
  }

  function trimBindings() {
    let nextBySession = bindings.bySession;
    let nextTargets = bindings[targetMapKey];
    const sessionEntries = sortNewestFirst(nextBySession);
    if (sessionEntries.length > maxBindings) {
      const kept = sessionEntries.slice(0, maxBindings);
      if (
        bindings.mainSessionId &&
        nextBySession[bindings.mainSessionId] &&
        !kept.some(([sid]) => sid === bindings.mainSessionId)
      ) {
        kept.push([bindings.mainSessionId, nextBySession[bindings.mainSessionId]]);
      }
      const keptIds = new Set(kept.map(([sid]) => sid));
      nextBySession = mapFromNewestFirst(kept);
      const filteredTargets = {};
      for (const [tk, info] of Object.entries(nextTargets)) {
        if (info?.sessionId && keptIds.has(info.sessionId)) filteredTargets[tk] = info;
      }
      nextTargets = filteredTargets;
    }

    const targetEntries = sortNewestFirst(nextTargets);
    if (targetEntries.length > maxBindings) {
      nextTargets = mapFromNewestFirst(targetEntries.slice(0, maxBindings));
    }

    bindings = { mainSessionId: bindings.mainSessionId, [targetMapKey]: nextTargets, bySession: nextBySession };

    // Safety cap: keep the serialized payload comfortably under the host's 256 KB storage limit.
    let bytes = Buffer.byteLength(JSON.stringify(bindings), 'utf8');
    if (bytes > BRIDGE_STORAGE_BUDGET_BYTES) {
      const sortedTargets = sortNewestFirst(bindings[targetMapKey]);
      while (sortedTargets.length > 1 && bytes > BRIDGE_STORAGE_BUDGET_BYTES) {
        sortedTargets.pop();
        bindings[targetMapKey] = mapFromNewestFirst(sortedTargets);
        bytes = Buffer.byteLength(JSON.stringify(bindings), 'utf8');
      }
    }
    if (bytes > BRIDGE_STORAGE_BUDGET_BYTES) {
      const sortedSessions = sortNewestFirst(bindings.bySession);
      while (sortedSessions.length > 1 && bytes > BRIDGE_STORAGE_BUDGET_BYTES) {
        let evictIdx = -1;
        for (let i = sortedSessions.length - 1; i >= 0; i -= 1) {
          if (sortedSessions[i][0] !== bindings.mainSessionId) {
            evictIdx = i;
            break;
          }
        }
        if (evictIdx === -1) break;
        const [evictedId] = sortedSessions.splice(evictIdx, 1)[0];
        bindings.bySession = mapFromNewestFirst(sortedSessions);
        for (const [tk, info] of Object.entries(bindings[targetMapKey])) {
          if (info?.sessionId === evictedId) delete bindings[targetMapKey][tk];
        }
        bytes = Buffer.byteLength(JSON.stringify(bindings), 'utf8');
      }
    }
  }

  async function save() {
    if (!loadedBindings) {
      process.stderr.write(`Skipping ${label} thread bindings save because initial load failed.\n`);
      return;
    }
    trimBindings();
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
    if (!loadedSeqs) return true;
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
    delete bindings.bySession[sessionId];
    bindings.bySession[sessionId] = sessionRecord;
    if (bindTarget) {
      delete bindings[targetMapKey][targetKey];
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
