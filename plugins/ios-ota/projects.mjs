import { spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

export function firstCommandToken(cmd) {
  const trimmed = String(cmd || '').trim();
  if (!trimmed) return '';
  const match = trimmed.match(/^(?:"([^"]+)"|'([^']+)'|(\S+))/);
  return (match && (match[1] || match[2] || match[3])) || '';
}

export function findIpaInProject(projectDir, { ipaRelPath = 'build/nsh/ios/Icebow.ipa', overridePath = '' } = {}) {
  const candidates = [];
  const tryCandidate = (p) => {
    if (!p) return;
    const abs = path.isAbsolute(p) ? p : path.join(projectDir, p);
    try {
      const resolved = fs.realpathSync(abs);
      const stat = fs.statSync(resolved);
      if (stat.isFile() && resolved.toLowerCase().endsWith('.ipa')) {
        candidates.push({ ipaPath: resolved, mtimeMs: stat.mtimeMs, sizeBytes: stat.size });
      }
    } catch {
      // Missing candidate.
    }
  };

  if (overridePath) tryCandidate(overridePath);
  tryCandidate(ipaRelPath);

  if (candidates.length === 0) {
    for (const relDir of ['build/nsh/ios', 'build/ios/ipa']) {
      const fullDir = path.join(projectDir, relDir);
      try {
        for (const name of fs.readdirSync(fullDir)) {
          if (name.toLowerCase().endsWith('.ipa')) {
            tryCandidate(path.join(fullDir, name));
          }
        }
      } catch {
        // Dir missing.
      }
    }
  }

  if (candidates.length === 0) return null;
  candidates.sort((a, b) => b.mtimeMs - a.mtimeMs);
  return candidates[0];
}

export function inspectProjectGit(projectDir) {
  const runGit = (args) => {
    try {
      const res = spawnSync('git', ['-C', projectDir, ...args], {
        stdio: ['ignore', 'pipe', 'ignore'],
        encoding: 'utf8',
        timeout: 1500,
      });
      if (res.status !== 0) return null;
      return String(res.stdout || '');
    } catch {
      return null;
    }
  };

  const headRaw = runGit(['rev-parse', 'HEAD']);
  if (!headRaw) {
    return {
      available: false,
      head: '',
      shortHead: '',
      branch: '',
      commitEpochMs: 0,
      dirty: false,
      dirtyCount: 0,
      dirtyHash: '',
      maxDirtyMtimeMs: 0,
    };
  }
  const head = headRaw.trim();
  const branch = (runGit(['rev-parse', '--abbrev-ref', 'HEAD']) || '').trim();
  const commitSec = Number((runGit(['log', '-1', '--format=%ct']) || '').trim());
  const commitEpochMs = Number.isFinite(commitSec) && commitSec > 0 ? commitSec * 1000 : 0;
  const porcelain = runGit(['status', '--porcelain=v1', '-uall']) || '';
  const lines = porcelain
    .split(/\r?\n/)
    .map((l) => l.trimEnd())
    .filter(Boolean);

  const hash = crypto.createHash('sha256');
  let maxDirtyMtimeMs = 0;
  let dirtyCount = 0;

  for (const line of lines) {
    const code = line.slice(0, 2);
    let rel = line.slice(3).trim();
    if (rel.includes(' -> ')) rel = rel.split(' -> ').pop().trim();
    if (rel.startsWith('"') && rel.endsWith('"')) rel = rel.slice(1, -1);
    const norm = rel.replace(/\\/g, '/');
    if (norm.startsWith('build/') || norm.startsWith('target/')) continue;
    dirtyCount += 1;
    let mtime = 0;
    let size = 0;
    try {
      const st = fs.statSync(path.join(projectDir, rel));
      mtime = Math.round(st.mtimeMs);
      size = st.size;
      if (st.mtimeMs > maxDirtyMtimeMs) maxDirtyMtimeMs = st.mtimeMs;
    } catch {
      // Deleted file.
    }
    hash.update(`${code}|${norm}|${size}|${mtime}\n`);
  }

  return {
    available: true,
    head,
    shortHead: head.slice(0, 8),
    branch,
    commitEpochMs,
    dirty: dirtyCount > 0,
    dirtyCount,
    dirtyHash: dirtyCount > 0 ? hash.digest('hex').slice(0, 16) : 'clean',
    maxDirtyMtimeMs,
  };
}

export function computeFreshness({ ipaPath, ipaMtimeMs, git, receipt, mode = 'debug' }) {
  if (!ipaPath || !ipaMtimeMs) {
    return { needsBuild: true, reason: 'No built .ipa found' };
  }
  const hasMatchingReceipt =
    receipt &&
    receipt.ipaPath === ipaPath &&
    Math.abs((receipt.ipaMtimeMs || 0) - ipaMtimeMs) <= 2000;

  if (hasMatchingReceipt) {
    if (receipt.mode && mode && receipt.mode !== mode) {
      return { needsBuild: true, reason: `Build mode changed (${receipt.mode} → ${mode})` };
    }
    if (git && git.available) {
      if (receipt.head && receipt.head !== git.head) {
        return { needsBuild: true, reason: `New commit (${git.shortHead})` };
      }
      if (receipt.dirtyHash && receipt.dirtyHash !== git.dirtyHash) {
        return { needsBuild: true, reason: 'Working tree changed since last build' };
      }
      const ref = git.branch ? `${git.branch}@${git.shortHead}` : git.shortHead;
      return { needsBuild: false, reason: `Up to date (${receipt.mode || mode} · ${ref})` };
    }
    return { needsBuild: false, reason: `Up to date (${receipt.mode || mode})` };
  }

  if (git && git.available) {
    if (git.maxDirtyMtimeMs && git.maxDirtyMtimeMs > ipaMtimeMs + 1000) {
      return { needsBuild: true, reason: 'Uncommitted edits are newer than .ipa' };
    }
    if (git.commitEpochMs && git.commitEpochMs > ipaMtimeMs + 1000) {
      return { needsBuild: true, reason: `Commit ${git.shortHead} is newer than .ipa` };
    }
    const ref = git.branch ? `${git.branch}@${git.shortHead}` : git.shortHead;
    return { needsBuild: false, reason: `Up to date with ${ref}` };
  }

  return { needsBuild: false, reason: 'Existing .ipa ready' };
}

export function projectHasBuildSupport(projectDir, buildCommand = '') {
  const token = firstCommandToken(buildCommand);
  if (token && (token.includes('/') || token.includes('\\'))) {
    const abs = path.isAbsolute(token) ? token : path.join(projectDir, token);
    try {
      if (fs.statSync(abs).isFile()) return true;
    } catch {
      // Missing configured script.
    }
  }
  for (const probe of ['scripts/run-ios.sh', 'ios/Runner.xcodeproj', 'ios/Runner.xcworkspace', 'nsh.json']) {
    try {
      if (fs.existsSync(path.join(projectDir, probe))) return true;
    } catch {
      // Ignore.
    }
  }
  return false;
}

export function scanProjects({
  ctxProjects = [],
  ctxFolders = [],
  allowedRoots = [],
  pluginDataDir = '',
  config = {},
  buildReceipts = {},
  inspectIpa,
}) {
  const seen = new Set();
  const candidates = [];
  const addCandidate = (rawPath, nameHint = '') => {
    if (typeof rawPath !== 'string' || !rawPath.trim()) return;
    let resolved;
    try {
      resolved = fs.realpathSync(rawPath.trim());
      if (!fs.statSync(resolved).isDirectory()) return;
    } catch {
      return;
    }
    if (path.basename(resolved) === 'worktrees' && !fs.existsSync(path.join(resolved, '.git'))) {
      return;
    }
    if (seen.has(resolved)) return;
    seen.add(resolved);
    candidates.push({ path: resolved, name: nameHint || path.basename(resolved) });
  };

  if (Array.isArray(ctxProjects)) {
    for (const p of ctxProjects) {
      if (p && typeof p === 'object' && typeof p.path === 'string') {
        addCandidate(p.path, typeof p.name === 'string' ? p.name : '');
      }
    }
  }
  if (Array.isArray(ctxFolders)) {
    for (const f of ctxFolders) addCandidate(f);
  }
  let resolvedDataDir = '';
  if (pluginDataDir) {
    try {
      resolvedDataDir = fs.realpathSync(pluginDataDir);
    } catch {
      resolvedDataDir = '';
    }
  }
  for (const root of allowedRoots) {
    if (resolvedDataDir && root === resolvedDataDir) continue;
    addCandidate(root);
  }

  const summaries = [];
  for (const cand of candidates) {
    const hasBuildScript = projectHasBuildSupport(cand.path, config.build_command);
    const foundIpa = findIpaInProject(cand.path, { ipaRelPath: config.ipa_rel_path });
    let ipaMeta = null;
    if (foundIpa && typeof inspectIpa === 'function') {
      try {
        ipaMeta = inspectIpa(foundIpa.ipaPath, foundIpa.sizeBytes);
      } catch {
        ipaMeta = null;
      }
    }
    const git = inspectProjectGit(cand.path);
    const receipt = buildReceipts[cand.path] || null;
    const debugFresh = computeFreshness({
      ipaPath: foundIpa?.ipaPath || '',
      ipaMtimeMs: foundIpa?.mtimeMs || 0,
      git,
      receipt,
      mode: 'debug',
    });
    const releaseFresh = computeFreshness({
      ipaPath: foundIpa?.ipaPath || '',
      ipaMtimeMs: foundIpa?.mtimeMs || 0,
      git,
      receipt,
      mode: 'release',
    });

    summaries.push({
      name: cand.name,
      path: cand.path,
      hasBuildScript,
      ipaPath: foundIpa?.ipaPath || '',
      ipaMtimeMs: foundIpa?.mtimeMs || 0,
      ipaSizeBytes: foundIpa?.sizeBytes || 0,
      appName: ipaMeta?.appName || '',
      bundleId: ipaMeta?.bundleId || '',
      shortVersion: ipaMeta?.shortVersion || '',
      buildNumber: ipaMeta?.buildNumber || '',
      branch: git.branch,
      shortHead: git.shortHead,
      dirty: git.dirty,
      dirtyCount: git.dirtyCount,
      needsBuild: debugFresh.needsBuild,
      freshnessReason: debugFresh.reason,
      needsBuildRelease: releaseFresh.needsBuild,
      freshnessReasonRelease: releaseFresh.reason,
      lastBuildMode: receipt?.mode || '',
    });
  }

  summaries.sort((a, b) => {
    const scoreA = (a.hasBuildScript ? 2 : 0) + (a.ipaPath ? 1 : 0);
    const scoreB = (b.hasBuildScript ? 2 : 0) + (b.ipaPath ? 1 : 0);
    if (scoreB !== scoreA) return scoreB - scoreA;
    return a.name.localeCompare(b.name);
  });

  return summaries;
}

export function resolveTargetProject(rawProject, rawIpa, projects, config = {}) {
  if (rawProject && String(rawProject).trim()) {
    const resolved = fs.realpathSync(String(rawProject).trim());
    const matched = projects.find((p) => p.path === resolved);
    if (matched) return matched;
    return {
      name: path.basename(resolved),
      path: resolved,
      hasBuildScript: projectHasBuildSupport(resolved, config.build_command),
      ipaPath: findIpaInProject(resolved, { ipaRelPath: config.ipa_rel_path, overridePath: rawIpa })?.ipaPath || '',
    };
  }
  if (rawIpa && String(rawIpa).trim()) {
    const ipaAbs = path.resolve(String(rawIpa).trim());
    const matched = projects.find((p) => ipaAbs === p.path || ipaAbs.startsWith(p.path + path.sep));
    if (matched) return matched;
  }
  if (projects.length > 0) return projects[0];
  throw new Error('No workspace project found. Add a project to Icebow or provide an explicit `project` path.');
}

export function escapeXml(raw) {
  return String(raw || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&apos;');
}

export function escapeHtml(raw) {
  return String(raw || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function formatBytes(bytes) {
  if (!Number.isFinite(bytes) || bytes < 1024) return `${bytes || 0} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function buildManifestPlist(meta, ipaUrl) {
  return [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">',
    '<plist version="1.0">',
    '<dict>',
    '  <key>items</key>',
    '  <array>',
    '    <dict>',
    '      <key>assets</key>',
    '      <array>',
    '        <dict>',
    '          <key>kind</key>',
    '          <string>software-package</string>',
    '          <key>url</key>',
    `          <string>${escapeXml(ipaUrl)}</string>`,
    '        </dict>',
    '      </array>',
    '      <key>metadata</key>',
    '      <dict>',
    '        <key>bundle-identifier</key>',
    `        <string>${escapeXml(meta.bundleId)}</string>`,
    '        <key>bundle-version</key>',
    `        <string>${escapeXml(meta.bundleVersion)}</string>`,
    '        <key>kind</key>',
    '        <string>software</string>',
    '        <key>title</key>',
    `        <string>${escapeXml(meta.appName)}</string>`,
    '      </dict>',
    '    </dict>',
    '  </array>',
    '</dict>',
    '</plist>',
    '',
  ].join('\n');
}

export function buildInstallPage(meta, manifestUrl, share) {
  const itmsUrl = `itms-services://?action=download-manifest&url=${encodeURIComponent(manifestUrl)}`;
  const versionLine =
    meta.buildNumber && meta.buildNumber !== meta.shortVersion
      ? `${meta.shortVersion} (${meta.buildNumber})`
      : meta.shortVersion;
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Install ${escapeHtml(meta.appName)}</title>
  <style>
    :root { color-scheme: light dark; }
    body {
      margin: 0;
      min-height: 100vh;
      display: flex;
      align-items: center;
      justify-content: center;
      padding: 24px;
      font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif;
      background: #f5f5f7;
      color: #1d1d1f;
    }
    @media (prefers-color-scheme: dark) {
      body { background: #111214; color: #f5f5f7; }
      .card { background: #1c1d21; border-color: #2c2e35; }
      .meta { color: #a1a1aa; }
      .note { background: #26282e; color: #d4d4d8; }
    }
    .card {
      width: 100%;
      max-width: 380px;
      background: #ffffff;
      border: 1px solid #e5e5ea;
      border-radius: 18px;
      padding: 24px;
      box-sizing: border-box;
      display: flex;
      flex-direction: column;
      gap: 14px;
    }
    h1 { margin: 0; font-size: 22px; line-height: 1.25; }
    .meta { font-size: 13px; color: #6e6e73; line-height: 1.5; word-break: break-word; }
    .btn {
      display: block;
      text-align: center;
      text-decoration: none;
      background: #0071e3;
      color: #ffffff;
      font-weight: 600;
      font-size: 16px;
      padding: 14px 18px;
      border-radius: 12px;
    }
    .note {
      font-size: 12.5px;
      line-height: 1.45;
      padding: 12px;
      border-radius: 10px;
      background: #f2f2f7;
      color: #3a3a3c;
    }
  </style>
</head>
<body>
  <main class="card">
    <h1>${escapeHtml(meta.appName)}</h1>
    <div class="meta">
      Version ${escapeHtml(versionLine)}<br>
      ${escapeHtml(meta.bundleId)}<br>
      ${escapeHtml(formatBytes(meta.sizeBytes))}
    </div>
    <a class="btn" href="${escapeHtml(itmsUrl)}">Install on this Device</a>
    <div class="note">
      Tap <strong>Install on this Device</strong> in Safari, confirm the iOS prompt, then return to the Home Screen.
      Development builds require Developer Mode and a provisioning profile containing this device's UDID.
      Link expires at ${escapeHtml(new Date(share.expiresAt).toLocaleTimeString())}.
    </div>
  </main>
</body>
</html>
`;
}
