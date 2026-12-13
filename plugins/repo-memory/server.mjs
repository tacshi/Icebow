import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';

let nextRpcId = 1;
const pendingHostCalls = new Map();
const MAX_ENTRIES = 100;
const VALID_KINDS = new Set(['pitfall', 'convention', 'note', 'ci_failure', 'turn_summary']);
let storageChain = Promise.resolve();

function withStorageLock(fn) {
  const next = storageChain.then(fn, fn);
  storageChain = next.catch(() => {});
  return next;
}

function repoScopeFromFolders(folders) {
  if (!Array.isArray(folders) || folders.length === 0) return 'default';
  for (const item of folders) {
    const raw = String(item || '').trim().replace(/\\/g, '/').replace(/\/+$/, '');
    if (!raw) continue;
    const wtMatch = raw.match(/\/worktrees\/[^/]+\/([^/]+)$/i);
    if (wtMatch && wtMatch[1]) {
      const repo = wtMatch[1].toLowerCase();
      if (repo && repo !== 'worktrees' && repo !== 'general') return repo;
    }
    const base = raw.split('/').filter(Boolean).pop()?.toLowerCase();
    if (base && base !== 'worktrees' && base !== 'general') {
      return base;
    }
  }
  return 'default';
}

function entryMatchesScope(entry, scope) {
  if (!scope || scope === 'default') return true;
  const entryScope = entry.repo || 'default';
  if (entryScope === scope) return true;
  return entryScope === 'default' && !entry.auto;
}

function hostCall(method, params) {
  return new Promise((resolve, reject) => {
    const id = nextRpcId++;
    pendingHostCalls.set(id, { resolve, reject });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
}

function compactText(raw, maxLen = 200) {
  const single = String(raw || '')
    .replace(/\s+/g, ' ')
    .trim();
  if (single.length <= maxLen) return single;
  return `${single.slice(0, maxLen - 1)}…`;
}

function tokenize(raw) {
  return String(raw || '')
    .toLowerCase()
    .split(/[^a-z0-9_./-]+/)
    .filter((tok) => tok.length >= 3);
}

async function loadEntries() {
  const res = await hostCall('storage.get', { key: 'entries' });
  return Array.isArray(res?.value) ? res.value : [];
}

function capEntries(entries) {
  if (entries.length <= MAX_ENTRIES) return entries;
  const manual = entries.filter((e) => !e.auto);
  const auto = entries.filter((e) => e.auto);
  const keepAuto = Math.max(0, MAX_ENTRIES - manual.length);
  return [...manual.slice(-MAX_ENTRIES), ...auto.slice(-keepAuto)].sort((a, b) => a.at_ms - b.at_ms);
}

async function saveEntries(entries) {
  const capped = capEntries(entries);
  await hostCall('storage.set', { key: 'entries', value: capped });
  await hostCall('canvas.update', {
    id: 'notes',
    state: {
      entries: [...capped].reverse(),
      count: capped.length,
    },
  });
  return capped;
}

function matchEntries(entries, rawQuery, limit = 10) {
  const cap = Math.max(1, Math.min(50, Number(limit || 10)));
  const tokens = tokenize(rawQuery);
  if (tokens.length === 0) {
    return [...entries].reverse().slice(0, cap);
  }
  const scored = [];
  for (const entry of entries) {
    const hay = `${entry.kind} ${entry.text} ${(entry.tags || []).join(' ')}`.toLowerCase();
    let hits = 0;
    for (const tok of tokens) {
      if (hay.includes(tok)) hits += 1;
    }
    if (hits > 0) {
      const weight = entry.auto ? hits : hits + 2;
      scored.push({ entry, weight });
    }
  }
  scored.sort((a, b) => b.weight - a.weight || b.entry.at_ms - a.entry.at_ms);
  return scored.slice(0, cap).map((s) => s.entry);
}

async function dispatch(method, args, session, folders = []) {
  const scope = repoScopeFromFolders(folders);
  if (method === 'list' || method === 'recall') {
    const allEntries = await loadEntries();
    const entries = folders.length > 0 ? allEntries.filter((e) => entryMatchesScope(e, scope)) : allEntries;
    const matched = matchEntries(entries, args?.query, args?.limit ?? 20);
    return { entries: matched, count: matched.length, total: entries.length };
  }
  if (method === 'remember' || method === 'add') {
    const text = compactText(args?.text, 280);
    if (!text) throw new Error('Memory note text cannot be empty.');
    const reqKind = String(args?.kind || 'pitfall').toLowerCase();
    const kind = VALID_KINDS.has(reqKind) ? reqKind : 'pitfall';
    const tags = Array.isArray(args?.tags)
      ? args.tags.map((t) => String(t).trim()).filter(Boolean).slice(0, 8)
      : [];
    return withStorageLock(async () => {
      const entries = await loadEntries();
      const entry = {
        id: `mem_${randomUUID().slice(0, 8)}`,
        kind,
        text,
        tags,
        repo: scope,
        session: session || null,
        turn: null,
        seq: null,
        auto: false,
        at_ms: Date.now(),
      };
      entries.push(entry);
      const saved = await saveEntries(entries);
      return { entry, count: saved.length };
    });
  }
  if (method === 'forget' || method === 'delete') {
    const targetId = String(args?.id || '').trim();
    if (!targetId) throw new Error('Entry id is required.');
    return withStorageLock(async () => {
      const entries = await loadEntries();
      const filtered = entries.filter((e) => e.id !== targetId);
      const removed = filtered.length !== entries.length;
      const saved = await saveEntries(filtered);
      return { removed, count: saved.length };
    });
  }
  if (method === 'clear_auto') {
    return withStorageLock(async () => {
      const entries = await loadEntries();
      const saved = await saveEntries(entries.filter((e) => !e.auto));
      return { count: saved.length };
    });
  }
  throw new Error(`Unknown repo-memory method: ${method}`);
}

async function handleHook(params) {
  const event = params?.event;
  const payload = params?.payload || {};
  const session = params?.session || payload?.session || null;
  const seq = Number(params?.seq || 0);
  const atMs = Number(params?.at_ms || Date.now());
  const scope = repoScopeFromFolders(payload?.folders || []);

  if (event === 'ci.failed') {
    const checks = Array.isArray(payload.failed_checks) ? payload.failed_checks : [];
    const pr = payload.pr ?? '?';
    const sha = String(payload.head_sha || '').slice(0, 7);
    const shaSuffix = sha ? ` (${sha})` : '';
    const checkSummary = checks.length > 0 ? checks.join(', ') : 'unknown check';
    return withStorageLock(async () => {
      const entries = await loadEntries();
      entries.push({
        id: `ci_${seq || randomUUID().slice(0, 8)}`,
        kind: 'ci_failure',
        text: compactText(`PR #${pr}${shaSuffix} failed CI checks: ${checkSummary}`, 240),
        tags: checks.slice(0, 6),
        repo: scope,
        session,
        turn: payload.turn != null ? Number(payload.turn) : null,
        seq,
        auto: true,
        at_ms: atMs,
      });
      const saved = await saveEntries(entries);
      return { recorded: true, count: saved.length };
    });
  }

  if (event === 'session.turn.after') {
    const filesChanged = Number(payload.files_changed || 0);
    const says = compactText(payload.says, 200);
    if (!payload.finished || filesChanged <= 0 || !says) {
      return { recorded: false };
    }
    const turn = Number(payload.turn || 0);
    return withStorageLock(async () => {
      const entries = await loadEntries();
      entries.push({
        id: `turn_${session || 'host'}_${turn}_${seq || randomUUID().slice(0, 6)}`,
        kind: 'turn_summary',
        text: `${says} (${filesChanged} file${filesChanged === 1 ? '' : 's'} touched)`,
        tags: [`turn-${turn}`],
        repo: scope,
        session,
        turn,
        seq,
        auto: true,
        at_ms: atMs,
      });
      const saved = await saveEntries(entries);
      return { recorded: true, count: saved.length };
    });
  }

  if (event === 'session.rewound') {
    if (!session) return { pruned: 0 };
    const remainingTurns = payload.remaining_turns != null ? Number(payload.remaining_turns) : 0;
    return withStorageLock(async () => {
      const entries = await loadEntries();
      const kept = entries.filter((entry) => {
        if (!entry.auto || entry.session !== session) return true;
        if (entry.turn != null) return entry.turn <= remainingTurns;
        return remainingTurns > 0;
      });
      const pruned = entries.length - kept.length;
      if (pruned > 0) {
        await saveEntries(kept);
      }
      return { pruned };
    });
  }

  return { ok: true };
}

async function handleIntercept(params) {
  if (params?.interceptor !== 'session.turn.before') {
    return {};
  }
  const allEntries = await loadEntries();
  const scope = repoScopeFromFolders(params?.payload?.folders || []);
  const entries = allEntries.filter((e) => entryMatchesScope(e, scope));
  if (entries.length === 0) {
    return {};
  }
  const promptText = String(params?.payload?.text || '');
  const pinned = entries.filter((e) => !e.auto).slice(-5);
  const recentCi = entries.filter((e) => e.kind === 'ci_failure').slice(-2);
  const contextual = matchEntries(
    entries.filter((e) => e.kind === 'turn_summary'),
    promptText,
    2,
  );

  const seen = new Set();
  const selected = [];
  for (const item of [...pinned, ...recentCi, ...contextual]) {
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    selected.push(item);
    if (selected.length >= 6) break;
  }
  if (selected.length === 0) {
    return {};
  }
  const lines = selected.map((e) => `- [${e.kind}] ${e.text}`);
  return {
    prepend_context: `Repository memory & known pitfalls:\n${lines.join('\n')}`,
  };
}

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
let inFlight = 0;
let stdinClosed = false;

function maybeExitOnEof() {
  if (stdinClosed && inFlight === 0) {
    process.exit(0);
  }
}

rl.on('close', () => {
  stdinClosed = true;
  maybeExitOnEof();
});
process.stdin.on('end', () => {
  stdinClosed = true;
  maybeExitOnEof();
});

rl.on('line', async (line) => {
  if (!line.trim()) return;
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }

  if (!frame.method && frame.id != null && pendingHostCalls.has(frame.id)) {
    const pending = pendingHostCalls.get(frame.id);
    pendingHostCalls.delete(frame.id);
    if (frame.error) pending.reject(new Error(frame.error.message || 'Host RPC error'));
    else pending.resolve(frame.result);
    return;
  }

  inFlight += 1;
  const reply = (result) => {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: frame.id, result }) + '\n');
  };
  const fail = (err) => {
    process.stdout.write(
      JSON.stringify({
        jsonrpc: '2.0',
        id: frame.id,
        error: { code: -32000, message: err instanceof Error ? err.message : String(err) },
      }) + '\n',
    );
  };

  try {
    if (frame.method === 'plugin.initialize') {
      reply({ protocol: 'alton-plugin/1' });
    } else if (frame.method === 'plugin.call') {
      reply(await dispatch(frame.params?.method, frame.params?.params, frame.params?.session, frame.params?.folders || []));
    } else if (frame.method === 'plugin.tool_call') {
      reply(await dispatch(frame.params?.tool, frame.params?.arguments, frame.params?.session, frame.params?.folders || []));
    } else if (frame.method === 'plugin.hook') {
      reply(await handleHook(frame.params));
    } else if (frame.method === 'plugin.intercept') {
      reply(await handleIntercept(frame.params));
    } else if (frame.method === 'plugin.shutdown') {
      reply({ ok: true });
      process.exit(0);
    } else {
      reply({ ok: true });
    }
  } catch (err) {
    fail(err);
  } finally {
    inFlight -= 1;
    maybeExitOnEof();
  }
});
