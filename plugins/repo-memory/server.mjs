import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';

let nextRpcId = 1;
const pendingHostCalls = new Map();
const MAX_ENTRIES = 120;
const CI_STALE_MS = 7 * 24 * 60 * 60 * 1000;
const VALID_KINDS = new Set([
  'pitfall',
  'convention',
  'decision',
  'note',
  'ci_failure',
  'turn_summary',
  'compaction',
]);
let storageChain = Promise.resolve();
const lastInjectedBySession = new Map();
let knownHostProjects = [];

function withStorageLock(fn) {
  const next = storageChain.then(fn, fn);
  storageChain = next.catch(() => {});
  return next;
}

function normalizePath(raw) {
  return String(raw || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/\/+$/, '');
}

function isPathScope(raw) {
  const s = String(raw || '');
  return s.startsWith('/') || /^[a-zA-Z]:\//.test(s);
}

function isSlugScope(raw) {
  const s = String(raw || '');
  return Boolean(s) && !isPathScope(s) && s.includes('/');
}

function isLegacyBasenameScope(scopeKey) {
  return Boolean(scopeKey) && scopeKey !== 'default' && !scopeKey.includes('/') && !scopeKey.includes(':');
}

function defaultScope() {
  return { key: 'default', pathKey: null, slugKey: null, label: 'General', legacyBase: 'default' };
}

function scopeFromProject(proj) {
  const normPath = normalizePath(proj?.path);
  const slug = String(proj?.slug || '')
    .trim()
    .toLowerCase();
  const base = normPath.split('/').filter(Boolean).pop() || (slug ? slug.split('/').pop() : '') || '';
  const label = String(proj?.name || base || slug || 'Project').trim();
  const pathKey = normPath || null;
  const slugKey = slug || null;
  // Prefer canonical project root path as primary key so entries written before vs. after
  // `branches::watch` discovers a GitHub slug always share one stable primary key.
  const key = pathKey || slugKey || 'default';
  return {
    key,
    pathKey,
    slugKey,
    label,
    legacyBase: base.toLowerCase() || 'default',
  };
}

function rememberKnownProjects(list) {
  if (!Array.isArray(list) || list.length === 0) return;
  const byKey = new Map();
  for (const item of [...knownHostProjects, ...list]) {
    if (!item || typeof item !== 'object') continue;
    const sc = scopeFromProject(item);
    if (sc.key === 'default') continue;
    const prev = byKey.get(sc.key);
    byKey.set(sc.key, {
      path: sc.pathKey || prev?.path || '',
      slug: sc.slugKey || prev?.slug || '',
      name: sc.label || prev?.name || '',
    });
  }
  knownHostProjects = [...byKey.values()];
}

function resolveScope(projects, folders) {
  rememberKnownProjects(projects);
  if (Array.isArray(projects) && projects.length > 0) {
    for (const proj of projects) {
      if (!proj || typeof proj !== 'object') continue;
      const sc = scopeFromProject(proj);
      if (sc.key !== 'default') return sc;
    }
  }
  if (Array.isArray(folders) && folders.length > 0) {
    for (const item of folders) {
      const raw = normalizePath(item);
      if (!raw) continue;
      const wtMatch = raw.match(/\/worktrees\/[^/]+\/([^/]+)$/i);
      if (wtMatch && wtMatch[1]) {
        const repo = wtMatch[1];
        const lower = repo.toLowerCase();
        if (lower && lower !== 'worktrees' && lower !== 'general') {
          return { key: lower, pathKey: null, slugKey: null, label: repo, legacyBase: lower };
        }
      }
      const base = raw.split('/').filter(Boolean).pop() || '';
      const lower = base.toLowerCase();
      if (lower && lower !== 'worktrees' && lower !== 'general') {
        return { key: raw, pathKey: isPathScope(raw) ? raw : null, slugKey: null, label: base, legacyBase: lower };
      }
    }
  }
  return defaultScope();
}

function entryPathKey(entry) {
  if (entry?.repoPath) return normalizePath(entry.repoPath) || null;
  if (isPathScope(entry?.repo)) return normalizePath(entry.repo) || null;
  return null;
}

function entrySlugKey(entry) {
  if (entry?.repoSlug) return String(entry.repoSlug).trim().toLowerCase() || null;
  if (isSlugScope(entry?.repo)) return String(entry.repo).trim().toLowerCase() || null;
  return null;
}

function resolveExplicitScope(repoArg, entries = []) {
  const raw = String(repoArg || '').trim();
  if (!raw || raw === 'default') return defaultScope();
  const norm = normalizePath(raw);
  const lower = raw.toLowerCase();
  for (const proj of knownHostProjects) {
    const sc = scopeFromProject(proj);
    if (sc.key === norm || sc.key === lower || sc.pathKey === norm || sc.slugKey === lower) {
      return sc;
    }
  }
  for (const entry of entries) {
    const ePath = entryPathKey(entry);
    const eSlug = entrySlugKey(entry);
    if (entry.repo === raw || ePath === norm || eSlug === lower) {
      const base = (ePath || eSlug || raw).split('/').filter(Boolean).pop() || raw;
      return {
        key: ePath || eSlug || raw,
        pathKey: ePath,
        slugKey: eSlug,
        label: entry.repoLabel || base,
        legacyBase: base.toLowerCase(),
      };
    }
  }
  const base = norm.split('/').filter(Boolean).pop() || raw;
  return {
    key: isPathScope(norm) ? norm : lower,
    pathKey: isPathScope(norm) ? norm : null,
    slugKey: isSlugScope(lower) ? lower : null,
    label: base,
    legacyBase: base.toLowerCase(),
  };
}

function entryMatchesScope(entry, scope) {
  if (!scope || scope.key === 'default') return true;
  const entryRepo = entry.repo || 'default';
  if (entryRepo === 'default' && !entry.auto) return true;
  const ePath = entryPathKey(entry);
  const eSlug = entrySlugKey(entry);
  if (scope.pathKey && ePath && scope.pathKey === ePath) return true;
  if (scope.slugKey && eSlug && scope.slugKey === eSlug) return true;
  if (entryRepo === scope.key) return true;
  if (isLegacyBasenameScope(entryRepo) && scope.legacyBase && entryRepo === scope.legacyBase) {
    return true;
  }
  return false;
}

function entryPrNumber(entry) {
  if (entry.pr != null && Number.isFinite(Number(entry.pr))) {
    return Number(entry.pr);
  }
  const match = String(entry.text || '').match(/\bPR #(\d+)\b/i);
  return match ? Number(match[1]) : null;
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

function buildRepoIndex(entries) {
  const items = [];
  const findExisting = (pathKey, slugKey, key) =>
    items.find(
      (r) =>
        r.key === key ||
        (pathKey && r.pathKey && r.pathKey === pathKey) ||
        (slugKey && r.slugKey && r.slugKey === slugKey),
    );

  for (const proj of knownHostProjects) {
    const sc = scopeFromProject(proj);
    if (sc.key === 'default') continue;
    const hit = findExisting(sc.pathKey, sc.slugKey, sc.key);
    if (!hit) {
      items.push({
        key: sc.key,
        pathKey: sc.pathKey,
        slugKey: sc.slugKey,
        aliases: [sc.key, sc.pathKey, sc.slugKey].filter(Boolean),
        label: sc.label,
      });
    }
  }

  for (const entry of entries) {
    const key = entry.repo || 'default';
    const ePath = entryPathKey(entry);
    const eSlug = entrySlugKey(entry);
    const hit = findExisting(ePath, eSlug, key);
    if (hit) {
      for (const alias of [key, ePath, eSlug]) {
        if (alias && !hit.aliases.includes(alias)) hit.aliases.push(alias);
      }
      if (!hit.pathKey && ePath) hit.pathKey = ePath;
      if (!hit.slugKey && eSlug) hit.slugKey = eSlug;
    } else {
      const fallback = key === 'default' ? 'General' : key.split('/').filter(Boolean).pop() || key;
      items.push({
        key,
        pathKey: ePath,
        slugKey: eSlug,
        aliases: [...new Set([key, ePath, eSlug].filter(Boolean))],
        label: entry.repoLabel || fallback,
      });
    }
  }

  return items
    .map(({ key, label, aliases }) => ({ key, label, aliases }))
    .sort((a, b) => {
      if (a.key === 'default') return -1;
      if (b.key === 'default') return 1;
      return a.label.localeCompare(b.label);
    });
}

async function publishCanvasState(entries) {
  const repos = buildRepoIndex(entries);
  const state = {
    entries: [...entries].reverse(),
    repos,
    count: entries.length,
  };
  await hostCall('canvas.update', { id: 'notes', state });
  return state;
}

async function saveEntries(entries) {
  const capped = capEntries(entries);
  await hostCall('storage.set', { key: 'entries', value: capped });
  await publishCanvasState(capped);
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
      let weight = entry.auto ? hits : hits + 2;
      if (entry.verified) weight += 1;
      scored.push({ entry, weight });
    }
  }
  scored.sort((a, b) => b.weight - a.weight || b.entry.at_ms - a.entry.at_ms);
  return scored.slice(0, cap).map((s) => s.entry);
}

function redactCommandSecrets(raw) {
  let cmd = String(raw || '').replace(/\s+/g, ' ').trim();
  if (!cmd) return '';
  let cdPrefix = '';
  const cdMatch = cmd.match(/^(cd\s+\S+\s*&&\s*)(.*)$/);
  if (cdMatch) {
    cdPrefix = cdMatch[1].replace(/\s+/g, ' ').trim() + ' ';
    cmd = cdMatch[2].trim();
  }
  const words = cmd.split(' ').filter(Boolean);
  let idx = 0;
  while (idx < words.length && /^[A-Za-z_][A-Za-z0-9_]*=/.test(words[idx])) {
    idx += 1;
  }
  if (idx >= words.length) return '';
  const sensitiveKey = /(key|token|secret|pass|pwd|auth|cred|cookie|bearer|dsn|database[-_]url|db[-_]url|conn|private)/i;
  const secretToken = /^(sk-|gh[pousr]_|github_pat_|glpat-|xox[baprs]-|AKIA)[A-Za-z0-9_\-]{8,}|^eyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+$/;
  const redactUrl = (w) => w.replace(/([a-zA-Z][a-zA-Z0-9+.-]*:\/\/)([^/\s?#]+@)/g, '$1[REDACTED]@');
  const out = [words[idx]];
  let redactNext = false;
  for (let i = idx + 1; i < words.length; i += 1) {
    const arg = words[i];
    if (redactNext) {
      out.push('[REDACTED]');
      redactNext = false;
      continue;
    }
    const eq = arg.indexOf('=');
    if (arg.startsWith('-')) {
      if (eq > 0) {
        const flag = arg.slice(0, eq);
        const val = arg.slice(eq + 1);
        out.push(sensitiveKey.test(flag) || secretToken.test(val) ? `${flag}=[REDACTED]` : `${flag}=${redactUrl(val)}`);
      } else {
        if (sensitiveKey.test(arg)) redactNext = true;
        out.push(arg);
      }
      continue;
    }
    if (eq > 0 && /^[A-Za-z_][A-Za-z0-9_]*$/.test(arg.slice(0, eq))) {
      const k = arg.slice(0, eq);
      const val = arg.slice(eq + 1);
      out.push(sensitiveKey.test(k) || secretToken.test(val) ? `${k}=[REDACTED]` : `${k}=${redactUrl(val)}`);
      continue;
    }
    out.push(secretToken.test(arg) ? '[REDACTED]' : redactUrl(arg));
  }
  return `${cdPrefix}${out.join(' ')}`.trim();
}

function passingCheckCommands(checks) {
  if (!Array.isArray(checks)) return [];
  const seen = new Set();
  const out = [];
  for (const check of checks) {
    if (!check || !check.passed) continue;
    const cmd = compactText(redactCommandSecrets(check.command), 80);
    if (cmd && !seen.has(cmd)) {
      seen.add(cmd);
      out.push(cmd);
    }
  }
  return out;
}

async function dispatch(method, args, session, folders = [], projects = [], allProjects = [], fromCanvas = false) {
  rememberKnownProjects(allProjects);
  rememberKnownProjects(projects);

  if (method === 'sync') {
    const entries = await loadEntries();
    return publishCanvasState(entries);
  }

  // Host-scoped Stage Canvas calls (`fromCanvas && !session`) have no active session, so they must
  // NOT collapse onto `folders[0]` (the oldest registered workspace root); use explicit `args.repo`
  // or `'default'` (`General`).
  const implicitScope = fromCanvas && !session ? defaultScope() : resolveScope(projects, folders);
  const hasExplicitScope =
    Boolean(args?.repo) ||
    (!fromCanvas && ((Array.isArray(projects) && projects.length > 0) || (Array.isArray(folders) && folders.length > 0))) ||
    (fromCanvas && Boolean(session) && Array.isArray(projects) && projects.length > 0);

  if (method === 'list' || method === 'recall') {
    const allEntries = await loadEntries();
    const scope = args?.repo ? resolveExplicitScope(args.repo, allEntries) : implicitScope;
    let entries = hasExplicitScope ? allEntries.filter((e) => entryMatchesScope(e, scope)) : allEntries;
    const kindFilter = String(args?.kind || '').trim().toLowerCase();
    if (kindFilter && VALID_KINDS.has(kindFilter)) {
      entries = entries.filter((e) => e.kind === kindFilter);
    }
    const matched = matchEntries(entries, args?.query, args?.limit ?? 20);
    return { entries: matched, count: matched.length, total: entries.length };
  }

  if (method === 'remember' || method === 'add') {
    const text = compactText(args?.text, 280);
    if (!text) throw new Error('Memory note text cannot be empty.');
    const reqKind = String(args?.kind || 'pitfall').toLowerCase();
    const kind = ['pitfall', 'convention', 'decision', 'note'].includes(reqKind) ? reqKind : 'pitfall';
    const tags = Array.isArray(args?.tags)
      ? args.tags.map((t) => String(t).trim()).filter(Boolean).slice(0, 8)
      : [];
    return withStorageLock(async () => {
      const entries = await loadEntries();
      const targetScope = args?.repo != null ? resolveExplicitScope(args.repo, entries) : implicitScope;
      const entry = {
        id: `mem_${randomUUID().slice(0, 8)}`,
        kind,
        text,
        tags,
        repo: targetScope.key,
        repoPath: targetScope.pathKey,
        repoSlug: targetScope.slugKey,
        repoLabel: targetScope.label,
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
      const repoArg = String(args?.repo || '').trim();
      const scope = repoArg && repoArg !== 'all' ? resolveExplicitScope(repoArg, entries) : null;
      const kept = entries.filter((e) => {
        if (!e.auto) return true;
        if (repoArg === 'default') {
          return Boolean(e.repo && e.repo !== 'default');
        }
        if (scope && scope.key !== 'default') {
          return !entryMatchesScope(e, scope);
        }
        return false;
      });
      const saved = await saveEntries(kept);
      return { count: saved.length };
    });
  }

  throw new Error(`Unknown repo-memory method: ${method}`);
}

async function resolveCiFailures(scope, session, prNumber) {
  return withStorageLock(async () => {
    const entries = await loadEntries();
    const kept = entries.filter((entry) => {
      if (entry.kind !== 'ci_failure' || !entry.auto) return true;
      if (prNumber != null) {
        const entryPr = entryPrNumber(entry);
        if (entryPr === prNumber && (entryMatchesScope(entry, scope) || scope.key === 'default')) {
          return false;
        }
        return true;
      }
      if (session && entry.session === session && entryMatchesScope(entry, scope)) {
        return false;
      }
      return true;
    });
    const resolved = entries.length - kept.length;
    if (resolved > 0) {
      await saveEntries(kept);
    }
    return { resolved, count: kept.length };
  });
}

async function handleHook(params) {
  const event = params?.event;
  const payload = params?.payload || {};
  const session = params?.session || payload?.session || null;
  const seq = Number(params?.seq || 0);
  const atMs = Number(params?.at_ms || Date.now());
  const scope = resolveScope(payload?.projects || [], payload?.folders || []);

  if (event === 'ci.failed') {
    const checks = Array.isArray(payload.failed_checks) ? payload.failed_checks : [];
    const prNum = payload.pr != null && Number.isFinite(Number(payload.pr)) ? Number(payload.pr) : null;
    const prLabel = prNum != null ? `PR #${prNum}` : 'CI';
    const sha = String(payload.head_sha || '').slice(0, 7);
    const shaSuffix = sha ? ` (${sha})` : '';
    const checkSummary = checks.length > 0 ? checks.join(', ') : 'unknown check';
    return withStorageLock(async () => {
      const entries = await loadEntries();
      // Replace any existing auto ci_failure for the same PR (or same non-PR session) in this project.
      const filtered = entries.filter((entry) => {
        if (entry.kind !== 'ci_failure' || !entry.auto) return true;
        if (!entryMatchesScope(entry, scope)) return true;
        if (prNum != null && entryPrNumber(entry) === prNum) return false;
        if (prNum == null && session && entryPrNumber(entry) == null && entry.session === session) return false;
        return true;
      });
      filtered.push({
        id: `ci_${seq || randomUUID().slice(0, 8)}`,
        kind: 'ci_failure',
        text: compactText(`${prLabel}${shaSuffix} failed CI checks: ${checkSummary}`, 240),
        tags: checks.slice(0, 6),
        pr: prNum,
        head_sha: sha || null,
        repo: scope.key,
        repoPath: scope.pathKey,
        repoSlug: scope.slugKey,
        repoLabel: scope.label,
        session,
        turn: payload.turn != null ? Number(payload.turn) : null,
        seq,
        auto: true,
        at_ms: atMs,
      });
      const saved = await saveEntries(filtered);
      return { recorded: true, count: saved.length };
    });
  }

  if (event === 'ci.passed') {
    const prNum = payload.pr != null && Number.isFinite(Number(payload.pr)) ? Number(payload.pr) : null;
    return resolveCiFailures(scope, session, prNum);
  }

  if (event === 'pr.merged' || event === 'pr.closed') {
    const prNum = payload.pr != null && Number.isFinite(Number(payload.pr)) ? Number(payload.pr) : null;
    if (prNum == null) return { resolved: 0 };
    return resolveCiFailures(scope, session, prNum);
  }

  if (event === 'session.turn.after') {
    const filesChanged = Number(payload.files_changed || 0);
    const passedChecks = passingCheckCommands(payload.checks);
    const says = compactText(payload.says, 200);
    if (!payload.finished || (filesChanged <= 0 && passedChecks.length === 0) || !says) {
      return { recorded: false };
    }
    const turn = Number(payload.turn || 0);
    const details = [];
    if (filesChanged > 0) {
      details.push(`${filesChanged} file${filesChanged === 1 ? '' : 's'} touched`);
    }
    if (passedChecks.length > 0) {
      details.push(`passed: ${passedChecks.slice(0, 2).join(', ')}`);
    }
    const text = compactText(`${says} (${details.join('; ')})`, 260);
    const tags = [`turn-${turn}`, ...passedChecks.slice(0, 3)];
    return withStorageLock(async () => {
      const entries = await loadEntries();
      const existingIdx = entries.findIndex(
        (e) => e.auto && e.kind === 'turn_summary' && e.session === session && e.turn === turn,
      );
      const nextEntry = {
        id:
          existingIdx >= 0
            ? entries[existingIdx].id
            : `turn_${session || 'host'}_${turn}_${seq || randomUUID().slice(0, 6)}`,
        kind: 'turn_summary',
        text,
        tags,
        repo: scope.key,
        repoPath: scope.pathKey || (existingIdx >= 0 ? entries[existingIdx].repoPath || null : null),
        repoSlug: scope.slugKey || (existingIdx >= 0 ? entries[existingIdx].repoSlug || null : null),
        repoLabel: scope.label,
        session,
        turn,
        seq,
        verified: existingIdx >= 0 ? Boolean(entries[existingIdx].verified) : false,
        onlyFromAcceptance: false,
        auto: true,
        at_ms: atMs,
      };
      if (existingIdx >= 0) {
        entries[existingIdx] = nextEntry;
      } else {
        entries.push(nextEntry);
      }
      const saved = await saveEntries(entries);
      return { recorded: true, count: saved.length };
    });
  }

  if (event === 'completion.accepted') {
    const accepted = payload.accepted !== false;
    const turn = Number(payload.turn || 0);
    const filesChanged = Number(payload.files_changed || 0);
    const passedChecks = passingCheckCommands(payload.checks);
    const says = compactText(payload.says || payload.title, 200);
    if (!session) return { recorded: false };
    return withStorageLock(async () => {
      const entries = await loadEntries();
      const idx = entries.findIndex(
        (e) => e.auto && e.kind === 'turn_summary' && e.session === session && e.turn === turn,
      );
      if (!accepted) {
        if (idx < 0) {
          return { recorded: false, count: entries.length };
        }
        if (entries[idx].onlyFromAcceptance) {
          entries.splice(idx, 1);
        } else {
          entries[idx] = { ...entries[idx], verified: false };
        }
        const saved = await saveEntries(entries);
        return { recorded: true, accepted: false, count: saved.length };
      }
      if (!says) return { recorded: false };
      if (idx >= 0) {
        entries[idx] = {
          ...entries[idx],
          repoPath: scope.pathKey || entries[idx].repoPath || null,
          repoSlug: scope.slugKey || entries[idx].repoSlug || null,
          verified: true,
          at_ms: Math.max(entries[idx].at_ms || 0, atMs),
        };
      } else {
        const details = ['accepted'];
        if (filesChanged > 0) details.push(`${filesChanged} file${filesChanged === 1 ? '' : 's'}`);
        if (passedChecks.length > 0) details.push(`passed: ${passedChecks.slice(0, 2).join(', ')}`);
        entries.push({
          id: `turn_${session}_${turn}_${seq || randomUUID().slice(0, 6)}`,
          kind: 'turn_summary',
          text: compactText(`${says} (${details.join('; ')})`, 260),
          tags: [`turn-${turn}`, 'accepted', ...passedChecks.slice(0, 3)],
          repo: scope.key,
          repoPath: scope.pathKey,
          repoSlug: scope.slugKey,
          repoLabel: scope.label,
          session,
          turn,
          seq,
          verified: true,
          onlyFromAcceptance: filesChanged <= 0 && passedChecks.length === 0,
          auto: true,
          at_ms: atMs,
        });
      }
      const saved = await saveEntries(entries);
      return { recorded: true, accepted: true, count: saved.length };
    });
  }

  if (event === 'session.compacted') {
    if (session) {
      lastInjectedBySession.delete(session);
    }
    const status = String(payload.status || '').toLowerCase();
    const summary = compactText(payload.summary, 220);
    if (status !== 'completed' || !summary) {
      return { recorded: false };
    }
    return withStorageLock(async () => {
      const entries = await loadEntries();
      const filtered = entries.filter((e) => !(e.auto && e.kind === 'compaction' && e.session === session));
      filtered.push({
        id: `cmp_${session || 'host'}_${seq || randomUUID().slice(0, 6)}`,
        kind: 'compaction',
        text: summary,
        tags: ['compaction'],
        repo: scope.key,
        repoPath: scope.pathKey,
        repoSlug: scope.slugKey,
        repoLabel: scope.label,
        session,
        turn: null,
        seq,
        auto: true,
        at_ms: atMs,
      });
      const saved = await saveEntries(filtered);
      return { recorded: true, count: saved.length };
    });
  }

  if (event === 'session.rewound') {
    if (!session) return { pruned: 0 };
    lastInjectedBySession.delete(session);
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
  const interceptor = params?.interceptor;
  const payload = params?.payload || {};
  const session = payload.session || null;
  const scope = resolveScope(payload.projects || [], payload.folders || []);

  if (interceptor === 'session.compact.before') {
    const allEntries = await loadEntries();
    const pinned = allEntries.filter((e) => !e.auto && entryMatchesScope(e, scope)).slice(-5);
    if (pinned.length === 0) {
      return {};
    }
    return {
      preserve: pinned.map((e) => `[${e.kind}] ${e.text}`),
    };
  }

  if (interceptor !== 'session.turn.before') {
    return {};
  }

  const allEntries = await loadEntries();
  const entries = allEntries.filter((e) => entryMatchesScope(e, scope));
  if (entries.length === 0) {
    return {};
  }

  const now = Date.now();
  const promptText = String(payload.text || '');
  const pinned = entries.filter((e) => !e.auto).slice(-4);
  const recentCi = entries
    .filter((e) => e.kind === 'ci_failure' && now - Number(e.at_ms || 0) <= CI_STALE_MS)
    .slice(-2);
  // Exclude auto summaries produced by the current session so turns don't echo their own just-
  // finished work back to themselves or churn the deduplication fingerprint on every file edit.
  const contextual = matchEntries(
    entries.filter((e) => (e.kind === 'turn_summary' || e.kind === 'compaction') && (!session || e.session !== session)),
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

  const fingerprint = selected.map((e) => `${e.id}:${Boolean(e.verified)}:${e.text}`).join('\n');
  if (session && lastInjectedBySession.get(session) === fingerprint) {
    return {};
  }
  if (session) {
    lastInjectedBySession.set(session, fingerprint);
    if (lastInjectedBySession.size > 200) {
      const oldest = lastInjectedBySession.keys().next().value;
      if (oldest !== undefined) lastInjectedBySession.delete(oldest);
    }
  }

  const lines = selected.map((e) => {
    const verifiedTag = e.verified ? ' · accepted' : '';
    return `- [${e.kind}${verifiedTag}] ${e.text}`;
  });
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
      reply(
        await dispatch(
          frame.params?.method,
          frame.params?.params,
          frame.params?.session,
          frame.params?.folders || [],
          frame.params?.projects || [],
          frame.params?.all_projects || [],
          true,
        ),
      );
    } else if (frame.method === 'plugin.tool_call') {
      reply(
        await dispatch(
          frame.params?.tool,
          frame.params?.arguments,
          frame.params?.session,
          frame.params?.folders || [],
          frame.params?.projects || [],
          frame.params?.all_projects || [],
          false,
        ),
      );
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
