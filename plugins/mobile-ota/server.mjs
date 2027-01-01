import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  buildInstallPage,
  buildManifestPlist,
  formatBytes,
  inspectApk,
  inspectIpa,
  inspectPackage,
} from './inspect.mjs';
import { joinNamedTunnel, namedTunnelHint, namedTunnelSettings } from './named-tunnel.mjs';
import {
  PLATFORMS,
  computeFreshness,
  findPackageInProject,
  inspectProjectGit,
  normalizePlatform,
  platformFromFile,
  realPath,
  receiptKey,
  refreshProjectSummariesConfig,
  resolveProjectPlatformSettings,
  resolveTargetProject,
  scanProjects,
  stripWindowsVerbatimPrefix,
  suggestPaths,
} from './projects.mjs';
import { hostCall as callHost, serve, sleep } from './sdk.mjs';
import {
  SHARE_HEADER,
  attachTunnelProcess,
  checkTryCloudflareAuthoritativeDns,
  detectLanAddress,
  detectProviders,
  getCachedProviders,
  pickUnusedTailscalePort,
  probeHttpHead,
  probeShareReady,
  providerNote,
  stopTailscalePort,
} from './tunnels.mjs';

const DEFAULT_TTL_MINUTES = 30;
const MIN_TTL_MINUTES = 1;
const MAX_TTL_MINUTES = 60;
const DEFAULT_MAX_DOWNLOADS = 3;
const MIN_MAX_DOWNLOADS = 1;
const MAX_MAX_DOWNLOADS = 20;
const PROVIDERS = ['tailscale-serve', 'tailscale-funnel', 'cloudflare-tunnel', 'cloudflared', 'lan', 'loopback'];
const RESERVE_MINUTES = [5, 15, 30, MAX_TTL_MINUTES];
const RESERVE_DOWNLOADS = [1, 3, 5, 10, MAX_MAX_DOWNLOADS];
const DOWNLOAD_GRACE_MS = 5000;
const SERVE_SYNC_BUDGET_MS = 10000;
const MAX_VERIFY_MS = 12 * 60 * 1000;
// A named tunnel's hostname is known already: when it does not lead here soon, something is set up wrong.
const NAMED_TUNNEL_VERIFY_MS = 60 * 1000;
const VERIFY_FAST_INTERVAL_MS = 1500;
const VERIFY_SLOW_INTERVAL_MS = 5000;
const VERIFY_FAST_PHASE_MS = 30000;
const BUILD_POLL_WAIT_SECS = 2;
const MAX_BUILD_POLL_ERRORS = 4;
const BUILD_POLL_RETRY_MS = Math.max(0, Number(process.env.MOBILE_OTA_POLL_RETRY_MS ?? 500) || 500);
const MAX_RECENT_PACKAGES = 8;
const MAX_REMEMBERED_SHARES = 24;
const PROJECT_SCAN_CACHE_MS = 3000;

const CONFIG_KEYS = [
  'ios_build_command',
  'ios_release_build_command',
  'ipa_rel_path',
  'android_build_command',
  'android_release_build_command',
  'apk_rel_path',
];

// Settings of this computer, which no project has its own of.
const COMPUTER_CONFIG_KEYS = ['default_ttl', 'cloudflare_tunnel', 'cloudflare_hostname'];

const DEFAULT_CONFIG = {
  ios_build_command: '',
  ios_release_build_command: '',
  ipa_rel_path: '',
  android_build_command: '',
  android_release_build_command: '',
  apk_rel_path: '',
  default_ttl: '30',
  cloudflare_tunnel: '',
  cloudflare_hostname: '',
};

const shares = new Map();
const rememberedShares = new Map();
const pendingTeardowns = new Set();

let cachedConfig = { ...DEFAULT_CONFIG };
let cachedProjectConfigs = {};
let clearedProjectConfigKeys = new Set();
let storageLoadPromise = null;
const loadedStorageKeys = { receipts: false, recent: false, project: false, platform: false };
let buildReceipts = {};
let recentPackages = [];
let lastSelectedProject = '';
let lastSelectedPlatform = process.platform === 'darwin' ? 'ios' : 'android';
let lastKnownContext = { projects: [], folders: [] };
let cachedProjectSummaries = [];
let cachedProjectScanAt = 0;
let activeBuild = null;

const SLOW_HOST_CALLS = new Set(['jobs.start', 'jobs.status', 'sessions.request_approval']);

let hostCallImpl = (method, params) => callHost(method, params, SLOW_HOST_CALLS.has(method) ? 120000 : undefined);

function hostCall(method, params) {
  return hostCallImpl(method, params);
}

function setHostCall(fn) {
  hostCallImpl = fn;
}

function allowedPackageRoots() {
  const roots = [];
  try {
    const parsed = JSON.parse(process.env.ICEBOW_WORKSPACE_ROOTS || '[]');
    if (Array.isArray(parsed)) {
      for (const item of parsed) {
        if (typeof item === 'string' && item.trim()) roots.push(item.trim());
      }
    }
  } catch {
    // Ignore malformed env.
  }
  if (process.env.ICEBOW_PLUGIN_DATA_DIR) {
    roots.push(process.env.ICEBOW_PLUGIN_DATA_DIR);
  }
  return roots
    .map((r) => {
      try {
        return realPath(stripWindowsVerbatimPrefix(r));
      } catch {
        return null;
      }
    })
    .filter(Boolean);
}

function resolveWorkspacePackagePath(rawPath) {
  const input = String(rawPath || '').trim();
  if (!input) {
    throw new Error('Package path (`file`, `ipa`, or `apk`) is required.');
  }
  let resolved;
  try {
    resolved = realPath(input);
  } catch {
    throw new Error(`Package file does not exist: ${input}`);
  }
  const stat = fs.statSync(resolved);
  if (!stat.isFile()) {
    throw new Error(`Package path is not a regular file: ${resolved}`);
  }
  const platform = platformFromFile(resolved);
  if (!platform) {
    throw new Error(`File must have a .ipa or .apk extension: ${resolved}`);
  }
  const roots = allowedPackageRoots();
  const allowed = roots.some((root) => resolved === root || resolved.startsWith(root + path.sep));
  if (!allowed) {
    throw new Error(`Access denied: ${resolved} is outside the permitted workspace folders.`);
  }
  return { resolved, sizeBytes: stat.size, platform };
}

function constantTimeTokenMatch(actual, expected) {
  if (typeof actual !== 'string' || typeof expected !== 'string') return false;
  const a = Buffer.from(actual);
  const b = Buffer.from(expected);
  if (a.length !== b.length) return false;
  return crypto.timingSafeEqual(a, b);
}

function parseSingleByteRange(header, totalSize) {
  if (!header || !header.startsWith('bytes=')) return null;
  const spec = header.slice(6).split(',')[0].trim();
  const [rawStart, rawEnd] = spec.split('-');
  if (rawStart === '' && rawEnd === '') return null;
  let start;
  let end;
  if (rawStart === '') {
    const suffix = Number(rawEnd);
    if (!Number.isInteger(suffix) || suffix <= 0) return { invalid: true };
    start = Math.max(0, totalSize - suffix);
    end = totalSize - 1;
  } else {
    start = Number(rawStart);
    end = rawEnd === '' ? totalSize - 1 : Number(rawEnd);
    if (!Number.isInteger(start) || !Number.isInteger(end) || start < 0 || start >= totalSize || end < start) {
      return { invalid: true };
    }
    end = Math.min(end, totalSize - 1);
  }
  return { start, end };
}

function appendLog(entry, line) {
  const clean = String(line || '').trim();
  if (!clean) return;
  entry.logs.push(clean);
  if (entry.logs.length > 30) entry.logs.shift();
}

function serializeShare(entry) {
  const ready = entry.status === 'live' && Boolean(entry.baseUrl);
  const baseUrl = ready ? entry.baseUrl : '';
  const installUrl = baseUrl ? `${baseUrl}/t/${entry.token}/install.html` : '';
  const isIos = entry.platform === 'ios';
  const manifestUrl = isIos && baseUrl ? `${baseUrl}/t/${entry.token}/manifest.plist` : '';
  const itmsUrl = manifestUrl
    ? `itms-services://?action=download-manifest&url=${encodeURIComponent(manifestUrl)}`
    : '';
  const apkUrl = !isIos && baseUrl ? `${baseUrl}/t/${entry.token}/app.apk` : '';
  return {
    id: entry.id,
    platform: entry.platform,
    file: entry.filePath,
    ipa: isIos ? entry.filePath : undefined,
    apk: !isIos ? entry.filePath : undefined,
    appName: entry.meta.appName,
    identifier: entry.meta.identifier,
    bundleId: entry.meta.bundleId,
    packageName: !isIos ? entry.meta.packageName : undefined,
    versionName: entry.meta.versionName,
    versionCode: entry.meta.versionCode,
    shortVersion: entry.meta.shortVersion,
    buildNumber: entry.meta.buildNumber,
    abis: entry.meta.abis || [],
    signed: entry.meta.signed !== false,
    sizeBytes: entry.meta.sizeBytes,
    provider: entry.provider,
    status: entry.status,
    installUrl,
    manifestUrl,
    itmsUrl,
    apkUrl,
    downloads: entry.downloads,
    maxDownloads: entry.maxDownloads,
    createdAt: entry.createdAt,
    expiresAt: entry.expiresAt,
    session: entry.session || null,
    logs: entry.logs.slice(-10),
  };
}

function normalizeConfig(raw) {
  const src = raw && typeof raw === 'object' ? raw : {};
  const out = { ...DEFAULT_CONFIG };
  for (const key of [...CONFIG_KEYS, ...COMPUTER_CONFIG_KEYS]) {
    const val = typeof src[key] === 'string' ? src[key].trim() : '';
    if (val) out[key] = val;
  }
  return out;
}

function normalizeProjectConfigs(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
  const out = {};
  const canonical = [];
  for (const [projectPath, entry] of Object.entries(raw)) {
    if (!projectPath || !entry || typeof entry !== 'object' || Array.isArray(entry)) continue;
    const cleaned = {};
    for (const key of CONFIG_KEYS) {
      if (typeof entry[key] === 'string' && entry[key].trim()) {
        cleaned[key] = entry[key].trim();
      }
    }
    if (Object.keys(cleaned).length === 0) continue;
    const normalizedKey = canonicalProjectKey(projectPath);
    if (!normalizedKey) continue;
    if (normalizedKey === projectPath) canonical.push([normalizedKey, cleaned]);
    else out[normalizedKey] = cleaned;
  }
  for (const [key, cleaned] of canonical) out[key] = cleaned;
  return out;
}

function setCachedConfig(raw) {
  cachedConfig = normalizeConfig(raw);
  if (cachedProjectSummaries.length > 0) {
    cachedProjectSummaries = refreshProjectSummariesConfig(cachedProjectSummaries, {
      config: cachedConfig,
      projectConfigs: cachedProjectConfigs,
      buildReceipts,
      inspectPackage,
    });
  } else {
    cachedProjectScanAt = 0;
  }
}

function setCachedProjectConfigs(raw) {
  const next = normalizeProjectConfigs(raw);
  for (const prevKey of Object.keys(cachedProjectConfigs)) {
    if (!(prevKey in next)) clearedProjectConfigKeys.add(prevKey);
  }
  for (const activeKey of Object.keys(next)) {
    clearedProjectConfigKeys.delete(activeKey);
  }
  cachedProjectConfigs = next;
  if (cachedProjectSummaries.length > 0) {
    cachedProjectSummaries = refreshProjectSummariesConfig(cachedProjectSummaries, {
      config: cachedConfig,
      projectConfigs: cachedProjectConfigs,
      buildReceipts,
      inspectPackage,
    });
  } else {
    cachedProjectScanAt = 0;
  }
}

function defaultTtlMinutes() {
  const n = Number(cachedConfig.default_ttl);
  if (!Number.isFinite(n)) return DEFAULT_TTL_MINUTES;
  return Math.min(MAX_TTL_MINUTES, Math.max(MIN_TTL_MINUTES, Math.round(n)));
}

function allStorageKeysLoaded() {
  return (
    loadedStorageKeys.receipts &&
    loadedStorageKeys.recent &&
    loadedStorageKeys.project &&
    loadedStorageKeys.platform
  );
}

async function readStorageKey(storageKey, loadedFlag, apply) {
  if (loadedStorageKeys[loadedFlag]) return;
  try {
    const res = await hostCall('storage.get', { key: storageKey });
    apply(res && typeof res === 'object' && 'value' in res ? res.value : res);
    loadedStorageKeys[loadedFlag] = true;
  } catch (err) {
    process.stderr.write(`mobile-ota: failed to load ${storageKey}: ${err?.message || err}\n`);
  }
}

async function writeStorageKey(storageKey, value) {
  try {
    await hostCall('storage.set', { key: storageKey, value });
  } catch (err) {
    process.stderr.write(`mobile-ota: failed to save ${storageKey}: ${err?.message || err}\n`);
  }
}

async function loadStorageKeys() {
  await Promise.all([
    readStorageKey('build_receipts', 'receipts', (raw) => {
      if (raw && typeof raw === 'object' && !Array.isArray(raw)) buildReceipts = raw;
    }),
    readStorageKey('recent_packages', 'recent', (raw) => {
      if (Array.isArray(raw)) recentPackages = raw.slice(0, MAX_RECENT_PACKAGES);
    }),
    readStorageKey('last_project', 'project', (raw) => {
      if (typeof raw === 'string' && raw.trim()) lastSelectedProject = raw.trim();
    }),
    readStorageKey('last_platform', 'platform', (raw) => {
      if (raw === 'ios' || raw === 'android') lastSelectedPlatform = raw;
    }),
  ]);
}

function ensureStorageLoaded() {
  if (allStorageKeysLoaded()) return Promise.resolve();
  if (!storageLoadPromise) {
    storageLoadPromise = loadStorageKeys().finally(() => {
      if (!allStorageKeysLoaded()) storageLoadPromise = null;
    });
  }
  return storageLoadPromise;
}

function canonicalProjectKey(rawProject) {
  const trimmed = stripWindowsVerbatimPrefix(rawProject);
  if (!trimmed) return '';
  try {
    return realPath(trimmed);
  } catch {
    return trimmed;
  }
}

async function saveSelectedProject(rawProject) {
  const next = canonicalProjectKey(rawProject);
  if (!next || next === lastSelectedProject) return lastSelectedProject;
  lastSelectedProject = next;
  await writeStorageKey('last_project', lastSelectedProject);
  return lastSelectedProject;
}

async function saveSelectedPlatform(rawPlatform) {
  const next = normalizePlatform(rawPlatform, lastSelectedPlatform);
  if (next === lastSelectedPlatform) return lastSelectedPlatform;
  lastSelectedPlatform = next;
  await writeStorageKey('last_platform', lastSelectedPlatform);
  return lastSelectedPlatform;
}

async function saveBuildReceipts() {
  if (!loadedStorageKeys.receipts) return;
  await writeStorageKey('build_receipts', buildReceipts);
}

async function recordRecentPackage(entry) {
  const item = {
    platform: entry.platform,
    file: entry.filePath,
    appName: entry.meta.appName,
    identifier: entry.meta.identifier,
    versionName: entry.meta.versionName,
    versionCode: entry.meta.versionCode,
    sizeBytes: entry.meta.sizeBytes,
    lastServedAt: Date.now(),
    lastProvider: entry.provider,
    lastTtl: entry.ttlMinutes,
  };
  recentPackages = [item, ...recentPackages.filter((x) => x && x.file !== item.file)].slice(0, MAX_RECENT_PACKAGES);
  if (!loadedStorageKeys.recent) return;
  await writeStorageKey('recent_packages', recentPackages);
}

function rememberShareForReserve(entry) {
  const versionLabel =
    entry.meta.versionCode && entry.meta.versionCode !== entry.meta.versionName
      ? `${entry.meta.versionName} (${entry.meta.versionCode})`
      : entry.meta.versionName;
  rememberedShares.set(entry.id, {
    platform: entry.platform,
    file: entry.filePath,
    provider: entry.provider,
    appName: entry.meta.appName,
    versionLabel,
    maxDownloads: entry.maxDownloads,
  });
  while (rememberedShares.size > MAX_REMEMBERED_SHARES) {
    const oldest = rememberedShares.keys().next().value;
    if (!oldest) break;
    rememberedShares.delete(oldest);
  }
}

async function syncDockBadge() {
  try {
    if (activeBuild && (activeBuild.status === 'building' || activeBuild.status === 'serving')) {
      await hostCall('dock.set_badge', { id: 'ota', dot: true, tone: 'live' });
    } else if (shares.size > 0) {
      await hostCall('dock.set_badge', { id: 'ota', count: shares.size, tone: 'live' });
    } else if (activeBuild && activeBuild.status === 'failed') {
      await hostCall('dock.set_badge', { id: 'ota', dot: true, tone: 'attention' });
    } else {
      await hostCall('dock.set_badge', { id: 'ota', clear: true });
    }
  } catch {
    // Dock badge is best-effort.
  }
}

async function discoverProjects(ctxProjects = [], ctxFolders = [], { force = false } = {}) {
  const now = Date.now();
  if (!force && cachedProjectSummaries.length > 0 && now - cachedProjectScanAt < PROJECT_SCAN_CACHE_MS) {
    return cachedProjectSummaries;
  }
  cachedProjectSummaries = await scanProjects({
    ctxProjects,
    ctxFolders,
    allowedRoots: allowedPackageRoots(),
    pluginDataDir: process.env.ICEBOW_PLUGIN_DATA_DIR || '',
    config: cachedConfig,
    projectConfigs: cachedProjectConfigs,
    buildReceipts,
    inspectPackage,
  });
  cachedProjectScanAt = Date.now();
  return cachedProjectSummaries;
}

function serializeBuild(build) {
  if (!build) return null;
  return {
    jobId: build.jobId,
    platform: build.platform,
    projectDir: build.projectDir,
    projectName: build.projectName,
    mode: build.mode,
    command: build.command,
    status: build.status,
    startedAt: build.startedAt,
    finishedAt: build.finishedAt,
    exitCode: build.exitCode,
    error: build.error,
    tail: build.tail,
    filePath: build.filePath,
    unchanged: Boolean(build.unchanged),
    shareId: build.shareId || null,
  };
}

function namedTunnelReady(providers) {
  const settings = namedTunnelSettings(cachedConfig);
  return Boolean(providers.cloudflared && settings && !settings.problem);
}

function serializeState() {
  const existingRecent = recentPackages.filter((item) => {
    if (!item || !item.file) return false;
    try {
      return fs.statSync(item.file).isFile();
    } catch {
      return false;
    }
  });
  const prov = getCachedProviders();
  return {
    hostPlatform: process.platform,
    providers: {
      tailscale: prov.tailscale,
      cloudflareTunnel: namedTunnelReady(prov),
      cloudflared: prov.cloudflared,
      lan: prov.lan,
    },
    projects: cachedProjectSummaries,
    selectedProject: lastSelectedProject,
    selectedPlatform: lastSelectedPlatform,
    activeBuild: serializeBuild(activeBuild),
    shares: Array.from(shares.values()).map(serializeShare),
    recent: existingRecent,
    config: { ...cachedConfig },
    projectConfigs: {
      ...Object.fromEntries(Array.from(clearedProjectConfigKeys, (k) => [k, null])),
      ...cachedProjectConfigs,
    },
  };
}

async function pushCanvasState() {
  try {
    const state = serializeState();
    await hostCall('canvas.update', { id: 'installer', state });
    clearedProjectConfigKeys.clear();
  } catch {
    // Host canvas may be closed; next open seeds fresh state.
  }
}

function stopShare(id, reason = 'stopped') {
  const entry = shares.get(id);
  if (!entry) return false;
  shares.delete(id);
  entry.status = reason;
  entry.verifyAborted = true;
  if (entry.cancelVerifyWait) {
    const cancel = entry.cancelVerifyWait;
    entry.cancelVerifyWait = null;
    cancel();
  }
  if (entry.expiryTimer) clearTimeout(entry.expiryTimer);
  if (entry.graceTimer) clearTimeout(entry.graceTimer);
  if (entry.rlOut) entry.rlOut.close();
  if (entry.rlErr) entry.rlErr.close();
  if (entry.child && !entry.child.killed) entry.child.kill('SIGTERM');
  if (entry.leaveTunnel) entry.leaveTunnel();
  if (entry.tailscaleHttpsPort && (entry.provider === 'tailscale-serve' || entry.provider === 'tailscale-funnel')) {
    const subcmd = entry.provider === 'tailscale-funnel' ? 'funnel' : 'serve';
    const teardown = stopTailscalePort(subcmd, entry.tailscaleHttpsPort)
      .catch(() => {})
      .finally(() => pendingTeardowns.delete(teardown));
    pendingTeardowns.add(teardown);
  }
  if (entry.server) {
    try {
      entry.server.close();
    } catch {
      // Ignore already-closed server.
    }
  }
  return true;
}

function stopAllShares(filterFn = () => true) {
  const stopped = [];
  for (const [id, entry] of Array.from(shares.entries())) {
    if (filterFn(entry)) {
      stopShare(id);
      stopped.push(id);
    }
  }
  return stopped;
}

// Answers for the shares `findShare` gives for a token.
function createShareServer(findShare) {
  return http.createServer((req, res) => {
    const commonHeaders = {
      'Cache-Control': 'no-store',
      'X-Robots-Tag': 'noindex, nofollow',
      'X-Content-Type-Options': 'nosniff',
    };
    try {
      if (req.method !== 'GET' && req.method !== 'HEAD') {
        res.writeHead(405, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('Method Not Allowed\n');
        return;
      }

      let rawUrl;
      try {
        rawUrl = new URL(req.url || '/', 'http://127.0.0.1');
      } catch {
        res.writeHead(400, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('Bad Request\n');
        return;
      }
      const parts = rawUrl.pathname.split('/').filter(Boolean);
      const entry = parts[0] === 't' ? findShare(parts[1]) : null;
      if (!entry) {
        res.writeHead(404, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('Not Found\n');
        return;
      }

      const resource = parts.slice(2).join('/') || 'install.html';
      const effectiveBase = entry.baseUrl || `http://127.0.0.1:${entry.localPort}`;
      const isIos = entry.platform === 'ios';
      const manifestUrl = `${effectiveBase}/t/${entry.token}/manifest.plist`;
      const ipaUrl = `${effectiveBase}/t/${entry.token}/app.ipa`;
      const apkUrl = `${effectiveBase}/t/${entry.token}/app.apk`;

      if (resource === 'install.html') {
        const html = buildInstallPage(entry.meta, { manifestUrl, apkUrl }, entry);
        const body = Buffer.from(html, 'utf8');
        res.writeHead(200, {
          ...commonHeaders,
          [SHARE_HEADER]: entry.id,
          'Content-Type': 'text/html; charset=utf-8',
          'Content-Length': body.length,
        });
        if (req.method === 'HEAD') res.end();
        else res.end(body);
        return;
      }

      if (isIos && resource === 'manifest.plist') {
        const xml = buildManifestPlist(entry.meta, ipaUrl);
        const body = Buffer.from(xml, 'utf8');
        res.writeHead(200, {
          ...commonHeaders,
          'Content-Type': 'application/xml; charset=utf-8',
          'Content-Length': body.length,
        });
        if (req.method === 'HEAD') res.end();
        else res.end(body);
        return;
      }

      const expectedPkgResource = isIos ? 'app.ipa' : 'app.apk';
      if (resource === expectedPkgResource) {
        let stat;
        try {
          stat = fs.statSync(entry.filePath);
        } catch {
          stat = null;
        }
        if (!stat || !stat.isFile()) {
          res.writeHead(404, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
          res.end('Package no longer available\n');
          return;
        }
        const total = stat.size;
        if (!Number.isFinite(total) || total <= 0) {
          res.writeHead(503, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
          res.end('Package is currently empty or rebuilding\n');
          return;
        }
        const range = parseSingleByteRange(req.headers.range, total);
        if (range && range.invalid) {
          res.writeHead(416, { ...commonHeaders, 'Content-Range': `bytes */${total}` });
          res.end();
          return;
        }

        const start = range ? range.start : 0;
        const end = range ? range.end : total - 1;
        const chunkLength = end - start + 1;
        const statusCode = range ? 206 : 200;
        const ext = isIos ? '.ipa' : '.apk';
        const asciiBase = entry.meta.appName.replace(/[^a-zA-Z0-9._-]/g, '_').replace(/^_+|_+$/g, '') || 'app';
        const utf8Name = encodeURIComponent(`${entry.meta.appName || 'app'}${ext}`);
        const headers = {
          ...commonHeaders,
          'Content-Type': isIos ? 'application/octet-stream' : 'application/vnd.android.package-archive',
          'Accept-Ranges': 'bytes',
          'Content-Length': chunkLength,
          'Content-Disposition': `attachment; filename="${asciiBase}${ext}"; filename*=UTF-8''${utf8Name}`,
        };
        if (range) headers['Content-Range'] = `bytes ${start}-${end}/${total}`;

        res.writeHead(statusCode, headers);
        if (req.method === 'HEAD') {
          res.end();
          return;
        }

        const isFinalChunk = total > 0 && end === total - 1 && (!range || chunkLength > 1 || total === 1);
        entry.activeDownloads = (entry.activeDownloads || 0) + 1;
        let decremented = false;
        const releaseActive = () => {
          if (decremented) return;
          decremented = true;
          entry.activeDownloads = Math.max(0, (entry.activeDownloads || 1) - 1);
        };

        const stream = fs.createReadStream(entry.filePath, { start, end });
        res.on('close', () => {
          releaseActive();
          if (!stream.destroyed) stream.destroy();
        });
        stream.on('error', () => {
          releaseActive();
          if (!res.headersSent) {
            res.writeHead(500);
            res.end();
          } else {
            res.destroy();
          }
        });
        stream.on('end', () => {
          releaseActive();
          if (isFinalChunk && !res.destroyed && shares.get(entry.id) === entry) {
            entry.downloads += 1;
            appendLog(entry, `Served ${ext} (${entry.downloads}/${entry.maxDownloads})`);
            pushCanvasState();
            if (entry.downloads >= entry.maxDownloads && !entry.graceTimer) {
              appendLog(entry, 'Download limit reached; closing link shortly.');
              const scheduleClose = () => {
                entry.graceTimer = setTimeout(async () => {
                  if (shares.get(entry.id) !== entry) return;
                  if ((entry.activeDownloads || 0) > 0 && Date.now() < entry.expiresAt) {
                    scheduleClose();
                    return;
                  }
                  if (stopShare(entry.id, 'completed')) {
                    await pushCanvasState();
                    await syncDockBadge();
                  }
                }, DOWNLOAD_GRACE_MS);
              };
              scheduleClose();
            }
          }
        });
        stream.pipe(res);
        return;
      }

      res.writeHead(404, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
      res.end('Not Found\n');
    } catch (err) {
      process.stderr.write(`mobile-ota HTTP handler error: ${err?.message || err}\n`);
      if (!res.headersSent) {
        res.writeHead(500, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('Request failed\n');
      } else if (!res.writableEnded) {
        res.destroy();
      }
    }
  });
}

function startLocalHttpServer(entry, bindHost = '127.0.0.1') {
  return new Promise((resolve, reject) => {
    const server = createShareServer((token) => (constantTimeTokenMatch(token, entry.token) ? entry : null));

    server.on('error', reject);
    server.listen(0, bindHost, () => {
      const addr = server.address();
      entry.server = server;
      entry.localPort = typeof addr === 'object' && addr ? addr.port : 0;
      resolve(entry.localPort);
    });
  });
}

function selectField(id, label, choices, value, say) {
  const options = [...new Set([...choices, value])]
    .sort((a, b) => a - b)
    .map((n) => ({ value: String(n), label: say(n) }));
  return { type: 'select_field', id, label, options, value: String(value) };
}

// What a card for an ended link asks before serving the same package again. The action has to be
// the card's primary one, so that it is the one the fields are sent with.
function reserveForm(shareId) {
  const downloads = rememberedShares.get(shareId)?.maxDownloads || DEFAULT_MAX_DOWNLOADS;
  return {
    blocks: [
      selectField('minutes', 'Open for', RESERVE_MINUTES, MAX_TTL_MINUTES, (n) => `${n} minutes`),
      selectField('downloads', 'Download limit', RESERVE_DOWNLOADS, downloads, (n) =>
        n === 1 ? '1 download' : `${n} downloads`,
      ),
    ],
    action: { id: `reserve:${shareId}`, label: 'Re-serve', primary: true },
  };
}

function armExpiryTimer(entry, ttlMs) {
  if (entry.expiryTimer) clearTimeout(entry.expiryTimer);
  entry.expiresAt = Date.now() + ttlMs;
  entry.expiryTimer = setTimeout(async () => {
    if (stopShare(entry.id, 'expired')) {
      await pushCanvasState();
      await syncDockBadge();
      await postEndedCard(entry, { title: 'Expired', said: 'The temporary install link expired.', tone: 'neutral' });
    }
  }, ttlMs);
}

function waitCancelable(entry, ms) {
  return new Promise((resolve) => {
    if (entry.verifyAborted || shares.get(entry.id) !== entry) {
      resolve(false);
      return;
    }
    const timer = setTimeout(() => {
      entry.cancelVerifyWait = null;
      resolve(!entry.verifyAborted && shares.get(entry.id) === entry);
    }, ms);
    entry.cancelVerifyWait = () => {
      clearTimeout(timer);
      resolve(false);
    };
  });
}

// Turns the card of a link that worked into one that says it has ended and offers a fresh one.
async function postEndedCard(entry, { title, said, reason = '', tone }) {
  if (!entry.postCard || !entry.session) return;
  const reserve = reserveForm(entry.id);
  try {
    await hostCall('sessions.post_card', {
      session: entry.session,
      card_id: `mobile-ota-${entry.id}`,
      title: `${PLATFORMS[entry.platform].label} OTA Link ${title} (${entry.meta.appName})`,
      subtitle: entry.id,
      body: `${said}${reason ? `\n\n- **Reason:** ${reason}\n\n` : ' '}**Re-serve** makes a fresh one right away, without rebuilding.`,
      tone,
      blocks: reserve.blocks,
      actions: [
        reserve.action,
        { id: 'open_installer', label: 'Open Installer', primary: false, open_canvas: 'installer' },
      ],
    });
  } catch {
    // Ignore card update failure.
  }
}

// Says in its session why a link ended by itself, before it was ready or after.
async function postLostCard(entry, wasPending, reason) {
  if (wasPending) {
    await postVerificationFailureCard(entry, reason);
  } else {
    await postEndedCard(entry, { title: 'Stopped', said: 'The install link stopped working.', reason, tone: 'warning' });
  }
}

async function postVerificationFailureCard(entry, reason) {
  if (!entry.postCard || !entry.session) return;
  const platLabel = PLATFORMS[entry.platform].label;
  try {
    await hostCall('sessions.post_card', {
      session: entry.session,
      card_id: `mobile-ota-${entry.id}`,
      title: `${platLabel} OTA Link Unavailable (${entry.meta.appName})`,
      subtitle: `${entry.provider} · ${entry.id}`,
      body: `The temporary install link could not be verified as reachable and was stopped.\n\n- **Reason:** ${reason}`,
      tone: 'warning',
      actions: [{ id: 'open_installer', label: 'Open Installer', primary: false, open_canvas: 'installer' }],
    });
  } catch {
    // Non-fatal.
  }
}

async function postSessionArtifacts(entry) {
  if (!entry.session || !entry.baseUrl) return;
  const serialized = serializeShare(entry);
  const isAndroid = entry.platform === 'android';
  const platLabel = PLATFORMS[entry.platform].label;
  const versionLabel =
    entry.meta.versionCode && entry.meta.versionCode !== entry.meta.versionName
      ? `${entry.meta.versionName} (${entry.meta.versionCode})`
      : entry.meta.versionName;
  const minsLeft = Math.max(1, Math.round((entry.expiresAt - Date.now()) / 60000));
  const linkLine = isAndroid
    ? `[Open Android Install Page](${serialized.installUrl}) · [Direct APK Download](${serialized.apkUrl})`
    : `[Open Install Page in Safari](${serialized.installUrl})`;
  // The links and their limits stay in `body`, which every app draws.
  const body = `${linkLine}\n\nExpires in ~${minsLeft}m · max ${entry.maxDownloads} downloads`;
  const abis = isAndroid && Array.isArray(entry.meta.abis) ? entry.meta.abis.join(', ') : '';
  const facts = [
    { title: isAndroid ? 'Package' : 'Bundle ID', subtitle: entry.meta.identifier },
    ...(abis ? [{ title: 'ABIs', subtitle: abis }] : []),
    // List text is drawn as written, so the note's code marks come off.
    { title: 'Transport', subtitle: providerNote(entry.provider, entry.platform).replaceAll('`', '') },
  ];

  try {
    await hostCall('sessions.post_card', {
      session: entry.session,
      card_id: `mobile-ota-${entry.id}`,
      title: `Install ${entry.meta.appName} ${versionLabel} (${platLabel})`,
      subtitle: `${entry.provider} · ${formatBytes(entry.meta.sizeBytes)}`,
      body,
      tone: 'info',
      blocks: [{ type: 'list', items: facts }],
      actions: [
        { id: 'open_installer', label: 'Open Installer & QR', primary: true, open_canvas: 'installer' },
        { id: `stop:${entry.id}`, label: 'Stop Link', primary: false },
      ],
    });
  } catch {
    // Non-fatal.
  }

  try {
    const traySafeUrl = /^https:\/\/|^http:\/\/(?:127\.0\.0\.1|localhost)[:/]/i.test(serialized.installUrl)
      ? serialized.installUrl
      : '';
    await hostCall('sessions.link_item', {
      session: entry.session,
      id: `${entry.platform}-${entry.id}`,
      kind_label: `${platLabel} OTA`,
      title: `Install ${entry.meta.appName} ${versionLabel}`,
      url: traySafeUrl,
      canvas: 'installer',
    });
  } catch {
    // Non-fatal.
  }
}

async function activateShare(entry) {
  if (shares.get(entry.id) !== entry || entry.status === 'live') return false;
  entry.status = 'live';
  armExpiryTimer(entry, entry.ttlMinutes * 60 * 1000);
  appendLog(entry, `Verified link ready: ${entry.baseUrl}/t/${entry.token}/install.html`);
  rememberShareForReserve(entry);
  await recordRecentPackage(entry);
  await pushCanvasState();
  await syncDockBadge();
  if (entry.postCard && entry.session) {
    await postSessionArtifacts(entry);
  }
  return true;
}

function startVerification(entry, options = {}) {
  if (entry.verifyPromise) return entry.verifyPromise;

  const probe = options.probe || probeShareReady;
  const maxVerifyMs = options.maxVerifyMs ?? entry.maxVerifyMs ?? MAX_VERIFY_MS;
  const fastIntervalMs = options.fastIntervalMs ?? VERIFY_FAST_INTERVAL_MS;
  const slowIntervalMs = options.slowIntervalMs ?? VERIFY_SLOW_INTERVAL_MS;
  const fastPhaseMs = options.fastPhaseMs ?? VERIFY_FAST_PHASE_MS;

  entry.verifyPromise = (async () => {
    const startedAt = Date.now();
    const deadline = startedAt + maxVerifyMs;
    let lastLoggedReason = '';

    entry.status = 'verifying';
    appendLog(entry, `Verifying ${entry.provider} link reachability before announcing...`);
    await pushCanvasState();

    while (shares.get(entry.id) === entry && !entry.verifyAborted) {
      const result = await probe(entry);
      if (shares.get(entry.id) !== entry || entry.verifyAborted) return false;
      if (result?.ready) return activateShare(entry);

      const reason = result?.reason || 'link not yet reachable';
      if (reason !== lastLoggedReason) {
        lastLoggedReason = reason;
        appendLog(entry, `Waiting for link readiness (${reason})...`);
        await pushCanvasState();
      }

      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        const msg = [`Timed out waiting for link readiness (${reason}).`, entry.verifyHint].filter(Boolean).join(' ');
        appendLog(entry, msg);
        stopShare(entry.id, 'failed');
        await pushCanvasState();
        await postVerificationFailureCard(entry, msg);
        return false;
      }

      const elapsed = Date.now() - startedAt;
      const delay = elapsed < fastPhaseMs ? fastIntervalMs : slowIntervalMs;
      const keepGoing = await waitCancelable(entry, Math.min(delay, remaining));
      if (!keepGoing) return false;
    }
    return false;
  })().catch(async (err) => {
    const msg = err instanceof Error ? err.message : String(err);
    if (shares.get(entry.id) === entry) {
      appendLog(entry, `Verification error: ${msg}`);
      stopShare(entry.id, 'failed');
      await pushCanvasState();
      await postVerificationFailureCard(entry, msg);
    }
    return false;
  });

  return entry.verifyPromise;
}

// The transport that serves a package of `platform`. Throws when it could not: a build asks first, so
// that it does not run only to end in a package that cannot be served.
function chooseProvider(provider, platform, providers) {
  const namedTunnel = namedTunnelSettings(cachedConfig);
  let chosen = String(provider || 'auto').trim();
  if (chosen === 'auto') {
    if (providers.tailscale) chosen = 'tailscale-serve';
    else if (providers.cloudflared && namedTunnel) chosen = 'cloudflare-tunnel';
    else if (providers.cloudflared) chosen = 'cloudflared';
    else if (platform === 'android' && providers.lan) chosen = 'lan';
    else {
      throw new Error(
        platform === 'android'
          ? 'No OTA transport provider is ready. Start Tailscale (`tailscale serve`/`funnel`), install `cloudflared`, or connect to a LAN network.'
          : 'No HTTPS tunnel provider is ready for iOS OTA. Start Tailscale (`tailscale serve`/`funnel`) or install `cloudflared`.',
      );
    }
  }
  if (!PROVIDERS.includes(chosen)) {
    throw new Error(`Unsupported provider: ${chosen}`);
  }
  if (chosen === 'cloudflare-tunnel') {
    if (!namedTunnel) {
      throw new Error(
        'No Cloudflare tunnel is set up on this computer. Fill in its name and hostname in the plugin\'s settings, or use `cloudflared` for a Quick Tunnel.',
      );
    }
    if (namedTunnel.problem) throw new Error(namedTunnel.problem);
    if (!providers.cloudflared) throw new Error('`cloudflared` is not installed on this computer.');
  }
  if (chosen === 'lan') {
    if (platform === 'ios') {
      throw new Error(
        'iOS OTA requires trusted HTTPS (`tailscale-serve`, `tailscale-funnel`, `cloudflare-tunnel`, or `cloudflared`). Local Wi-Fi `lan` HTTP is only supported for Android .apk installs.',
      );
    }
    if (!providers.lanIp) {
      throw new Error('No local Wi-Fi / LAN IPv4 address detected on this host.');
    }
  }
  return chosen;
}

function findNamedTunnelShare(token) {
  for (const entry of shares.values()) {
    if (entry.provider === 'cloudflare-tunnel' && constantTimeTokenMatch(token, entry.token)) return entry;
  }
  return null;
}

async function startOnNamedTunnel(entry) {
  const { tunnel, hostname } = namedTunnelSettings(cachedConfig);
  entry.maxVerifyMs = NAMED_TUNNEL_VERIFY_MS;
  entry.verifyHint = namedTunnelHint({ tunnel, hostname });
  const { ready, leave } = joinNamedTunnel(tunnel, {
    createServer: () => createShareServer(findNamedTunnelShare),
    onLog: (line) => appendLog(entry, line),
    onLost: async (why) => {
      const wasPending = entry.status === 'verifying';
      if (!stopShare(entry.id, 'failed')) return;
      await pushCanvasState();
      await syncDockBadge();
      await postLostCard(entry, wasPending, why);
    },
  });
  entry.leaveTunnel = leave;
  entry.localPort = await ready;
  entry.baseUrl = `https://${hostname}`;
  return entry.localPort;
}

async function servePackage({
  file = '',
  ipa = '',
  apk = '',
  provider = 'auto',
  ttl_minutes = defaultTtlMinutes(),
  max_downloads = DEFAULT_MAX_DOWNLOADS,
  post_card = true,
  session = null,
}) {
  await ensureStorageLoaded();
  const providers = await detectProviders();
  const targetPath = file || ipa || apk;
  const { resolved, sizeBytes, platform } = resolveWorkspacePackagePath(targetPath);
  const meta = inspectPackage(resolved, sizeBytes);
  const platLabel = PLATFORMS[platform].label;

  const ttlMinutes = Math.min(
    MAX_TTL_MINUTES,
    Math.max(MIN_TTL_MINUTES, Math.round(Number(ttl_minutes) || defaultTtlMinutes())),
  );
  const maxDownloads = Math.min(
    MAX_MAX_DOWNLOADS,
    Math.max(MIN_MAX_DOWNLOADS, Math.round(Number(max_downloads) || DEFAULT_MAX_DOWNLOADS)),
  );

  const chosen = chooseProvider(provider, platform, providers);

  const serveStartedAt = Date.now();
  const id = crypto.randomBytes(4).toString('hex');
  const token = crypto.randomBytes(24).toString('base64url');
  const entry = {
    id,
    token,
    platform,
    filePath: resolved,
    meta,
    provider: chosen,
    status: 'starting',
    baseUrl: '',
    localPort: 0,
    tailscaleHttpsPort: null,
    downloads: 0,
    maxDownloads,
    ttlMinutes,
    postCard: post_card !== false,
    createdAt: serveStartedAt,
    expiresAt: serveStartedAt + ttlMinutes * 60 * 1000,
    session,
    logs: [],
    server: null,
    child: null,
    rlOut: null,
    rlErr: null,
    expiryTimer: null,
    graceTimer: null,
    verifyPromise: null,
    verifyAborted: false,
    cancelVerifyWait: null,
    maxVerifyMs: null,
    verifyHint: '',
    leaveTunnel: null,
  };

  shares.set(id, entry);
  try {
    const bindHost = chosen === 'lan' ? '0.0.0.0' : '127.0.0.1';
    const localPort =
      chosen === 'cloudflare-tunnel'
        ? await startOnNamedTunnel(entry)
        : await startLocalHttpServer(entry, bindHost);
    if (shares.get(id) !== entry) {
      entry.server?.close();
      throw new Error(`${platLabel} OTA share ${id} was stopped while it was starting.`);
    }
    armExpiryTimer(entry, MAX_VERIFY_MS + 60 * 1000);

    const tunnelHooks = {
      shares,
      appendLog,
      pushCanvasState,
      stopShare,
      startVerification,
      postLostCard,
    };

    if (chosen === 'loopback') {
      entry.baseUrl = `http://127.0.0.1:${localPort}`;
      entry.status = 'live';
      armExpiryTimer(entry, ttlMinutes * 60 * 1000);
      appendLog(entry, `Serving ${path.basename(resolved)} on ${entry.baseUrl}`);
      rememberShareForReserve(entry);
      await recordRecentPackage(entry);
      await pushCanvasState();
      await syncDockBadge();
      if (entry.postCard && entry.session) {
        await postSessionArtifacts(entry);
      }
    } else if (chosen === 'lan') {
      entry.baseUrl = `http://${providers.lanIp}:${localPort}`;
      entry.status = 'live';
      armExpiryTimer(entry, ttlMinutes * 60 * 1000);
      appendLog(entry, `Serving ${path.basename(resolved)} on local Wi-Fi ${entry.baseUrl}`);
      rememberShareForReserve(entry);
      await recordRecentPackage(entry);
      await pushCanvasState();
      await syncDockBadge();
      if (entry.postCard && entry.session) {
        await postSessionArtifacts(entry);
      }
    } else if (chosen === 'cloudflare-tunnel') {
      entry.status = 'verifying';
    } else if (chosen === 'cloudflared') {
      await attachTunnelProcess(
        entry,
        {
          command: 'cloudflared',
          args: ['tunnel', '--url', `http://127.0.0.1:${localPort}`, '--no-autoupdate'],
          urlRegex: /https:\/\/[a-z0-9-]+\.trycloudflare\.com/i,
          timeoutMs: 7000,
          fallbackUrl: '',
          onExitLabel: 'cloudflared',
        },
        tunnelHooks,
      );
    } else {
      const subcmd = chosen === 'tailscale-funnel' ? 'funnel' : 'serve';
      const httpsPort = await pickUnusedTailscalePort(shares);
      entry.tailscaleHttpsPort = httpsPort;
      const fallbackUrl = providers.tailscaleDnsName
        ? `https://${providers.tailscaleDnsName}${httpsPort === 443 ? '' : `:${httpsPort}`}`
        : '';
      await attachTunnelProcess(
        entry,
        {
          command: 'tailscale',
          args: [subcmd, `--https=${httpsPort}`, `http://127.0.0.1:${localPort}`],
          urlRegex: /https:\/\/[a-z0-9.-]+\.ts\.net(?::\d+)?/i,
          timeoutMs: 6000,
          fallbackUrl,
          onExitLabel: `tailscale ${subcmd}`,
        },
        tunnelHooks,
      );
    }

    if (entry.baseUrl && entry.status !== 'live') {
      const verifyPromise = startVerification(entry);
      const remainingSyncMs = Math.max(1000, serveStartedAt + SERVE_SYNC_BUDGET_MS - Date.now());
      let budgetTimer;
      await Promise.race([
        verifyPromise,
        new Promise((resolve) => {
          budgetTimer = setTimeout(resolve, remainingSyncMs);
        }),
      ]);
      clearTimeout(budgetTimer);

      if (shares.get(id) !== entry) {
        const recent = entry.logs.slice(-2).join(' | ');
        throw new Error(recent || `${platLabel} OTA share ${id} stopped before becoming reachable.`);
      }
    }
  } catch (err) {
    stopShare(id);
    await pushCanvasState();
    throw err;
  }

  const out = serializeShare(entry);
  await syncDockBadge();
  return {
    ...out,
    text: out.installUrl
      ? `${platLabel} OTA link live for ${out.appName} ${out.versionName} (${out.identifier}): ${out.installUrl} (via ${out.provider}; expires in ${ttlMinutes}m or after ${out.maxDownloads} downloads).`
      : out.status === 'verifying'
        ? `${platLabel} OTA tunnel started for ${out.appName} ${out.versionName} (${out.identifier}) via ${out.provider} (share ${out.id}), verifying DNS and HTTPS reachability before announcing the link. The install card and canvas will update automatically once ready (use list to check status).`
        : `${platLabel} OTA server starting for ${out.appName} via ${out.provider} (share ${out.id}); verifying reachability before announcing the link.`,
  };
}

async function postBuildProgressCard(build, { title, body, tone = 'info', actions = [] }) {
  const session = build?.serveOptions?.session;
  if (!session || build?.serveOptions?.post_card === false) return;
  const platLabel = PLATFORMS[build.platform].label;
  try {
    await hostCall('sessions.post_card', {
      session,
      card_id: `mobile-ota-build-${build.jobId}`,
      title,
      subtitle: `${build.projectName} · ${platLabel} ${build.mode}`,
      body,
      tone,
      actions,
    });
  } catch {
    // Non-fatal.
  }
}

async function pollActiveBuild(build) {
  let lastTail = '';
  let consecutivePollErrors = 0;
  const spec = PLATFORMS[build.platform];
  try {
    while (activeBuild === build && build.status === 'building') {
      let st;
      try {
        st = await hostCall('jobs.status', {
          job_id: build.jobId,
          wait_secs: BUILD_POLL_WAIT_SECS,
        });
        consecutivePollErrors = 0;
      } catch (pollErr) {
        if (activeBuild !== build || build.status !== 'building') return;
        consecutivePollErrors += 1;
        if (consecutivePollErrors < MAX_BUILD_POLL_ERRORS) {
          await sleep(BUILD_POLL_RETRY_MS * consecutivePollErrors);
          continue;
        }
        await hostCall('jobs.stop', { job_id: build.jobId }).catch(() => {});
        throw pollErr;
      }
      if (activeBuild !== build) return;

      const tail = typeof st?.tail === 'string' ? st.tail : '';
      if (tail !== lastTail) {
        lastTail = tail;
        build.tail = tail;
        await pushCanvasState();
      }

      if (st?.state === 'running') continue;

      build.exitCode = typeof st?.exit_code === 'number' ? st.exit_code : null;
      if (st?.state === 'done' && (build.exitCode === null || build.exitCode === 0)) {
        const found = findPackageInProject(build.projectDir, build.platform, {
          outputRelPath: build.outputRelPath || '',
          overridePath: build.requestedFileOverride,
          mode: build.mode,
          minMtimeMs: Math.max(0, (build.startedAt || 0) - 2000),
        });
        if (!found) {
          build.status = 'failed';
          build.finishedAt = Date.now();
          const expectedHint = build.requestedFileOverride || build.outputRelPath;
          const noOutput = !String(build.tail || '').trim();
          const nonMacIos = build.platform === 'ios' && process.platform !== 'darwin';
          const where = expectedHint
            ? `at ${path.join(build.projectDir, expectedHint)}`
            : `in ${build.projectDir}`;
          if (nonMacIos) {
            build.error = noOutput
              ? `Build finished (exit 0) with no output, and no ${spec.ext} was found ${where}. Native iOS builds require macOS; switch to Android, build on a Mac host, or serve an existing .ipa file.`
              : `Build finished (exit 0), but no ${spec.ext} was found ${where}. Native iOS builds require macOS; if using a custom remote iOS build script, set the project's ${spec.ext} output path in Build Config.`;
          } else if (noOutput) {
            build.error = expectedHint
              ? `Build finished (exit 0) with no output, and no ${spec.ext} was found ${where}. Verify the build command runs on this computer.`
              : `Build finished (exit 0) with no output, and no ${spec.ext} was found ${where}. Verify the build command runs on this computer or set the project's ${spec.ext} output path in Build Config.`;
          } else {
            build.error = expectedHint
              ? `Build finished (exit 0), but no ${spec.ext} was found ${where}.`
              : `Build finished (exit 0), but no ${spec.ext} was found ${where}. Set the project's ${spec.ext} output path in Build Config.`;
          }
          await pushCanvasState();
          await syncDockBadge();
          await postBuildProgressCard(build, {
            title: `${spec.label} Build Missing ${spec.ext.slice(1).toUpperCase()} (${build.projectName})`,
            body: build.error,
            tone: 'warning',
            actions: [{ id: 'open_installer', label: 'Open Installer', primary: true, open_canvas: 'installer' }],
          });
          return;
        }

        build.filePath = found.filePath;
        build.unchanged = Boolean(found.unchanged);
        const git = await inspectProjectGit(build.projectDir);
        let meta = null;
        try {
          meta = inspectPackage(found.filePath, found.sizeBytes);
        } catch {
          meta = null;
        }
        buildReceipts[receiptKey(build.projectDir, build.platform)] = {
          platform: build.platform,
          filePath: found.filePath,
          fileMtimeMs: found.mtimeMs,
          head: git.head,
          dirtyHash: git.dirtyHash,
          mode: build.mode,
          builtAt: Date.now(),
          appName: meta?.appName || '',
          versionName: meta?.versionName || '',
          versionCode: meta?.versionCode || '',
          identifier: meta?.identifier || '',
          sizeBytes: found.sizeBytes,
        };
        await saveBuildReceipts();

        build.status = 'serving';
        await discoverProjects(lastKnownContext.projects, lastKnownContext.folders, { force: true });
        await pushCanvasState();

        try {
          const served = await servePackage({ file: found.filePath, ...build.serveOptions });
          build.status = 'done';
          build.finishedAt = Date.now();
          build.shareId = served.id;
          await pushCanvasState();
          await syncDockBadge();
          const linkLabel = build.platform === 'android' ? 'Open Android Install Page' : 'Open Install Page in Safari';
          const builtSummary = build.unchanged
            ? `Build succeeded (${spec.ext} unchanged / already up to date)`
            : 'Build succeeded';
          await postBuildProgressCard(build, {
            title: `${spec.label} Build Ready (${meta?.appName || build.projectName})`,
            body: served.installUrl
              ? `${builtSummary} and OTA link is live.\n\n[${linkLabel}](${served.installUrl})`
              : `${builtSummary} and OTA tunnel is starting (share \`${served.id}\`).`,
            tone: 'success',
            actions: [{ id: 'open_installer', label: 'Open Installer & QR', primary: true, open_canvas: 'installer' }],
          });
        } catch (serveErr) {
          build.status = 'failed';
          build.finishedAt = Date.now();
          build.error = `Build succeeded, but OTA serve failed: ${serveErr instanceof Error ? serveErr.message : String(serveErr)}`;
          await pushCanvasState();
          await syncDockBadge();
        }
        return;
      }

      build.status = st?.state === 'stopped' ? 'stopped' : 'failed';
      build.finishedAt = Date.now();
      build.error =
        st?.error ||
        (build.status === 'stopped'
          ? 'Build was canceled.'
          : `Build failed${build.exitCode != null ? ` (exit code ${build.exitCode})` : ''}.`);
      await pushCanvasState();
      await syncDockBadge();
      await postBuildProgressCard(build, {
        title: `${spec.label} Build ${build.status === 'stopped' ? 'Canceled' : 'Failed'} (${build.projectName})`,
        body: build.error,
        tone: build.status === 'stopped' ? 'neutral' : 'warning',
        actions: [{ id: 'open_installer', label: 'Inspect Build Log', primary: true, open_canvas: 'installer' }],
      });
      return;
    }
  } catch (err) {
    if (activeBuild === build) {
      build.status = 'failed';
      build.finishedAt = Date.now();
      build.error = err instanceof Error ? err.message : String(err);
      await pushCanvasState();
      await syncDockBadge();
      await postBuildProgressCard(build, {
        title: `${spec.label} Build Failed (${build.projectName})`,
        body: build.error,
        tone: 'warning',
        actions: [{ id: 'open_installer', label: 'Inspect Build Log', primary: true, open_canvas: 'installer' }],
      });
    }
  }
}

// Set while a build is being prepared, before `activeBuild` holds it: two asked for at once would
// otherwise both start.
let preparingBuild = false;

async function buildAndServe(options = {}) {
  if (preparingBuild) {
    return {
      status: 'starting',
      built: false,
      inProgress: true,
      text: 'Another build is just starting. Ask again in a moment to see it.',
    };
  }
  preparingBuild = true;
  try {
    return await prepareBuild(options);
  } finally {
    preparingBuild = false;
  }
}

async function prepareBuild({
  platform = '',
  project = '',
  file = '',
  ipa = '',
  apk = '',
  mode = 'debug',
  force_rebuild = false,
  provider = 'auto',
  ttl_minutes = defaultTtlMinutes(),
  max_downloads = DEFAULT_MAX_DOWNLOADS,
  post_card = true,
  session = null,
  all_projects = [],
  folders = [],
} = {}) {
  await ensureStorageLoaded();
  const providers = await detectProviders();
  const normalizedMode = String(mode || 'debug').trim().toLowerCase() === 'release' ? 'release' : 'debug';

  if (activeBuild && (activeBuild.status === 'building' || activeBuild.status === 'serving')) {
    const serialized = serializeBuild(activeBuild);
    const platLabel = PLATFORMS[activeBuild.platform].label;
    return {
      status: activeBuild.status,
      built: false,
      inProgress: true,
      build: serialized,
      text: `A ${platLabel} build for ${activeBuild.projectName} (${activeBuild.mode}) is already ${activeBuild.status} (job ${activeBuild.jobId}).`,
    };
  }

  const fileOverride = file || ipa || apk;
  const inferredPlatform =
    (platform && normalizePlatform(platform)) ||
    (ipa ? 'ios' : '') ||
    (apk ? 'android' : '') ||
    platformFromFile(fileOverride) ||
    lastSelectedPlatform;
  const spec = PLATFORMS[inferredPlatform];

  const projects = await discoverProjects(
    all_projects.length ? all_projects : lastKnownContext.projects,
    folders.length ? folders : lastKnownContext.folders,
    { force: true },
  );
  const roots = allowedPackageRoots();
  const target = await resolveTargetProject(
    project,
    fileOverride,
    projects,
    cachedConfig,
    cachedProjectConfigs,
    lastSelectedProject,
    { allowedRoots: roots, buildReceipts, inspectPackage },
  );
  await saveSelectedProject(target.path);
  await saveSelectedPlatform(inferredPlatform);

  const projectSettings = resolveProjectPlatformSettings(target.path, inferredPlatform, {
    config: cachedConfig,
    projectConfigs: cachedProjectConfigs,
  });
  const found = findPackageInProject(target.path, inferredPlatform, {
    outputRelPath: projectSettings.outputRelPath,
    overridePath: fileOverride,
    mode: normalizedMode,
  });
  const git = await inspectProjectGit(target.path);
  const receipt = buildReceipts[receiptKey(target.path, inferredPlatform)] || null;
  const freshness = computeFreshness({
    filePath: found?.filePath || '',
    fileMtimeMs: found?.mtimeMs || 0,
    git,
    receipt,
    mode: normalizedMode,
    platform: inferredPlatform,
  });

  if (!force_rebuild && !freshness.needsBuild && found) {
    const served = await servePackage({
      file: found.filePath,
      provider,
      ttl_minutes,
      max_downloads,
      post_card,
      session,
    });
    return {
      ...served,
      built: false,
      skippedBuild: true,
      freshnessReason: freshness.reason,
      project: target.path,
      text: `${freshness.reason} — skipped rebuild. ${served.text}`,
    };
  }

  const commandKey = normalizedMode === 'release' ? spec.releaseKey : spec.debugKey;
  const configuredCommand =
    normalizedMode === 'release' ? projectSettings.releaseBuildCommand : projectSettings.buildCommand;
  if (!configuredCommand) {
    if (inferredPlatform === 'ios' && process.platform !== 'darwin') {
      throw new Error(
        `Native iOS builds require macOS. Switch to Android on this computer, build on a macOS host, or serve an existing .ipa file.`,
      );
    }
    throw new Error(
      `No ${spec.label} ${normalizedMode} build command configured for ${target.name}. Configure a custom build script for this project in the Mobile OTA Installer panel.`,
    );
  }
  chooseProvider(provider, inferredPlatform, providers);
  const started = await hostCall('jobs.start', {
    command_key: commandKey,
    folder: target.path,
    timeout_secs: 1800,
  });

  const build = {
    jobId: started.job_id,
    platform: inferredPlatform,
    projectDir: target.path,
    projectName: target.name,
    mode: normalizedMode,
    command: started.command || configuredCommand,
    status: 'building',
    startedAt: Date.now(),
    finishedAt: null,
    exitCode: null,
    error: null,
    tail: '',
    outputRelPath: projectSettings.outputRelPath,
    filePath:
      found?.filePath ||
      (fileOverride || projectSettings.outputRelPath
        ? path.join(target.path, fileOverride || projectSettings.outputRelPath)
        : ''),
    requestedFileOverride: fileOverride || '',
    shareId: null,
    serveOptions: {
      provider,
      ttl_minutes,
      max_downloads,
      post_card,
      session,
    },
  };
  activeBuild = build;
  await pushCanvasState();
  await syncDockBadge();
  await postBuildProgressCard(build, {
    title: `Building ${target.name} for ${spec.label} (${normalizedMode})`,
    body: `Running \`${build.command}\` natively on the host (${force_rebuild ? 'forced rebuild' : freshness.reason}). OTA will start automatically once the ${spec.ext} is ready.`,
    tone: 'info',
    actions: [
      { id: 'open_installer', label: 'Watch Build Log', primary: true, open_canvas: 'installer' },
      { id: `cancel_build:${build.jobId}`, label: 'Cancel Build', primary: false },
    ],
  });

  void pollActiveBuild(build);

  return {
    status: 'building',
    platform: inferredPlatform,
    built: true,
    skippedBuild: false,
    freshnessReason: force_rebuild ? 'Forced rebuild' : freshness.reason,
    project: target.path,
    build: serializeBuild(build),
    text: `Started native host ${spec.label} ${normalizedMode} build for ${target.name} (job ${build.jobId}; ${force_rebuild ? 'forced rebuild' : freshness.reason}). Progress is streaming in the Mobile OTA Installer canvas, and OTA will start automatically when the build finishes.`,
  };
}

async function cancelActiveBuild(jobId = '') {
  const build = activeBuild;
  if (!build) return { stopped: false, text: 'No mobile build is currently running.' };
  const targetId = String(jobId || build.jobId || '').trim();
  if (!targetId || build.jobId !== targetId) {
    return { stopped: false, text: `No active build matching job ${targetId}.` };
  }
  if (build.status !== 'building') {
    return { stopped: false, text: `Build ${targetId} is already ${build.status}.` };
  }
  try {
    await hostCall('jobs.stop', { job_id: targetId });
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    return { stopped: false, jobId: targetId, error: msg, text: `Could not cancel build ${targetId}: ${msg}` };
  }
  if (activeBuild !== build || build.status !== 'building') {
    const state = activeBuild === build ? build.status : 'dismissed';
    return { stopped: state === 'stopped', jobId: targetId, text: `Build ${targetId} is already ${state}.` };
  }
  build.status = 'stopped';
  build.finishedAt = Date.now();
  build.error = 'Build canceled by user.';
  await pushCanvasState();
  await syncDockBadge();
  return { stopped: true, jobId: targetId, text: `Canceled build ${targetId}.` };
}

async function handleAction(method, args, session, ctx = {}) {
  await ensureStorageLoaded();
  if (Array.isArray(ctx.all_projects) && ctx.all_projects.length > 0) {
    lastKnownContext.projects = ctx.all_projects;
  } else if (Array.isArray(ctx.projects) && ctx.projects.length > 0 && lastKnownContext.projects.length === 0) {
    lastKnownContext.projects = ctx.projects;
  }
  if (Array.isArray(ctx.folders) && ctx.folders.length > 0) {
    lastKnownContext.folders = ctx.folders;
  }

  if (method === 'build_and_serve') {
    return buildAndServe({
      ...(args || {}),
      session: session || null,
      all_projects: lastKnownContext.projects,
      folders: lastKnownContext.folders,
    });
  }
  if (method === 'cancel_build') return cancelActiveBuild(args?.job_id || args?.jobId || '');
  if (method === 'dismiss_build') {
    if (activeBuild && activeBuild.status !== 'building' && activeBuild.status !== 'serving') {
      activeBuild = null;
      await pushCanvasState();
      await syncDockBadge();
    }
    return { ok: true };
  }
  if (method === 'serve') {
    return servePackage({ ...(args || {}), session: session || null });
  }
  if (method === 'select_project') {
    const raw = stripWindowsVerbatimPrefix(args?.project);
    if (raw) {
      let resolved;
      try {
        resolved = realPath(raw);
      } catch {
        throw new Error(`Project folder does not exist: ${raw}`);
      }
      const stat = fs.statSync(resolved);
      if (!stat.isDirectory()) {
        throw new Error(`Project path is not a directory: ${resolved}`);
      }
      const roots = allowedPackageRoots();
      const knownInSummaries = cachedProjectSummaries.some((p) => p.path === resolved);
      if (!knownInSummaries && roots.length > 0 && !roots.some((r) => resolved === r || resolved.startsWith(r + path.sep))) {
        throw new Error(`Access denied: ${resolved} is outside the permitted workspace folders.`);
      }
    }
    const saved = await saveSelectedProject(raw);
    await pushCanvasState();
    return { ok: true, selectedProject: saved };
  }
  if (method === 'select_platform') {
    const saved = await saveSelectedPlatform(args?.platform);
    await pushCanvasState();
    return { ok: true, selectedPlatform: saved };
  }
  if (method === 'suggest_paths') {
    let dataDir = '';
    if (process.env.ICEBOW_PLUGIN_DATA_DIR) {
      try {
        dataDir = realPath(process.env.ICEBOW_PLUGIN_DATA_DIR);
      } catch {
        dataDir = '';
      }
    }
    const workspaceRoots = allowedPackageRoots().filter((r) => !dataDir || r !== dataDir);
    const kind = typeof args?.kind === 'string' ? args.kind : 'command';
    const plat = normalizePlatform(args?.platform, lastSelectedPlatform);
    const items = suggestPaths({
      projectDir: typeof args?.project === 'string' ? args.project : '',
      query: typeof args?.query === 'string' ? args.query : '',
      kind,
      platform: plat,
      allowedRoots: workspaceRoots,
      recentPackages,
      projects: kind.endsWith('_absolute') ? cachedProjectSummaries : [],
      limit: args?.limit,
    });
    return { items };
  }
  if (method === 'list' || method === 'status') {
    const forceRefresh = Boolean(args?.force);
    await Promise.all([
      detectProviders({ force: forceRefresh }),
      discoverProjects(lastKnownContext.projects, lastKnownContext.folders, {
        force: forceRefresh || cachedProjectSummaries.length === 0,
      }),
    ]);
    const state = serializeState();
    await pushCanvasState();
    await syncDockBadge();
    const parts = [];
    if (state.activeBuild) {
      const pLabel = PLATFORMS[state.activeBuild.platform]?.label || state.activeBuild.platform;
      parts.push(
        `Build (${state.activeBuild.projectName}, ${pLabel} ${state.activeBuild.mode}): ${state.activeBuild.status}`,
      );
    }
    if (state.shares.length) {
      parts.push(
        `${state.shares.length} active Mobile OTA share(s): ${state.shares.map((s) => `${s.appName} [${s.platform}] (${s.id}: ${s.installUrl || s.status})`).join(', ')}`,
      );
    } else {
      parts.push('No active Mobile OTA shares.');
    }
    return { ...state, text: parts.join(' | ') };
  }
  if (method === 'stop') {
    if (args?.id) {
      const id = String(args.id).trim();
      const removed = stopShare(id);
      await pushCanvasState();
      await syncDockBadge();
      return {
        stopped: removed ? [id] : [],
        text: removed ? `Stopped Mobile OTA share ${id}.` : `No active Mobile OTA share with id ${id}.`,
      };
    }
    const stopped = stopAllShares();
    await pushCanvasState();
    await syncDockBadge();
    return {
      stopped,
      text: stopped.length ? `Stopped Mobile OTA shares: ${stopped.join(', ')}.` : 'No active Mobile OTA shares.',
    };
  }
  throw new Error(`Unknown mobile-ota method: ${method}`);
}

async function handleCardAction(params) {
  await ensureStorageLoaded();
  const actionId = String(params?.action_id || '').trim();
  if (actionId.startsWith('stop:')) {
    const shareId = actionId.slice(5);
    const removed = stopShare(shareId);
    await pushCanvasState();
    await syncDockBadge();
    if (params?.session && params?.card_id) {
      const reserve = rememberedShares.has(shareId) ? reserveForm(shareId) : null;
      const actions = reserve ? [reserve.action] : [];
      actions.push({ id: 'open_installer', label: 'Open Installer', primary: false, open_canvas: 'installer' });
      try {
        await hostCall('sessions.post_card', {
          session: params.session,
          card_id: params.card_id,
          title: 'Mobile OTA Link Stopped',
          subtitle: shareId,
          body: removed ? 'The temporary install link has been shut down.' : 'This install link had already expired.',
          tone: 'neutral',
          blocks: reserve?.blocks,
          actions,
        });
      } catch {
        // Ignore card update failure.
      }
    }
    return { ok: true, stopped: removed };
  }
  if (actionId.startsWith('cancel_build:')) {
    return cancelActiveBuild(actionId.slice('cancel_build:'.length));
  }
  if (actionId.startsWith('reserve:')) {
    const shareId = actionId.slice('reserve:'.length);
    const remembered =
      rememberedShares.get(shareId) ||
      (recentPackages[0]
        ? {
            file: recentPackages[0].file,
            provider: recentPackages[0].lastProvider || 'auto',
            maxDownloads: DEFAULT_MAX_DOWNLOADS,
          }
        : null);
    if (!remembered?.file) {
      return {
        ok: false,
        error: 'Could not find the previous package to re-serve. Open the Installer panel to select one.',
      };
    }
    // A card posted before it had fields sends none.
    const asked = params?.payload?.fields || {};
    const served = await servePackage({
      file: remembered.file,
      provider: remembered.provider || 'auto',
      ttl_minutes: Number(asked.minutes) || MAX_TTL_MINUTES,
      max_downloads: Number(asked.downloads) || remembered.maxDownloads || DEFAULT_MAX_DOWNLOADS,
      post_card: true,
      session: params?.session || null,
    });
    return { ok: true, share: served };
  }
  return { ok: true };
}

async function handleHook(event, payload) {
  if (event === 'session.settled' && payload?.session) {
    if (stopAllShares((entry) => entry.session === payload.session).length > 0) {
      await pushCanvasState();
      await syncDockBadge();
    }
  }
  return { ok: true };
}

function withContext({ all_projects, projects, folders }) {
  return { all_projects, projects, folders };
}

function startStdioServer() {
  serve(
    {
      initialize: ({ config, project_config }) => {
        if (config) setCachedConfig(config);
        if (project_config) setCachedProjectConfigs(project_config);
        setImmediate(async () => {
          try {
            await Promise.all([detectProviders({ force: true }), ensureStorageLoaded()]);
            await discoverProjects(lastKnownContext.projects, lastKnownContext.folders, { force: true });
            await pushCanvasState();
            await syncDockBadge();
          } catch (err) {
            process.stderr.write(`mobile-ota: background initialize error: ${err?.message || err}\n`);
          }
        });
        return {
          protocol: 'icebow-plugin/1',
          ready: true,
        };
      },
      config_changed: (params) => {
        if ('config' in params) setCachedConfig(params.config);
        if ('project_config' in params) setCachedProjectConfigs(params.project_config);
        const updatedProject = typeof params.updated_project === 'string' ? params.updated_project.trim() : '';
        setImmediate(async () => {
          try {
            await ensureStorageLoaded();
            if (updatedProject) await saveSelectedProject(updatedProject);
            if (cachedProjectSummaries.length === 0) {
              await discoverProjects(lastKnownContext.projects, lastKnownContext.folders, { force: true });
            }
            await pushCanvasState();
          } catch (err) {
            process.stderr.write(`mobile-ota: background config_changed error: ${err?.message || err}\n`);
          }
        });
      },
      call: (params) => handleAction(params.method, params.params, params.session, withContext(params)),
      tool_call: (params) => handleAction(params.tool, params.arguments, params.session, withContext(params)),
      card_action: handleCardAction,
      hook: ({ event, payload }) => handleHook(event, payload),
      shutdown: async () => {
        stopAllShares();
        if (activeBuild && activeBuild.status === 'building' && activeBuild.jobId) {
          await hostCall('jobs.stop', { job_id: activeBuild.jobId }).catch(() => {});
        }
        if (pendingTeardowns.size > 0) {
          await Promise.allSettled([...pendingTeardowns]);
        }
      },
    },
    { strict: true, onExit: stopAllShares },
  );
}

function isMainModule() {
  if (!process.argv[1]) return true;
  try {
    return realPath(process.argv[1]) === realPath(fileURLToPath(import.meta.url));
  } catch {
    return true;
  }
}

if (isMainModule()) {
  startStdioServer();
}

export {
  SHARE_HEADER,
  buildAndServe,
  cancelActiveBuild,
  checkTryCloudflareAuthoritativeDns,
  computeFreshness,
  detectLanAddress,
  discoverProjects,
  inspectApk,
  inspectIpa,
  inspectPackage,
  probeHttpHead,
  probeShareReady,
  serializeShare,
  servePackage,
  setCachedConfig,
  setCachedProjectConfigs,
  setHostCall,
  shares,
  startLocalHttpServer,
  startVerification,
  stopShare,
  suggestPaths,
};
