import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import dns from 'node:dns/promises';
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import zlib from 'node:zlib';

import {
  buildInstallPage,
  buildManifestPlist,
  computeFreshness,
  findIpaInProject,
  formatBytes,
  inspectProjectGit,
  refreshProjectSummariesConfig,
  resolveProjectSettings,
  resolveTargetProject,
  scanProjects,
  suggestPaths,
} from './projects.mjs';

const TAILSCALE_HTTPS_PORTS = [8443, 10000, 443];
const DEFAULT_TTL_MINUTES = 30;
const MIN_TTL_MINUTES = 1;
const MAX_TTL_MINUTES = 60;
const DEFAULT_MAX_DOWNLOADS = 3;
const MIN_MAX_DOWNLOADS = 1;
const MAX_MAX_DOWNLOADS = 20;
const DOWNLOAD_GRACE_MS = 5000;
const SERVE_SYNC_BUDGET_MS = 10000;
const MAX_VERIFY_MS = 12 * 60 * 1000;
const VERIFY_PROBE_TIMEOUT_MS = 4000;
const VERIFY_FAST_INTERVAL_MS = 1500;
const VERIFY_SLOW_INTERVAL_MS = 5000;
const VERIFY_FAST_PHASE_MS = 30000;
const AUTH_NS_CACHE_TTL_MS = 10 * 60 * 1000;
const BUILD_POLL_WAIT_SECS = 2;
const MAX_RECENT_IPAS = 6;
const MAX_REMEMBERED_SHARES = 24;
const PROJECT_SCAN_CACHE_MS = 3000;
const PROVIDER_CACHE_MS = 15000;
const SHARE_HEADER = 'x-icebow-ota';

const DEFAULT_CONFIG = {
  build_command: '',
  release_build_command: '',
  ipa_rel_path: '',
  default_ttl: '30',
};

let nextRpcId = 1;
const pendingHostCalls = new Map();
const shares = new Map(); // id -> share entry
const rememberedShares = new Map(); // share id -> { ipa, provider, appName, versionLabel, maxDownloads }
const authNsCache = new Map(); // zone -> { ips: string[], expiresAt: number }

let cachedConfig = { ...DEFAULT_CONFIG };
let cachedProjectConfigs = {};
let storageLoaded = false;
let buildReceipts = {}; // projectPath -> receipt
let recentIpas = []; // [{ ipa, project, appName, bundleId, shortVersion, buildNumber, sizeBytes, lastServedAt, lastProvider, lastTtl }]
let lastSelectedProject = '';
let lastKnownContext = { projects: [], folders: [] };
let cachedProjectSummaries = [];
let cachedProjectScanAt = 0;
let activeBuild = null; // { jobId, projectDir, projectName, mode, command, status, startedAt, finishedAt, exitCode, error, tail, ipaPath, shareId, serveOptions }

let hostCallImpl = (method, params) =>
  new Promise((resolve, reject) => {
    const id = nextRpcId++;
    pendingHostCalls.set(id, { resolve, reject });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });

function hostCall(method, params) {
  return hostCallImpl(method, params);
}

function setHostCall(fn) {
  hostCallImpl = fn;
}

function hasBinary(bin) {
  const probe = process.platform === 'win32' ? 'where' : 'which';
  const res = spawnSync(probe, [bin], { stdio: 'ignore', timeout: 1500 });
  return res.status === 0;
}

function probeTailscale() {
  if (!hasBinary('tailscale')) return { ready: false, dnsName: '' };
  try {
    const res = spawnSync('tailscale', ['status', '--json'], {
      stdio: ['ignore', 'pipe', 'ignore'],
      timeout: 2000,
      encoding: 'utf8',
    });
    if (res.status !== 0 || !res.stdout) return { ready: false, dnsName: '' };
    const parsed = JSON.parse(res.stdout);
    const ready = Boolean(parsed && parsed.BackendState === 'Running');
    const rawDns = String(parsed?.Self?.DNSName || '').replace(/\.$/, '');
    return { ready, dnsName: rawDns };
  } catch {
    return { ready: false, dnsName: '' };
  }
}

let cachedProviders = { tailscale: false, tailscaleDnsName: '', cloudflared: false };
let cachedProvidersAt = 0;

function detectProviders({ force = false } = {}) {
  const now = Date.now();
  if (!force && cachedProvidersAt > 0 && now - cachedProvidersAt < PROVIDER_CACHE_MS) {
    return cachedProviders;
  }
  const ts = probeTailscale();
  cachedProviders = {
    tailscale: ts.ready,
    tailscaleDnsName: ts.dnsName,
    cloudflared: hasBinary('cloudflared'),
  };
  cachedProvidersAt = now;
  return cachedProviders;
}

function allowedIpaRoots() {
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
        return fs.realpathSync(r);
      } catch {
        return null;
      }
    })
    .filter(Boolean);
}

function resolveWorkspaceIpaPath(rawPath) {
  const input = String(rawPath || '').trim();
  if (!input) {
    throw new Error('IPA path `ipa` is required.');
  }
  let resolved;
  try {
    resolved = fs.realpathSync(input);
  } catch {
    throw new Error(`IPA file does not exist: ${input}`);
  }
  const stat = fs.statSync(resolved);
  if (!stat.isFile()) {
    throw new Error(`IPA path is not a regular file: ${resolved}`);
  }
  if (!resolved.toLowerCase().endsWith('.ipa')) {
    throw new Error(`File must have a .ipa extension: ${resolved}`);
  }
  const roots = allowedIpaRoots();
  const allowed = roots.some((root) => resolved === root || resolved.startsWith(root + path.sep));
  if (!allowed) {
    throw new Error(`Access denied: ${resolved} is outside the permitted workspace folders.`);
  }
  return { resolved, sizeBytes: stat.size };
}

function extractZipEntry(filePath, matcher) {
  const fd = fs.openSync(filePath, 'r');
  try {
    const stat = fs.fstatSync(fd);
    const fileSize = stat.size;
    if (fileSize < 22) {
      throw new Error('File is too small to be a valid .ipa archive.');
    }
    const tailLen = Math.min(fileSize, 65557);
    const tail = Buffer.alloc(tailLen);
    fs.readSync(fd, tail, 0, tailLen, fileSize - tailLen);

    let eocdPos = -1;
    for (let i = tailLen - 22; i >= 0; i -= 1) {
      if (tail.readUInt32LE(i) === 0x06054b50) {
        eocdPos = i;
        break;
      }
    }
    if (eocdPos < 0) {
      throw new Error('Not a valid ZIP/.ipa archive (missing end-of-central-directory).');
    }

    const cdSize = tail.readUInt32LE(eocdPos + 12);
    const cdOffset = tail.readUInt32LE(eocdPos + 16);
    if (cdOffset + cdSize > fileSize) {
      throw new Error('Corrupt ZIP/.ipa central directory.');
    }

    const cd = Buffer.alloc(cdSize);
    fs.readSync(fd, cd, 0, cdSize, cdOffset);

    let offset = 0;
    while (offset + 46 <= cd.length) {
      if (cd.readUInt32LE(offset) !== 0x02014b50) break;
      const method = cd.readUInt16LE(offset + 10);
      const compSize = cd.readUInt32LE(offset + 20);
      const nameLen = cd.readUInt16LE(offset + 28);
      const extraLen = cd.readUInt16LE(offset + 30);
      const commentLen = cd.readUInt16LE(offset + 32);
      const localHeaderOffset = cd.readUInt32LE(offset + 42);
      const name = cd.toString('utf8', offset + 46, offset + 46 + nameLen);
      offset += 46 + nameLen + extraLen + commentLen;

      if (!matcher(name)) continue;

      const localHeader = Buffer.alloc(30);
      fs.readSync(fd, localHeader, 0, 30, localHeaderOffset);
      if (localHeader.readUInt32LE(0) !== 0x04034b50) {
        throw new Error(`Corrupt local ZIP header for ${name}.`);
      }
      const localNameLen = localHeader.readUInt16LE(26);
      const localExtraLen = localHeader.readUInt16LE(28);
      const dataStart = localHeaderOffset + 30 + localNameLen + localExtraLen;
      if (dataStart + compSize > fileSize) {
        throw new Error(`Truncated ZIP entry for ${name}.`);
      }
      const raw = Buffer.alloc(compSize);
      fs.readSync(fd, raw, 0, compSize, dataStart);
      if (method === 0) return { name, buffer: raw };
      if (method === 8) return { name, buffer: zlib.inflateRawSync(raw) };
      throw new Error(`Unsupported ZIP compression method (${method}) for ${name}.`);
    }
    return null;
  } finally {
    fs.closeSync(fd);
  }
}

function unescapeXml(raw) {
  return String(raw || '')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'")
    .replace(/&amp;/g, '&');
}

function parseXmlPlistStrings(xmlText) {
  const result = {};
  const pairRe = /<key>\s*([^<]+?)\s*<\/key>\s*<string>([\s\S]*?)<\/string>/g;
  let match;
  while ((match = pairRe.exec(xmlText)) !== null) {
    const key = unescapeXml(match[1].trim());
    if (!(key in result)) {
      result[key] = unescapeXml(match[2].trim());
    }
  }
  return result;
}

function parseInfoPlistBuffer(buf) {
  const isBinary = buf.length >= 6 && buf.subarray(0, 6).toString('ascii') === 'bplist';
  if (isBinary) {
    const res = spawnSync('plutil', ['-convert', 'json', '-o', '-', '-'], {
      input: buf,
      encoding: 'utf8',
      timeout: 3000,
    });
    if (res.status !== 0 || !res.stdout) {
      throw new Error('Could not decode binary Info.plist (plutil failed or is unavailable).');
    }
    return JSON.parse(res.stdout);
  }
  const xmlText = buf.toString('utf8');
  return parseXmlPlistStrings(xmlText);
}

function inspectIpa(ipaPath, sizeBytes) {
  const entry = extractZipEntry(ipaPath, (name) => /^Payload\/[^/]+\.app\/Info\.plist$/i.test(name));
  if (!entry) {
    throw new Error('IPA archive is missing Payload/<App>.app/Info.plist.');
  }
  const plist = parseInfoPlistBuffer(entry.buffer);
  const bundleId = String(plist.CFBundleIdentifier || '').trim();
  if (!bundleId) {
    throw new Error('IPA Info.plist is missing CFBundleIdentifier.');
  }
  const fallbackName = path.basename(path.dirname(entry.name), '.app');
  const appName = String(plist.CFBundleDisplayName || plist.CFBundleName || fallbackName || 'iOS App').trim();
  const shortVersion = String(plist.CFBundleShortVersionString || '').trim();
  const buildNumber = String(plist.CFBundleVersion || '').trim();
  const bundleVersion = shortVersion || buildNumber || '1.0';
  return {
    appName,
    bundleId,
    shortVersion: shortVersion || bundleVersion,
    buildNumber: buildNumber || bundleVersion,
    bundleVersion,
    sizeBytes,
  };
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
  const manifestUrl = baseUrl ? `${baseUrl}/t/${entry.token}/manifest.plist` : '';
  const itmsUrl = manifestUrl
    ? `itms-services://?action=download-manifest&url=${encodeURIComponent(manifestUrl)}`
    : '';
  return {
    id: entry.id,
    ipa: entry.ipaPath,
    appName: entry.meta.appName,
    bundleId: entry.meta.bundleId,
    shortVersion: entry.meta.shortVersion,
    buildNumber: entry.meta.buildNumber,
    sizeBytes: entry.meta.sizeBytes,
    provider: entry.provider,
    status: entry.status,
    installUrl,
    manifestUrl,
    itmsUrl,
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
  const str = (key, fallback) => {
    const val = typeof src[key] === 'string' ? src[key].trim() : '';
    return val || fallback;
  };
  return {
    build_command: str('build_command', DEFAULT_CONFIG.build_command),
    release_build_command: str('release_build_command', DEFAULT_CONFIG.release_build_command),
    ipa_rel_path: str('ipa_rel_path', DEFAULT_CONFIG.ipa_rel_path),
    default_ttl: str('default_ttl', DEFAULT_CONFIG.default_ttl),
  };
}

function normalizeProjectConfigs(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
  const out = {};
  for (const [projectPath, entry] of Object.entries(raw)) {
    if (!projectPath || !entry || typeof entry !== 'object' || Array.isArray(entry)) continue;
    const cleaned = {};
    for (const key of ['build_command', 'release_build_command', 'ipa_rel_path']) {
      if (typeof entry[key] === 'string' && entry[key].trim()) {
        cleaned[key] = entry[key].trim();
      }
    }
    if (Object.keys(cleaned).length > 0) {
      out[projectPath] = cleaned;
    }
  }
  return out;
}

function setCachedConfig(raw) {
  cachedConfig = normalizeConfig(raw);
  if (cachedProjectSummaries.length > 0) {
    cachedProjectSummaries = refreshProjectSummariesConfig(cachedProjectSummaries, {
      config: cachedConfig,
      projectConfigs: cachedProjectConfigs,
      buildReceipts,
      inspectIpa,
    });
  } else {
    cachedProjectScanAt = 0;
  }
}

function setCachedProjectConfigs(raw) {
  cachedProjectConfigs = normalizeProjectConfigs(raw);
  if (cachedProjectSummaries.length > 0) {
    cachedProjectSummaries = refreshProjectSummariesConfig(cachedProjectSummaries, {
      config: cachedConfig,
      projectConfigs: cachedProjectConfigs,
      buildReceipts,
      inspectIpa,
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

async function ensureStorageLoaded() {
  if (storageLoaded) return;
  storageLoaded = true;
  try {
    const receiptsRes = await hostCall('storage.get', { key: 'build_receipts' });
    const rawReceipts = receiptsRes?.value ?? receiptsRes;
    if (rawReceipts && typeof rawReceipts === 'object' && !Array.isArray(rawReceipts)) {
      buildReceipts = rawReceipts;
    }
  } catch {
    // Ignore storage read failures (e.g. unit tests).
  }
  try {
    const recentRes = await hostCall('storage.get', { key: 'recent_ipas' });
    const rawRecent = recentRes?.value ?? recentRes;
    if (Array.isArray(rawRecent)) {
      recentIpas = rawRecent.slice(0, MAX_RECENT_IPAS);
    }
  } catch {
    // Ignore storage read failures.
  }
  try {
    const selRes = await hostCall('storage.get', { key: 'last_project' });
    const rawSel = selRes?.value ?? selRes;
    if (typeof rawSel === 'string' && rawSel.trim()) {
      lastSelectedProject = rawSel.trim();
    }
  } catch {
    // Ignore storage read failures.
  }
}

function canonicalProjectKey(rawProject) {
  const trimmed = String(rawProject || '').trim();
  if (!trimmed) return '';
  try {
    return fs.realpathSync(trimmed);
  } catch {
    return trimmed;
  }
}

async function saveSelectedProject(rawProject) {
  const next = canonicalProjectKey(rawProject);
  if (!next || next === lastSelectedProject) return lastSelectedProject;
  lastSelectedProject = next;
  try {
    await hostCall('storage.set', { key: 'last_project', value: lastSelectedProject });
  } catch {
    // Best-effort persistence.
  }
  return lastSelectedProject;
}

async function saveBuildReceipts() {
  try {
    await hostCall('storage.set', { key: 'build_receipts', value: buildReceipts });
  } catch {
    // Best-effort persistence.
  }
}

async function recordRecentIpa(entry) {
  const item = {
    ipa: entry.ipaPath,
    appName: entry.meta.appName,
    bundleId: entry.meta.bundleId,
    shortVersion: entry.meta.shortVersion,
    buildNumber: entry.meta.buildNumber,
    sizeBytes: entry.meta.sizeBytes,
    lastServedAt: Date.now(),
    lastProvider: entry.provider,
    lastTtl: entry.ttlMinutes,
  };
  recentIpas = [item, ...recentIpas.filter((x) => x && x.ipa !== item.ipa)].slice(0, MAX_RECENT_IPAS);
  try {
    await hostCall('storage.set', { key: 'recent_ipas', value: recentIpas });
  } catch {
    // Best-effort persistence.
  }
}

function rememberShareForReserve(entry) {
  const versionLabel =
    entry.meta.buildNumber && entry.meta.buildNumber !== entry.meta.shortVersion
      ? `${entry.meta.shortVersion} (${entry.meta.buildNumber})`
      : entry.meta.shortVersion;
  rememberedShares.set(entry.id, {
    ipa: entry.ipaPath,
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
    // Dock badge is best-effort (host may not support dock in minimal test harnesses).
  }
}

function discoverProjects(ctxProjects = [], ctxFolders = [], { force = false } = {}) {
  const now = Date.now();
  if (!force && cachedProjectSummaries.length > 0 && now - cachedProjectScanAt < PROJECT_SCAN_CACHE_MS) {
    return cachedProjectSummaries;
  }
  cachedProjectSummaries = scanProjects({
    ctxProjects,
    ctxFolders,
    allowedRoots: allowedIpaRoots(),
    pluginDataDir: process.env.ICEBOW_PLUGIN_DATA_DIR || '',
    config: cachedConfig,
    projectConfigs: cachedProjectConfigs,
    buildReceipts,
    inspectIpa,
  });
  cachedProjectScanAt = now;
  return cachedProjectSummaries;
}

function serializeBuild(build) {
  if (!build) return null;
  return {
    jobId: build.jobId,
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
    ipaPath: build.ipaPath,
    shareId: build.shareId || null,
  };
}

function serializeState() {
  const existingRecent = recentIpas.filter((item) => {
    if (!item || !item.ipa) return false;
    try {
      return fs.statSync(item.ipa).isFile();
    } catch {
      return false;
    }
  });
  return {
    providers: {
      tailscale: cachedProviders.tailscale,
      cloudflared: cachedProviders.cloudflared,
    },
    projects: cachedProjectSummaries,
    selectedProject: lastSelectedProject,
    activeBuild: serializeBuild(activeBuild),
    shares: Array.from(shares.values()).map(serializeShare),
    recent: existingRecent,
    config: { ...cachedConfig },
    projectConfigs: cachedProjectConfigs,
  };
}

async function pushCanvasState() {
  try {
    await hostCall('canvas.update', { id: 'installer', state: serializeState() });
  } catch {
    // Host canvas may be closed; next open seeds fresh state.
  }
}

function pickUnusedTailscalePort() {
  const used = new Set();
  for (const entry of shares.values()) {
    if (entry.tailscaleHttpsPort) used.add(entry.tailscaleHttpsPort);
  }
  const available = TAILSCALE_HTTPS_PORTS.find((p) => !used.has(p));
  if (!available) {
    throw new Error(
      `All Tailscale HTTPS ports (${TAILSCALE_HTTPS_PORTS.join(', ')}) are already in use by active shares. Stop one first.`,
    );
  }
  return available;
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
  if (entry.child && !entry.child.killed) {
    entry.child.kill('SIGTERM');
  }
  if (entry.tailscaleHttpsPort && (entry.provider === 'tailscale-serve' || entry.provider === 'tailscale-funnel')) {
    const subcmd = entry.provider === 'tailscale-funnel' ? 'funnel' : 'serve';
    try {
      spawnSync('tailscale', [subcmd, `--https=${entry.tailscaleHttpsPort}`, 'off'], {
        stdio: 'ignore',
        timeout: 2000,
      });
    } catch {
      // Best-effort Tailscale teardown.
    }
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

function startLocalHttpServer(entry) {
  return new Promise((resolve, reject) => {
    const server = http.createServer((req, res) => {
      const commonHeaders = {
        'Cache-Control': 'no-store',
        'X-Robots-Tag': 'noindex, nofollow',
        'X-Content-Type-Options': 'nosniff',
      };
      if (req.method !== 'GET' && req.method !== 'HEAD') {
        res.writeHead(405, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('Method Not Allowed\n');
        return;
      }

      const rawUrl = new URL(req.url || '/', 'http://127.0.0.1');
      const parts = rawUrl.pathname.split('/').filter(Boolean);
      if (parts.length < 2 || parts[0] !== 't' || !constantTimeTokenMatch(parts[1], entry.token)) {
        res.writeHead(404, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('Not Found\n');
        return;
      }

      const resource = parts.slice(2).join('/') || 'install.html';
      const effectiveBase = entry.baseUrl || `http://127.0.0.1:${entry.localPort}`;
      const manifestUrl = `${effectiveBase}/t/${entry.token}/manifest.plist`;
      const ipaUrl = `${effectiveBase}/t/${entry.token}/app.ipa`;

      if (resource === 'install.html') {
        const html = buildInstallPage(entry.meta, manifestUrl, entry);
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

      if (resource === 'manifest.plist') {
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

      if (resource === 'app.ipa') {
        let stat;
        try {
          stat = fs.statSync(entry.ipaPath);
        } catch {
          res.writeHead(404, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
          res.end('IPA no longer available\n');
          return;
        }
        const total = stat.size;
        const range = parseSingleByteRange(req.headers.range, total);
        if (range && range.invalid) {
          res.writeHead(416, {
            ...commonHeaders,
            'Content-Range': `bytes */${total}`,
          });
          res.end();
          return;
        }

        const start = range ? range.start : 0;
        const end = range ? range.end : total - 1;
        const chunkLength = end - start + 1;
        const statusCode = range ? 206 : 200;
        const headers = {
          ...commonHeaders,
          'Content-Type': 'application/octet-stream',
          'Accept-Ranges': 'bytes',
          'Content-Length': chunkLength,
          'Content-Disposition': `attachment; filename="${entry.meta.appName.replace(/[^a-zA-Z0-9._-]/g, '_')}.ipa"`,
        };
        if (range) {
          headers['Content-Range'] = `bytes ${start}-${end}/${total}`;
        }

        res.writeHead(statusCode, headers);
        if (req.method === 'HEAD') {
          res.end();
          return;
        }

        const stream = fs.createReadStream(entry.ipaPath, { start, end });
        stream.on('error', () => {
          if (!res.headersSent) res.writeHead(500);
          res.end();
        });
        stream.on('end', () => {
          // Count initial-offset GETs so multi-chunk Range downloads count once.
          if (start === 0 && shares.get(entry.id) === entry) {
            entry.downloads += 1;
            appendLog(entry, `Served .ipa (${entry.downloads}/${entry.maxDownloads})`);
            pushCanvasState();
            if (entry.downloads >= entry.maxDownloads && !entry.graceTimer) {
              appendLog(entry, 'Download limit reached; closing link shortly.');
              entry.graceTimer = setTimeout(async () => {
                if (stopShare(entry.id, 'completed')) {
                  await pushCanvasState();
                }
              }, DOWNLOAD_GRACE_MS);
            }
          }
        });
        stream.pipe(res);
        return;
      }

      res.writeHead(404, { ...commonHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
      res.end('Not Found\n');
    });

    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address();
      entry.server = server;
      entry.localPort = typeof addr === 'object' && addr ? addr.port : 0;
      resolve(entry.localPort);
    });
  });
}

async function resolveAuthoritativeServers(zone) {
  const now = Date.now();
  const cached = authNsCache.get(zone);
  if (cached && cached.expiresAt > now) {
    return cached.ips;
  }
  try {
    const nsHosts = await dns.resolveNs(zone);
    const resolved = await Promise.all(
      nsHosts.map(async (host) => {
        try {
          return await dns.resolve4(host);
        } catch {
          try {
            return await dns.resolve6(host);
          } catch {
            return [];
          }
        }
      }),
    );
    const ips = Array.from(new Set(resolved.flat().filter(Boolean)));
    if (ips.length > 0) {
      authNsCache.set(zone, { ips, expiresAt: now + AUTH_NS_CACHE_TTL_MS });
      return ips;
    }
  } catch {
    // Fall back to direct HTTPS probe if authoritative NS resolution is unavailable.
  }
  return null;
}

async function checkTryCloudflareAuthoritativeDns(hostname) {
  const nsIps = await resolveAuthoritativeServers('trycloudflare.com');
  if (!nsIps || nsIps.length === 0) {
    return { status: 'skip' };
  }
  const resolver = new dns.Resolver({ timeout: 3000, tries: 1 });
  resolver.setServers(nsIps);
  try {
    const addrs = await resolver.resolve4(hostname);
    if (Array.isArray(addrs) && addrs.length > 0) {
      return { status: 'resolved', addresses: addrs };
    }
    return { status: 'not_found', reason: 'authoritative DNS returned no A records' };
  } catch (err) {
    if (err?.code === 'ENODATA') {
      try {
        const v6 = await resolver.resolve6(hostname);
        if (Array.isArray(v6) && v6.length > 0) {
          return { status: 'resolved', addresses: v6 };
        }
      } catch {
        // Treat as not yet published.
      }
      return { status: 'not_found', reason: 'authoritative DNS returned ENODATA' };
    }
    if (err?.code === 'ENOTFOUND') {
      return { status: 'not_found', reason: 'authoritative DNS returned NXDOMAIN' };
    }
    // Transport errors (e.g., UDP/53 blocked by firewall) fall through to HTTPS probe.
    return { status: 'skip', reason: err?.code || err?.message || 'authoritative DNS unavailable' };
  }
}

function probeHttpHead(targetUrl, expectedShareId, timeoutMs = VERIFY_PROBE_TIMEOUT_MS) {
  return new Promise((resolve) => {
    let parsed;
    try {
      parsed = new URL(targetUrl);
    } catch (err) {
      resolve({ ready: false, reason: `invalid URL: ${err.message}` });
      return;
    }

    const client = parsed.protocol === 'https:' ? https : http;
    let done = false;
    const finish = (result) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      resolve(result);
    };

    const req = client.request(
      parsed,
      {
        method: 'HEAD',
        headers: {
          'User-Agent': 'icebow-ios-ota-probe/1',
          'Cache-Control': 'no-cache',
        },
      },
      (res) => {
        res.resume();
        const headerId = String(res.headers[SHARE_HEADER] || '');
        if (res.statusCode === 200 && headerId === expectedShareId) {
          finish({ ready: true });
        } else if (res.statusCode === 200) {
          finish({ ready: false, reason: `HTTP 200 without matching ${SHARE_HEADER} header` });
        } else {
          finish({ ready: false, reason: `HTTP ${res.statusCode}` });
        }
      },
    );

    const timer = setTimeout(() => {
      req.destroy(new Error('probe timed out'));
      finish({ ready: false, reason: `probe timed out after ${timeoutMs}ms` });
    }, timeoutMs);

    req.on('error', (err) => {
      finish({ ready: false, reason: err?.code || err?.message || 'request error' });
    });

    req.end();
  });
}

async function probeShareReady(entry) {
  if (!entry.baseUrl) {
    return { ready: false, reason: 'tunnel URL not yet allocated' };
  }
  const installUrl = `${entry.baseUrl}/t/${entry.token}/install.html`;
  let hostname = '';
  try {
    hostname = new URL(entry.baseUrl).hostname.toLowerCase();
  } catch {
    return { ready: false, reason: 'invalid baseUrl' };
  }

  // Query trycloudflare.com's authoritative nameservers first so we avoid poisoning
  // system/recursive DNS caches with negative NXDOMAIN entries while propagating.
  if (hostname.endsWith('.trycloudflare.com')) {
    const dnsCheck = await checkTryCloudflareAuthoritativeDns(hostname);
    if (dnsCheck.status === 'not_found') {
      return { ready: false, reason: dnsCheck.reason };
    }
  }

  return probeHttpHead(installUrl, entry.id);
}

function armExpiryTimer(entry, ttlMs) {
  if (entry.expiryTimer) clearTimeout(entry.expiryTimer);
  entry.expiresAt = Date.now() + ttlMs;
  entry.expiryTimer = setTimeout(async () => {
    const expiredSession = entry.session;
    const expiredPostCard = entry.postCard;
    const expiredId = entry.id;
    const appName = entry.meta.appName;
    if (stopShare(expiredId, 'expired')) {
      await pushCanvasState();
      await syncDockBadge();
      if (expiredPostCard && expiredSession) {
        try {
          await hostCall('sessions.post_card', {
            session: expiredSession,
            card_id: `ios-ota-${expiredId}`,
            title: `iOS OTA Link Expired (${appName})`,
            subtitle: expiredId,
            body: 'The temporary install link expired. Tap **Re-serve (60m)** to generate a fresh link immediately without rebuilding.',
            tone: 'neutral',
            actions: [
              { id: `reserve:${expiredId}`, label: 'Re-serve (60m)', primary: true },
              { id: 'open_installer', label: 'Open Installer', primary: false, open_canvas: 'installer' },
            ],
          });
        } catch {
          // Ignore card update failure.
        }
      }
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

async function postVerificationFailureCard(entry, reason) {
  if (!entry.postCard || !entry.session) return;
  try {
    await hostCall('sessions.post_card', {
      session: entry.session,
      card_id: `ios-ota-${entry.id}`,
      title: `iOS OTA Link Unavailable (${entry.meta.appName})`,
      subtitle: `${entry.provider} · ${entry.id}`,
      body: `The temporary install link could not be verified as reachable and was stopped.\n\n- **Reason:** ${reason}`,
      tone: 'warning',
      actions: [{ id: 'open_installer', label: 'Open Installer', primary: false, open_canvas: 'installer' }],
    });
  } catch {
    // Non-fatal if session card posting fails.
  }
}

async function activateShare(entry) {
  if (shares.get(entry.id) !== entry || entry.status === 'live') return false;
  entry.status = 'live';
  armExpiryTimer(entry, entry.ttlMinutes * 60 * 1000);
  appendLog(entry, `Verified link ready: ${entry.baseUrl}/t/${entry.token}/install.html`);
  rememberShareForReserve(entry);
  await recordRecentIpa(entry);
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
  const maxVerifyMs = options.maxVerifyMs ?? MAX_VERIFY_MS;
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
      if (shares.get(entry.id) !== entry || entry.verifyAborted) {
        return false;
      }
      if (result?.ready) {
        return activateShare(entry);
      }

      const reason = result?.reason || 'link not yet reachable';
      if (reason !== lastLoggedReason) {
        lastLoggedReason = reason;
        appendLog(entry, `Waiting for link readiness (${reason})...`);
        await pushCanvasState();
      }

      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        const msg = `Timed out waiting for link readiness (${reason}).`;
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

function attachTunnelProcess(entry, { command, args, urlRegex, timeoutMs, fallbackUrl, onExitLabel }) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ['ignore', 'pipe', 'pipe'] });
    entry.child = child;
    let settled = false;

    const timer = setTimeout(async () => {
      if (!settled) {
        settled = true;
        if (!entry.baseUrl && fallbackUrl) {
          entry.baseUrl = fallbackUrl;
          entry.status = 'verifying';
        }
        await pushCanvasState();
        resolve(entry);
      }
    }, timeoutMs);

    const onLine = async (line) => {
      appendLog(entry, line);
      const match = String(line).match(urlRegex);
      if (match && !entry.baseUrl) {
        entry.baseUrl = match[0].replace(/\/+$/, '');
        entry.status = 'verifying';
        if (!settled) {
          settled = true;
          clearTimeout(timer);
          await pushCanvasState();
          resolve(entry);
        } else {
          startVerification(entry);
        }
      }
    };

    entry.rlOut = createInterface({ input: child.stdout, crlfDelay: Infinity });
    entry.rlErr = createInterface({ input: child.stderr, crlfDelay: Infinity });
    entry.rlOut.on('line', onLine);
    entry.rlErr.on('line', onLine);

    child.on('error', (err) => {
      clearTimeout(timer);
      stopShare(entry.id, 'failed');
      if (!settled) {
        settled = true;
        reject(new Error(`Failed to launch ${onExitLabel}: ${err.message}`));
      }
    });

    child.on('exit', async (code) => {
      const recent = entry.logs.slice(-3).join(' | ');
      const wasPending = entry.status === 'starting' || entry.status === 'verifying';
      if (shares.get(entry.id) === entry) {
        appendLog(entry, `${onExitLabel} exited (${code ?? 'signal'})`);
        stopShare(entry.id, 'failed');
        await pushCanvasState();
        if (settled && wasPending) {
          await postVerificationFailureCard(
            entry,
            `${onExitLabel} exited (${code ?? 'signal'}) before the link became reachable${recent ? `: ${recent}` : ''}.`,
          );
        }
      }
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(new Error(`${onExitLabel} exited early (code ${code ?? 'unknown'})${recent ? `: ${recent}` : ''}`));
      }
    });
  });
}

function providerNote(provider) {
  if (provider === 'tailscale-serve') {
    return 'Private to your tailnet (requires the system Tailscale VPN app on iPhone/iPad; use `tailscale-funnel` or `cloudflared` for cellular without system Tailscale).';
  }
  if (provider === 'tailscale-funnel') {
    return 'Public Tailscale Funnel HTTPS with a single-use random token URL (works over cellular without system Tailscale).';
  }
  if (provider === 'cloudflared') {
    return 'Public Cloudflare Quick Tunnel HTTPS with a single-use random token URL (works over cellular without VPN).';
  }
  return 'Local loopback only (for testing on this Mac).';
}

async function postSessionArtifacts(entry) {
  if (!entry.session || !entry.baseUrl) return;
  const serialized = serializeShare(entry);
  const versionLabel =
    entry.meta.buildNumber && entry.meta.buildNumber !== entry.meta.shortVersion
      ? `${entry.meta.shortVersion} (${entry.meta.buildNumber})`
      : entry.meta.shortVersion;
  const minsLeft = Math.max(1, Math.round((entry.expiresAt - Date.now()) / 60000));
  const body = [
    `[Open Install Page in Safari](${serialized.installUrl})`,
    '',
    `- **Bundle ID:** \`${entry.meta.bundleId}\``,
    `- **Size:** ${formatBytes(entry.meta.sizeBytes)} · **Expires:** ~${minsLeft}m (max ${entry.maxDownloads} downloads)`,
    `- **Transport:** ${providerNote(entry.provider)}`,
  ].join('\n');

  try {
    await hostCall('sessions.post_card', {
      session: entry.session,
      card_id: `ios-ota-${entry.id}`,
      title: `Install ${entry.meta.appName} ${versionLabel}`,
      subtitle: `${entry.provider} · ${formatBytes(entry.meta.sizeBytes)}`,
      body,
      tone: 'info',
      actions: [
        { id: 'open_installer', label: 'Open Installer & QR', primary: true, open_canvas: 'installer' },
        { id: `stop:${entry.id}`, label: 'Stop Link', primary: false },
      ],
    });
  } catch {
    // Non-fatal if session card posting fails.
  }

  try {
    await hostCall('sessions.link_item', {
      session: entry.session,
      id: `ipa-${entry.id}`,
      kind_label: 'iOS OTA',
      title: `Install ${entry.meta.appName} ${versionLabel}`,
      url: serialized.installUrl,
      canvas: 'installer',
    });
  } catch {
    // Non-fatal if tray linking fails.
  }
}

async function serveIpa({
  ipa,
  provider = 'auto',
  ttl_minutes = defaultTtlMinutes(),
  max_downloads = DEFAULT_MAX_DOWNLOADS,
  post_card = true,
  session = null,
}) {
  await ensureStorageLoaded();
  cachedProviders = detectProviders();
  const { resolved, sizeBytes } = resolveWorkspaceIpaPath(ipa);
  const meta = inspectIpa(resolved, sizeBytes);

  const ttlMinutes = Math.min(
    MAX_TTL_MINUTES,
    Math.max(MIN_TTL_MINUTES, Math.round(Number(ttl_minutes) || defaultTtlMinutes())),
  );
  const maxDownloads = Math.min(
    MAX_MAX_DOWNLOADS,
    Math.max(MIN_MAX_DOWNLOADS, Math.round(Number(max_downloads) || DEFAULT_MAX_DOWNLOADS)),
  );

  let chosen = String(provider || 'auto').trim();
  if (chosen === 'auto') {
    if (cachedProviders.tailscale) chosen = 'tailscale-serve';
    else if (cachedProviders.cloudflared) chosen = 'cloudflared';
    else {
      throw new Error(
        'No HTTPS tunnel provider is ready. Start Tailscale (`tailscale serve`/`funnel`) or install `cloudflared`.',
      );
    }
  }
  if (!['tailscale-serve', 'tailscale-funnel', 'cloudflared', 'loopback'].includes(chosen)) {
    throw new Error(`Unsupported provider: ${chosen}`);
  }

  const serveStartedAt = Date.now();
  const now = serveStartedAt;
  const id = crypto.randomBytes(4).toString('hex');
  const token = crypto.randomBytes(24).toString('base64url');
  const entry = {
    id,
    token,
    ipaPath: resolved,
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
    createdAt: now,
    expiresAt: now + ttlMinutes * 60 * 1000,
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
  };

  shares.set(id, entry);
  try {
    const localPort = await startLocalHttpServer(entry);
    // Safety cap while waiting for tunnel startup/verification; replaced with the full
    // user TTL once activateShare() confirms the link is live.
    armExpiryTimer(entry, MAX_VERIFY_MS + 60 * 1000);

    if (chosen === 'loopback') {
      entry.baseUrl = `http://127.0.0.1:${localPort}`;
      entry.status = 'live';
      appendLog(entry, `Serving ${path.basename(resolved)} on ${entry.baseUrl}`);
      rememberShareForReserve(entry);
      await recordRecentIpa(entry);
      await pushCanvasState();
      await syncDockBadge();
    } else if (chosen === 'cloudflared') {
      await attachTunnelProcess(entry, {
        command: 'cloudflared',
        args: ['tunnel', '--url', `http://127.0.0.1:${localPort}`, '--no-autoupdate'],
        urlRegex: /https:\/\/[a-z0-9-]+\.trycloudflare\.com/i,
        timeoutMs: 7000,
        fallbackUrl: '',
        onExitLabel: 'cloudflared',
      });
    } else {
      const subcmd = chosen === 'tailscale-funnel' ? 'funnel' : 'serve';
      const httpsPort = pickUnusedTailscalePort();
      entry.tailscaleHttpsPort = httpsPort;
      const fallbackUrl = cachedProviders.tailscaleDnsName
        ? `https://${cachedProviders.tailscaleDnsName}${httpsPort === 443 ? '' : `:${httpsPort}`}`
        : '';
      await attachTunnelProcess(entry, {
        command: 'tailscale',
        args: [subcmd, `--https=${httpsPort}`, `http://127.0.0.1:${localPort}`],
        urlRegex: /https:\/\/[a-z0-9.-]+\.ts\.net(?::\d+)?/i,
        timeoutMs: 6000,
        fallbackUrl,
        onExitLabel: `tailscale ${subcmd}`,
      });
    }

    if (entry.baseUrl) {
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
        throw new Error(recent || `iOS OTA share ${id} stopped before becoming reachable.`);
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
      ? `iOS OTA link live for ${out.appName} ${out.shortVersion} (${out.bundleId}): ${out.installUrl} (via ${out.provider}; expires in ${ttlMinutes}m or after ${out.maxDownloads} downloads).`
      : out.status === 'verifying'
        ? `iOS OTA tunnel started for ${out.appName} ${out.shortVersion} (${out.bundleId}) via ${out.provider} (share ${out.id}), verifying DNS and HTTPS reachability before announcing the link. The install card and canvas will update automatically once ready (use list to check status).`
        : `iOS OTA server starting for ${out.appName} via ${out.provider} (share ${out.id}); verifying reachability before announcing the link.`,
  };
}

async function postBuildProgressCard(build, { title, body, tone = 'info', actions = [] }) {
  const session = build?.serveOptions?.session;
  if (!session || build?.serveOptions?.post_card === false) return;
  try {
    await hostCall('sessions.post_card', {
      session,
      card_id: `ios-ota-build-${build.jobId}`,
      title,
      subtitle: `${build.projectName} · ${build.mode}`,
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
  try {
    while (activeBuild === build && build.status === 'building') {
      const st = await hostCall('jobs.status', {
        job_id: build.jobId,
        wait_secs: BUILD_POLL_WAIT_SECS,
      });
      if (activeBuild !== build) return;

      const tail = typeof st?.tail === 'string' ? st.tail : '';
      if (tail !== lastTail) {
        lastTail = tail;
        build.tail = tail;
        await pushCanvasState();
      }

      if (st?.state === 'running') {
        continue;
      }

      build.exitCode = typeof st?.exit_code === 'number' ? st.exit_code : null;
      if (st?.state === 'done' && (build.exitCode === null || build.exitCode === 0)) {
        const found = findIpaInProject(build.projectDir, {
          ipaRelPath: build.ipaRelPath || '',
          overridePath: build.requestedIpaOverride,
        });
        if (!found) {
          build.status = 'failed';
          build.finishedAt = Date.now();
          const expectedHint = build.requestedIpaOverride || build.ipaRelPath;
          build.error = expectedHint
            ? `Build finished (exit 0), but no .ipa was found at ${path.join(build.projectDir, expectedHint)}.`
            : `Build finished (exit 0), but no .ipa was found in ${build.projectDir}. Set the project's IPA output path in Build Config.`;
          await pushCanvasState();
          await syncDockBadge();
          await postBuildProgressCard(build, {
            title: `iOS Build Missing IPA (${build.projectName})`,
            body: build.error,
            tone: 'warning',
            actions: [{ id: 'open_installer', label: 'Open Installer', primary: true, open_canvas: 'installer' }],
          });
          return;
        }

        build.ipaPath = found.ipaPath;
        const git = inspectProjectGit(build.projectDir);
        let meta = null;
        try {
          meta = inspectIpa(found.ipaPath, found.sizeBytes);
        } catch {
          meta = null;
        }
        buildReceipts[build.projectDir] = {
          ipaPath: found.ipaPath,
          ipaMtimeMs: found.mtimeMs,
          head: git.head,
          dirtyHash: git.dirtyHash,
          mode: build.mode,
          builtAt: Date.now(),
          appName: meta?.appName || '',
          shortVersion: meta?.shortVersion || '',
          buildNumber: meta?.buildNumber || '',
          bundleId: meta?.bundleId || '',
          sizeBytes: found.sizeBytes,
        };
        await saveBuildReceipts();

        build.status = 'serving';
        discoverProjects(lastKnownContext.projects, lastKnownContext.folders, { force: true });
        await pushCanvasState();

        try {
          const served = await serveIpa({
            ipa: found.ipaPath,
            ...build.serveOptions,
          });
          build.status = 'done';
          build.finishedAt = Date.now();
          build.shareId = served.id;
          await pushCanvasState();
          await syncDockBadge();
          await postBuildProgressCard(build, {
            title: `iOS Build Ready (${meta?.appName || build.projectName})`,
            body: served.installUrl
              ? `Build succeeded and OTA link is live.\n\n[Open Install Page in Safari](${served.installUrl})`
              : `Build succeeded and OTA tunnel is starting (share \`${served.id}\`).`,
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
        title: `iOS Build ${build.status === 'stopped' ? 'Canceled' : 'Failed'} (${build.projectName})`,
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
    }
  }
}

async function buildAndServe({
  project = '',
  ipa = '',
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
  cachedProviders = detectProviders();
  const normalizedMode = String(mode || 'debug').trim().toLowerCase() === 'release' ? 'release' : 'debug';

  if (activeBuild && (activeBuild.status === 'building' || activeBuild.status === 'serving')) {
    const serialized = serializeBuild(activeBuild);
    return {
      status: activeBuild.status,
      built: false,
      inProgress: true,
      build: serialized,
      text: `An iOS build for ${activeBuild.projectName} (${activeBuild.mode}) is already ${activeBuild.status} (job ${activeBuild.jobId}).`,
    };
  }

  const projects = discoverProjects(
    all_projects.length ? all_projects : lastKnownContext.projects,
    folders.length ? folders : lastKnownContext.folders,
    { force: true },
  );
  const target = resolveTargetProject(
    project,
    ipa,
    projects,
    cachedConfig,
    cachedProjectConfigs,
    lastSelectedProject,
  );
  await saveSelectedProject(target.path);
  const projectSettings = resolveProjectSettings(target.path, {
    config: cachedConfig,
    projectConfigs: cachedProjectConfigs,
  });
  const found = findIpaInProject(target.path, {
    ipaRelPath: projectSettings.ipaRelPath,
    overridePath: ipa,
  });
  const git = inspectProjectGit(target.path);
  const receipt = buildReceipts[target.path] || null;
  const freshness = computeFreshness({
    ipaPath: found?.ipaPath || '',
    ipaMtimeMs: found?.mtimeMs || 0,
    git,
    receipt,
    mode: normalizedMode,
  });

  if (!force_rebuild && !freshness.needsBuild && found) {
    const served = await serveIpa({
      ipa: found.ipaPath,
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

  const commandKey = normalizedMode === 'release' ? 'release_build_command' : 'build_command';
  const configuredCommand =
    normalizedMode === 'release' ? projectSettings.releaseBuildCommand : projectSettings.buildCommand;
  if (!configuredCommand) {
    throw new Error(
      `No ${normalizedMode} build command configured for ${target.name}. Configure a custom build script for this project in the iOS OTA Installer panel.`,
    );
  }
  const started = await hostCall('jobs.start', {
    command_key: commandKey,
    folder: target.path,
    timeout_secs: 1800,
  });

  const build = {
    jobId: started.job_id,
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
    ipaRelPath: projectSettings.ipaRelPath,
    ipaPath: found?.ipaPath || (ipa || projectSettings.ipaRelPath ? path.join(target.path, ipa || projectSettings.ipaRelPath) : ''),
    requestedIpaOverride: ipa || '',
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
    title: `Building ${target.name} for iOS (${normalizedMode})`,
    body: `Running \`${build.command}\` natively on the host (${force_rebuild ? 'forced rebuild' : freshness.reason}). OTA will start automatically once the .ipa is ready.`,
    tone: 'info',
    actions: [
      { id: 'open_installer', label: 'Watch Build Log', primary: true, open_canvas: 'installer' },
      { id: `cancel_build:${build.jobId}`, label: 'Cancel Build', primary: false },
    ],
  });

  // Poll in background so this RPC returns immediately under CALL_TIMEOUT.
  void pollActiveBuild(build);

  return {
    status: 'building',
    built: true,
    skippedBuild: false,
    freshnessReason: force_rebuild ? 'Forced rebuild' : freshness.reason,
    project: target.path,
    build: serializeBuild(build),
    text: `Started native host iOS ${normalizedMode} build for ${target.name} (job ${build.jobId}; ${force_rebuild ? 'forced rebuild' : freshness.reason}). Progress is streaming in the iOS OTA Installer canvas, and OTA will start automatically when the build finishes.`,
  };
}

async function cancelActiveBuild(jobId = '') {
  if (!activeBuild) {
    return { stopped: false, text: 'No iOS build is currently running.' };
  }
  const targetId = String(jobId || activeBuild.jobId || '').trim();
  if (!targetId || activeBuild.jobId !== targetId) {
    return { stopped: false, text: `No active build matching job ${targetId}.` };
  }
  if (activeBuild.status !== 'building') {
    return { stopped: false, text: `Build ${targetId} is already ${activeBuild.status}.` };
  }
  try {
    await hostCall('jobs.stop', { job_id: targetId });
  } catch {
    // Job may already have exited.
  }
  activeBuild.status = 'stopped';
  activeBuild.finishedAt = Date.now();
  activeBuild.error = 'Build canceled by user.';
  await pushCanvasState();
  await syncDockBadge();
  return { stopped: true, jobId: targetId, text: `Canceled iOS build ${targetId}.` };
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
  if (method === 'cancel_build') {
    return cancelActiveBuild(args?.job_id || args?.jobId || '');
  }
  if (method === 'dismiss_build') {
    if (activeBuild && activeBuild.status !== 'building' && activeBuild.status !== 'serving') {
      activeBuild = null;
      await pushCanvasState();
      await syncDockBadge();
    }
    return { ok: true };
  }
  if (method === 'serve') {
    return serveIpa({ ...(args || {}), session: session || null });
  }
  if (method === 'select_project') {
    const raw = typeof args?.project === 'string' ? args.project : '';
    const saved = await saveSelectedProject(raw);
    await pushCanvasState();
    return { ok: true, selectedProject: saved };
  }
  if (method === 'suggest_paths') {
    let dataDir = '';
    if (process.env.ICEBOW_PLUGIN_DATA_DIR) {
      try {
        dataDir = fs.realpathSync(process.env.ICEBOW_PLUGIN_DATA_DIR);
      } catch {
        dataDir = '';
      }
    }
    const workspaceRoots = allowedIpaRoots().filter((r) => !dataDir || r !== dataDir);
    const kind = typeof args?.kind === 'string' ? args.kind : 'command';
    const items = suggestPaths({
      projectDir: typeof args?.project === 'string' ? args.project : '',
      query: typeof args?.query === 'string' ? args.query : '',
      kind,
      allowedRoots: workspaceRoots,
      recentIpas,
      projects: kind === 'ipa_absolute' ? cachedProjectSummaries : [],
      limit: args?.limit,
    });
    return { items };
  }
  if (method === 'list' || method === 'status') {
    const forceRefresh = Boolean(args?.force);
    detectProviders({ force: forceRefresh });
    discoverProjects(lastKnownContext.projects, lastKnownContext.folders, {
      force: forceRefresh || cachedProjectSummaries.length === 0,
    });
    const state = serializeState();
    await pushCanvasState();
    await syncDockBadge();
    const parts = [];
    if (state.activeBuild) {
      parts.push(`Build (${state.activeBuild.projectName}, ${state.activeBuild.mode}): ${state.activeBuild.status}`);
    }
    if (state.shares.length) {
      parts.push(
        `${state.shares.length} active iOS OTA share(s): ${state.shares.map((s) => `${s.appName} (${s.id}: ${s.installUrl || s.status})`).join(', ')}`,
      );
    } else {
      parts.push('No active iOS OTA shares.');
    }
    return {
      ...state,
      text: parts.join(' | '),
    };
  }
  if (method === 'stop') {
    if (args?.id) {
      const id = String(args.id).trim();
      const removed = stopShare(id);
      await pushCanvasState();
      await syncDockBadge();
      return {
        stopped: removed ? [id] : [],
        text: removed ? `Stopped iOS OTA share ${id}.` : `No active iOS OTA share with id ${id}.`,
      };
    }
    const stopped = stopAllShares();
    await pushCanvasState();
    await syncDockBadge();
    return {
      stopped,
      text: stopped.length ? `Stopped iOS OTA shares: ${stopped.join(', ')}.` : 'No active iOS OTA shares.',
    };
  }
  throw new Error(`Unknown ios-ota method: ${method}`);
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
      const actions = [];
      if (rememberedShares.has(shareId)) {
        actions.push({ id: `reserve:${shareId}`, label: 'Re-serve (60m)', primary: true });
      }
      actions.push({ id: 'open_installer', label: 'Open Installer', primary: false, open_canvas: 'installer' });
      try {
        await hostCall('sessions.post_card', {
          session: params.session,
          card_id: params.card_id,
          title: 'iOS OTA Link Stopped',
          subtitle: shareId,
          body: removed ? 'The temporary install link has been shut down.' : 'This install link had already expired.',
          tone: 'neutral',
          actions,
        });
      } catch {
        // Ignore card update failure.
      }
    }
    return { ok: true, stopped: removed };
  }
  if (actionId.startsWith('cancel_build:')) {
    const jobId = actionId.slice('cancel_build:'.length);
    return cancelActiveBuild(jobId);
  }
  if (actionId.startsWith('reserve:')) {
    const shareId = actionId.slice('reserve:'.length);
    const remembered = rememberedShares.get(shareId) || (recentIpas[0] ? {
      ipa: recentIpas[0].ipa,
      provider: recentIpas[0].lastProvider || 'auto',
      maxDownloads: DEFAULT_MAX_DOWNLOADS,
    } : null);
    if (!remembered?.ipa) {
      return { ok: false, error: 'Could not find the previous .ipa to re-serve. Open the Installer panel to select one.' };
    }
    const served = await serveIpa({
      ipa: remembered.ipa,
      provider: remembered.provider || 'auto',
      ttl_minutes: 60,
      max_downloads: remembered.maxDownloads || DEFAULT_MAX_DOWNLOADS,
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
    }
  }
  return { ok: true };
}

let inFlight = 0;
let stdinClosed = false;
let shuttingDown = false;

function shutdownAndExit() {
  if (shuttingDown) return;
  shuttingDown = true;
  stopAllShares();
  process.exit(0);
}

function maybeExitOnEof() {
  if (stdinClosed && inFlight === 0) {
    shutdownAndExit();
  }
}

function startStdioServer() {
  const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });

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
        detectProviders({ force: true });
        if (frame.params?.config) {
          setCachedConfig(frame.params.config);
        }
        if (frame.params?.project_config) {
          setCachedProjectConfigs(frame.params.project_config);
        }
        reply({
          protocol: 'icebow-plugin/1',
          ready: true,
          providers: { tailscale: cachedProviders.tailscale, cloudflared: cachedProviders.cloudflared },
        });
        setImmediate(async () => {
          await ensureStorageLoaded();
          discoverProjects([], [], { force: true });
          await pushCanvasState();
          await syncDockBadge();
        });
      } else if (frame.method === 'plugin.config_changed') {
        if (frame.params && 'config' in frame.params) {
          setCachedConfig(frame.params.config);
        }
        if (frame.params && 'project_config' in frame.params) {
          setCachedProjectConfigs(frame.params.project_config);
        }
        if (typeof frame.params?.updated_project === 'string' && frame.params.updated_project.trim()) {
          void saveSelectedProject(frame.params.updated_project.trim());
        }
        if (cachedProjectSummaries.length === 0) {
          discoverProjects(lastKnownContext.projects, lastKnownContext.folders, { force: true });
        }
        reply({ ok: true });
        void pushCanvasState();
      } else if (frame.method === 'plugin.call') {
        reply(
          await handleAction(frame.params?.method, frame.params?.params, frame.params?.session, {
            all_projects: frame.params?.all_projects,
            projects: frame.params?.projects,
            folders: frame.params?.folders,
          }),
        );
      } else if (frame.method === 'plugin.tool_call') {
        reply(
          await handleAction(frame.params?.tool, frame.params?.arguments, frame.params?.session, {
            all_projects: frame.params?.all_projects,
            projects: frame.params?.projects,
            folders: frame.params?.folders,
          }),
        );
      } else if (frame.method === 'plugin.card_action') {
        reply(await handleCardAction(frame.params));
      } else if (frame.method === 'plugin.hook') {
        reply(await handleHook(frame.params?.event, frame.params?.payload));
      } else if (frame.method === 'plugin.shutdown') {
        stopAllShares();
        reply({ ok: true });
        setTimeout(() => shutdownAndExit(), 30);
      } else {
        fail(new Error(`Unsupported RPC: ${frame.method}`));
      }
    } catch (err) {
      fail(err);
    } finally {
      inFlight -= 1;
      maybeExitOnEof();
    }
  });

  process.on('SIGTERM', shutdownAndExit);
  process.on('SIGINT', shutdownAndExit);
}

function isMainModule() {
  if (!process.argv[1]) return true;
  try {
    return fs.realpathSync(process.argv[1]) === fs.realpathSync(fileURLToPath(import.meta.url));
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
  discoverProjects,
  probeHttpHead,
  probeShareReady,
  serializeShare,
  setCachedConfig,
  setCachedProjectConfigs,
  setHostCall,
  shares,
  startLocalHttpServer,
  startVerification,
  stopShare,
  suggestPaths,
};
