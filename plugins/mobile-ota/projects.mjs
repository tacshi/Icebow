import { spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

import { formatBytes } from './inspect.mjs';

export const PLATFORMS = {
  ios: {
    id: 'ios',
    label: 'iOS',
    ext: '.ipa',
    debugKey: 'ios_build_command',
    releaseKey: 'ios_release_build_command',
    pathKey: 'ipa_rel_path',
    autoSearchDirs: ['build/nsh/ios', 'build/ios/ipa', 'build/ipa', 'build/export', 'build', 'dist', 'output'],
    scriptSearchDirs: ['scripts', 'bin', 'tools', 'ios', 'fastlane', 'ci', '.github/scripts'],
    discoveryRoots: ['build', 'dist', 'output', 'out', 'artifacts', 'exports'],
  },
  android: {
    id: 'android',
    label: 'Android',
    ext: '.apk',
    debugKey: 'android_build_command',
    releaseKey: 'android_release_build_command',
    pathKey: 'apk_rel_path',
    autoSearchDirs: [
      'build/nsh/android',
      'app/build/outputs/apk/debug',
      'app/build/outputs/apk/release',
      'app/build/outputs/apk',
      'android/app/build/outputs/apk/debug',
      'android/app/build/outputs/apk/release',
      'android/app/build/outputs/apk',
      'build/app/outputs/flutter-apk',
      'build/outputs/apk/debug',
      'build/outputs/apk/release',
      'build/outputs/apk',
      'build/android',
      'build/apk',
      'build',
      'dist',
      'output',
    ],
    scriptSearchDirs: ['scripts', 'bin', 'tools', 'android', 'fastlane', 'ci', '.github/scripts'],
    discoveryRoots: [
      'build',
      'app/build/outputs/apk',
      'android/app/build/outputs/apk',
      'dist',
      'output',
      'out',
      'artifacts',
      'exports',
    ],
  },
};

export function normalizePlatform(raw, fallback = 'ios') {
  const val = String(raw || '').trim().toLowerCase();
  if (val === 'ios' || val === 'android') return val;
  return fallback === 'android' ? 'android' : 'ios';
}

export function platformFromFile(rawPath) {
  const lower = String(rawPath || '').trim().toLowerCase();
  if (lower.endsWith('.ipa')) return 'ios';
  if (lower.endsWith('.apk')) return 'android';
  return '';
}

export function receiptKey(projectDir, platform) {
  return `${projectDir}::${normalizePlatform(platform)}`;
}

const ALL_SCRIPT_SEARCH_DIRS = ['scripts', 'bin', 'tools', 'ios', 'android', 'fastlane', 'ci', '.github/scripts'];
const SKIP_SCAN_DIRS = new Set([
  '.git',
  'node_modules',
  'target',
  'Pods',
  'DerivedData',
  '.build',
  '.gradle',
  '.idea',
  '.cxx',
  'intermediates',
  'tmp',
  'vendor',
  '.venv',
  '__pycache__',
  '.next',
  '.cache',
  '.cargo',
]);
const SCRIPT_EXTENSIONS = new Set([
  '.sh',
  '.bash',
  '.zsh',
  '.mjs',
  '.js',
  '.cjs',
  '.ts',
  '.py',
  '.rb',
  '.pl',
  '.bat',
  '.cmd',
  '.ps1',
  '.command',
]);
const BUILD_FILENAMES = new Set(['gradlew', 'gradlew.bat', 'makefile', 'fastfile', 'justfile', 'rakefile']);

function isWithinRoot(candidatePath, rootPath) {
  return candidatePath === rootPath || candidatePath.startsWith(rootPath + path.sep);
}

function toPosixPath(p) {
  return p.split(path.sep).join('/');
}

/**
 * The one true path of an existing file or folder, to compare with others. On Windows only the
 * system's own answer writes out short names (`C:\\Users\\RUNNER~1`), as the host's paths are.
 */
export function realPath(rawPath) {
  if (process.platform === 'win32') {
    try {
      return fs.realpathSync.native(rawPath);
    } catch {
      // Some drives cannot say; Node then follows the links itself, or tells why it cannot.
    }
  }
  return fs.realpathSync(rawPath);
}

export function stripWindowsVerbatimPrefix(rawPath) {
  const s = String(rawPath || '').trim();
  if (!s) return '';
  if (s.startsWith('\\\\?\\UNC\\') || s.startsWith('\\\\?\\unc\\')) {
    return `\\\\${s.slice(8)}`;
  }
  if (s.startsWith('\\\\?\\')) {
    return s.slice(4);
  }
  return s;
}

function safeRealpath(p) {
  const clean = stripWindowsVerbatimPrefix(p);
  if (!clean) return '';
  try {
    return realPath(clean);
  } catch {
    return '';
  }
}

function cleanStr(val) {
  return typeof val === 'string' ? val.trim() : '';
}

function isScriptFile(name, stat) {
  const lower = name.toLowerCase();
  const ext = path.extname(lower);
  if (SCRIPT_EXTENSIONS.has(ext) || BUILD_FILENAMES.has(lower)) return true;
  if (stat && stat.isFile() && (stat.mode & 0o111) !== 0 && !lower.endsWith('.ipa') && !lower.endsWith('.apk')) {
    return true;
  }
  return false;
}

function scoreScriptForPlatform(relPath, platform) {
  const isBuild = /(^|[/_.-])(build|run|release|archive|assemble|export|package|deploy|dist|ipa|apk|gradlew)([/_.-]|$)/i.test(
    relPath,
  );
  if (platform === 'android') {
    const strong = /(^|[/_.-])(android|apk|gradle|gradlew|flutter|fastlane|ota)([/_.-]|$)/i.test(relPath);
    const relevant = /(^|[/_.-])(android|apk|gradle|gradlew|flutter|fastlane|release|build|run|ota)([/_.-]|$)/i.test(
      relPath,
    );
    const otherOnly = /(^|[/_.-])(ios|ipa|xcode|testflight|simulator)([/_.-]|$)/i.test(relPath) && !strong;
    if (otherOnly) return -30;
    if (strong && isBuild) return 90;
    if (strong) return 55;
    if (relevant) return 30;
    return 0;
  }
  const strong = /(^|[/_.-])(ios|ipa|xcode|fastlane|testflight|ota)([/_.-]|$)/i.test(relPath);
  const relevant = /(^|[/_.-])(ios|ipa|xcode|archive|fastlane|release|build|run|testflight|ota)([/_.-]|$)/i.test(
    relPath,
  );
  const otherOnly = /(^|[/_.-])(android|apk|gradle|gradlew)([/_.-]|$)/i.test(relPath) && !strong;
  if (otherOnly) return -30;
  if (strong && isBuild) return 90;
  if (strong) return 55;
  if (relevant) return 30;
  return 0;
}

function collectProjectScripts(projectDir, platform, maxEntries = 260) {
  const results = [];
  const seen = new Set();
  let visited = 0;

  const visitDir = (dirAbs, relPrefix, maxDepth) => {
    if (visited >= maxEntries || maxDepth < 0) return;
    let entries;
    try {
      entries = fs.readdirSync(dirAbs, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (visited >= maxEntries) break;
      const name = entry.name;
      if (name === '.git') continue;
      if (name.startsWith('.') && relPrefix !== '.github') continue;
      const full = path.join(dirAbs, name);
      const rel = relPrefix ? `${relPrefix}/${name}` : name;
      visited += 1;

      if (entry.isDirectory()) {
        if (SKIP_SCAN_DIRS.has(name)) continue;
        if (maxDepth > 0) visitDir(full, rel, maxDepth - 1);
        continue;
      }
      if (!entry.isFile() && !entry.isSymbolicLink()) continue;
      let stat;
      try {
        const resolved = realPath(full);
        if (!isWithinRoot(resolved, projectDir)) continue;
        stat = fs.statSync(resolved);
      } catch {
        continue;
      }
      if (!stat.isFile() || !isScriptFile(name, stat) || seen.has(rel)) continue;
      seen.add(rel);
      results.push({ rel, name, executable: (stat.mode & 0o111) !== 0 });
    }
  };

  visitDir(projectDir, '', 0);
  const searchDirs = PLATFORMS[platform]?.scriptSearchDirs || ALL_SCRIPT_SEARCH_DIRS;
  for (const sub of searchDirs) {
    const resolved = safeRealpath(path.join(projectDir, sub));
    if (!resolved || !isWithinRoot(resolved, projectDir)) continue;
    try {
      if (!fs.statSync(resolved).isDirectory()) continue;
    } catch {
      continue;
    }
    visitDir(resolved, sub, 2);
  }
  return results;
}

function discoverProjectPackages(projectDir, platform, maxEntries = 420) {
  const spec = PLATFORMS[normalizePlatform(platform)];
  const ext = spec.ext;
  const results = [];
  const seen = new Set();
  let visited = 0;

  const walk = (dirAbs, relPrefix, depth) => {
    if (visited >= maxEntries || depth < 0) return;
    let entries;
    try {
      entries = fs.readdirSync(dirAbs, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (visited >= maxEntries) break;
      const name = entry.name;
      if (name === '.git' || name === 'node_modules' || name.startsWith('.')) continue;
      const full = path.join(dirAbs, name);
      const rel = relPrefix ? `${relPrefix}/${name}` : name;
      visited += 1;

      if (entry.isDirectory()) {
        if (SKIP_SCAN_DIRS.has(name)) continue;
        if (depth > 0) walk(full, rel, depth - 1);
        continue;
      }
      if (!name.toLowerCase().endsWith(ext)) continue;
      let resolved;
      let stat;
      try {
        resolved = realPath(full);
        if (!isWithinRoot(resolved, projectDir)) continue;
        stat = fs.statSync(resolved);
      } catch {
        continue;
      }
      if (!stat.isFile() || seen.has(rel)) continue;
      seen.add(rel);
      results.push({ rel, abs: resolved, mtimeMs: stat.mtimeMs, sizeBytes: stat.size });
    }
  };

  walk(projectDir, '', 0);
  for (const sub of spec.discoveryRoots) {
    const resolved = safeRealpath(path.join(projectDir, sub));
    if (!resolved || !isWithinRoot(resolved, projectDir)) continue;
    try {
      if (!fs.statSync(resolved).isDirectory()) continue;
    } catch {
      continue;
    }
    walk(resolved, sub, 5);
  }

  results.sort((a, b) => b.mtimeMs - a.mtimeMs);
  return results;
}

export function suggestPaths({
  projectDir = '',
  query = '',
  kind = 'command',
  platform = 'ios',
  allowedRoots = [],
  recentPackages = [],
  projects = [],
  limit = 12,
} = {}) {
  const plat = normalizePlatform(platform);
  const spec = PLATFORMS[plat];
  const ext = spec.ext;
  const pkgBadge = plat === 'android' ? 'apk' : 'ipa';

  const maxItems = Math.max(1, Math.min(30, Number(limit) || 12));
  const canonicalRoots = [];
  const rootSet = new Set();
  for (const raw of Array.isArray(allowedRoots) ? allowedRoots : []) {
    if (typeof raw !== 'string' || !raw.trim()) continue;
    const resolved = safeRealpath(raw.trim());
    if (!resolved || rootSet.has(resolved)) continue;
    rootSet.add(resolved);
    canonicalRoots.push(resolved);
  }

  const isAllowedPath = (absPath) =>
    canonicalRoots.length === 0 || canonicalRoots.some((root) => isWithinRoot(absPath, root));

  let canonicalProject = '';
  if (typeof projectDir === 'string' && projectDir.trim()) {
    const resolved = safeRealpath(projectDir.trim());
    if (resolved && isAllowedPath(resolved)) {
      try {
        if (fs.statSync(resolved).isDirectory()) canonicalProject = resolved;
      } catch {
        // Ignore unreadable project directory.
      }
    }
  }

  const byValue = new Map();
  const pushCandidate = (item) => {
    const existing = byValue.get(item.value);
    if (!existing || item.score > existing.score) byValue.set(item.value, item);
  };

  let normalizedKind = 'command';
  if (kind === 'package_relative' || kind === 'ipa_relative' || kind === 'apk_relative') {
    normalizedKind = 'package_relative';
  } else if (kind === 'package_absolute' || kind === 'ipa_absolute' || kind === 'apk_absolute') {
    normalizedKind = 'package_absolute';
  }
  const rawQuery = String(query || '').trim();

  if (normalizedKind === 'command' || normalizedKind === 'package_relative') {
    if (!canonicalProject) return [];
    const dotSlash = rawQuery.startsWith('./');
    const cleanQuery = (dotSlash ? rawQuery.slice(2) : rawQuery).replace(/\\/g, '/');
    if (cleanQuery.startsWith('/') || cleanQuery.split('/').includes('..')) return [];

    const formatRel = (rel) => (dotSlash ? `./${rel}` : rel);
    const queryLower = cleanQuery.toLowerCase();

    if (normalizedKind === 'command') {
      const scripts = collectProjectScripts(canonicalProject, plat);
      if (!cleanQuery) {
        for (const s of scripts) {
          let score = 100 + scoreScriptForPlatform(s.rel, plat);
          if (s.executable) score += 20;
          if (s.rel.startsWith('scripts/')) score += 15;
          pushCandidate({ value: formatRel(s.rel), label: formatRel(s.rel), kind: 'script', isDir: false, score });
        }
        for (const sub of spec.scriptSearchDirs) {
          const resolved = safeRealpath(path.join(canonicalProject, sub));
          if (!resolved || !isWithinRoot(resolved, canonicalProject)) continue;
          try {
            if (!fs.statSync(resolved).isDirectory()) continue;
          } catch {
            continue;
          }
          const relDir = `${sub}/`;
          pushCandidate({
            value: formatRel(relDir),
            label: formatRel(relDir),
            kind: 'dir',
            isDir: true,
            score: sub === 'scripts' ? 115 : 85,
          });
        }
      } else {
        const slashIdx = cleanQuery.lastIndexOf('/');
        const dirPart = slashIdx >= 0 ? cleanQuery.slice(0, slashIdx) : '';
        const namePart = slashIdx >= 0 ? cleanQuery.slice(slashIdx + 1) : cleanQuery;
        const nameLower = namePart.toLowerCase();
        const baseDir = dirPart ? path.join(canonicalProject, dirPart) : canonicalProject;
        const resolvedBase = safeRealpath(baseDir);

        if (resolvedBase && isWithinRoot(resolvedBase, canonicalProject)) {
          try {
            const entries = fs.readdirSync(resolvedBase, { withFileTypes: true });
            for (const entry of entries) {
              const name = entry.name;
              if (name === '.git') continue;
              if (name.startsWith('.') && !namePart.startsWith('.')) continue;
              const entryLower = name.toLowerCase();
              const starts = !nameLower || entryLower.startsWith(nameLower);
              const contains = !starts && entryLower.includes(nameLower);
              if (!starts && !contains) continue;

              const resolvedEntry = safeRealpath(path.join(resolvedBase, name));
              if (!resolvedEntry || !isWithinRoot(resolvedEntry, canonicalProject)) continue;
              let stat;
              try {
                stat = fs.statSync(resolvedEntry);
              } catch {
                continue;
              }
              const isDir = stat.isDirectory();
              if (!isDir && !stat.isFile()) continue;
              const rel = dirPart ? `${dirPart}/${name}${isDir ? '/' : ''}` : `${name}${isDir ? '/' : ''}`;
              const scriptLike = !isDir && isScriptFile(name, stat);

              let score = starts ? 140 : 80;
              if (nameLower && name.startsWith(namePart)) score += 10;
              if (isDir) {
                score += spec.scriptSearchDirs.includes(name) ? 65 : 20;
              } else if (scriptLike) {
                score += 28 + scoreScriptForPlatform(rel, plat);
                if ((stat.mode & 0o111) !== 0) score += 12;
              } else {
                score -= 15;
              }

              pushCandidate({
                value: formatRel(rel),
                label: formatRel(rel),
                kind: isDir ? 'dir' : scriptLike ? 'script' : 'file',
                isDir,
                score,
              });
            }
          } catch {
            // Unreadable directory.
          }
        }

        for (const s of scripts) {
          const relLower = s.rel.toLowerCase();
          const baseLower = s.name.toLowerCase();
          const relStarts = relLower.startsWith(queryLower);
          const baseStarts = baseLower.startsWith(queryLower);
          const relContains = !relStarts && !baseStarts && relLower.includes(queryLower);
          if (!relStarts && !baseStarts && !relContains) continue;

          let score = (relStarts ? 150 : baseStarts ? 135 : 95) + scoreScriptForPlatform(s.rel, plat);
          if (s.executable) score += 12;
          pushCandidate({ value: formatRel(s.rel), label: formatRel(s.rel), kind: 'script', isDir: false, score });
        }
      }
    } else {
      const discovered = discoverProjectPackages(canonicalProject, plat);
      if (!cleanQuery) {
        for (const pkg of discovered) {
          pushCandidate({
            value: formatRel(pkg.rel),
            label: formatRel(pkg.rel),
            kind: pkgBadge,
            isDir: false,
            detail: formatBytes(pkg.sizeBytes),
            score: 200,
          });
        }
        for (const sub of spec.discoveryRoots) {
          const resolved = safeRealpath(path.join(canonicalProject, sub));
          if (!resolved || !isWithinRoot(resolved, canonicalProject)) continue;
          try {
            if (!fs.statSync(resolved).isDirectory()) continue;
          } catch {
            continue;
          }
          const relDir = `${sub}/`;
          pushCandidate({
            value: formatRel(relDir),
            label: formatRel(relDir),
            kind: 'dir',
            isDir: true,
            score: sub === 'build' ? 120 : 95,
          });
        }
      } else {
        const slashIdx = cleanQuery.lastIndexOf('/');
        const dirPart = slashIdx >= 0 ? cleanQuery.slice(0, slashIdx) : '';
        const namePart = slashIdx >= 0 ? cleanQuery.slice(slashIdx + 1) : cleanQuery;
        const nameLower = namePart.toLowerCase();
        const baseDir = dirPart ? path.join(canonicalProject, dirPart) : canonicalProject;
        const resolvedBase = safeRealpath(baseDir);

        if (resolvedBase && isWithinRoot(resolvedBase, canonicalProject)) {
          try {
            const entries = fs.readdirSync(resolvedBase, { withFileTypes: true });
            for (const entry of entries) {
              const name = entry.name;
              if (name === '.git' || SKIP_SCAN_DIRS.has(name)) continue;
              if (name.startsWith('.') && !namePart.startsWith('.')) continue;
              const entryLower = name.toLowerCase();
              const starts = !nameLower || entryLower.startsWith(nameLower);
              const contains = !starts && entryLower.includes(nameLower);
              if (!starts && !contains) continue;

              const resolvedEntry = safeRealpath(path.join(resolvedBase, name));
              if (!resolvedEntry || !isWithinRoot(resolvedEntry, canonicalProject)) continue;
              let stat;
              try {
                stat = fs.statSync(resolvedEntry);
              } catch {
                continue;
              }
              const isDir = stat.isDirectory();
              const isMatch = stat.isFile() && entryLower.endsWith(ext);
              if (!isDir && !isMatch) continue;
              const rel = dirPart ? `${dirPart}/${name}${isDir ? '/' : ''}` : `${name}${isDir ? '/' : ''}`;

              let score = starts ? 140 : 85;
              if (isMatch) score += 60;
              else if (spec.discoveryRoots.includes(name)) score += 25;

              pushCandidate({
                value: formatRel(rel),
                label: formatRel(rel),
                kind: isDir ? 'dir' : pkgBadge,
                isDir,
                detail: isMatch ? formatBytes(stat.size) : undefined,
                score,
              });
            }
          } catch {
            // Unreadable directory.
          }
        }

        for (const pkg of discovered) {
          const relLower = pkg.rel.toLowerCase();
          const baseLower = path.basename(pkg.rel).toLowerCase();
          const relStarts = relLower.startsWith(queryLower);
          const baseStarts = baseLower.startsWith(queryLower);
          const relContains = !relStarts && !baseStarts && relLower.includes(queryLower);
          if (!relStarts && !baseStarts && !relContains) continue;

          pushCandidate({
            value: formatRel(pkg.rel),
            label: formatRel(pkg.rel),
            kind: pkgBadge,
            isDir: false,
            detail: formatBytes(pkg.sizeBytes),
            score: relStarts ? 210 : baseStarts ? 190 : 155,
          });
        }
      }
    }
  } else {
    // package_absolute: suggest both .ipa and .apk, prioritizing the active platform
    const knownPkgs = new Map();
    const addKnownPkg = (rawAbs, detail = '', boost = 0) => {
      if (typeof rawAbs !== 'string' || !rawAbs.trim()) return;
      const resolved = safeRealpath(rawAbs.trim());
      if (!resolved || !isAllowedPath(resolved)) return;
      const p = platformFromFile(resolved);
      if (!p) return;
      let stat;
      try {
        stat = fs.statSync(resolved);
      } catch {
        return;
      }
      if (!stat.isFile()) return;
      const posix = toPosixPath(resolved);
      const totalBoost = boost + (p === plat ? 15 : 0);
      const prev = knownPkgs.get(posix);
      if (!prev || totalBoost > prev.boost) {
        knownPkgs.set(posix, {
          abs: posix,
          kind: p === 'android' ? 'apk' : 'ipa',
          detail: detail || formatBytes(stat.size),
          boost: totalBoost,
        });
      }
    };

    for (const item of Array.isArray(recentPackages) ? recentPackages : []) {
      const file = item && (item.file || item.ipa || item.apk);
      if (typeof file === 'string') {
        addKnownPkg(file, item.sizeBytes ? formatBytes(item.sizeBytes) : '', 20);
      }
    }
    const knownProjectDirs = new Set();
    for (const proj of Array.isArray(projects) ? projects : []) {
      if (proj && typeof proj.path === 'string') {
        const resolvedProj = safeRealpath(proj.path);
        if (resolvedProj && isAllowedPath(resolvedProj)) knownProjectDirs.add(toPosixPath(resolvedProj));
      }
      for (const p of ['ios', 'android']) {
        const sub = proj && proj[p];
        if (sub && typeof sub.artifactPath === 'string' && sub.artifactPath) {
          addKnownPkg(sub.artifactPath, sub.artifactSizeBytes ? formatBytes(sub.artifactSizeBytes) : '', 15);
        }
      }
    }
    if (canonicalProject) {
      knownProjectDirs.add(toPosixPath(canonicalProject));
      for (const p of ['ios', 'android']) {
        for (const pkg of discoverProjectPackages(canonicalProject, p)) {
          addKnownPkg(pkg.abs, formatBytes(pkg.sizeBytes), 10);
        }
      }
    }
    for (const root of canonicalRoots) knownProjectDirs.add(toPosixPath(root));

    const normalizedQuery = rawQuery.replace(/\\/g, '/');
    const queryLower = normalizedQuery.toLowerCase();
    const isAbsPathQuery = normalizedQuery.startsWith('/') || /^[a-zA-Z]:\//.test(normalizedQuery);

    if (!rawQuery || !isAbsPathQuery) {
      for (const pkg of knownPkgs.values()) {
        const lower = pkg.abs.toLowerCase();
        const baseLower = path.basename(pkg.abs).toLowerCase();
        if (queryLower && !lower.includes(queryLower)) continue;
        const score = (!queryLower ? 200 : baseLower.startsWith(queryLower) ? 220 : 180) + pkg.boost;
        pushCandidate({ value: pkg.abs, label: pkg.abs, kind: pkg.kind, isDir: false, detail: pkg.detail, score });
      }
      for (const dir of knownProjectDirs) {
        const dirWithSlash = dir.endsWith('/') ? dir : `${dir}/`;
        if (queryLower && !dirWithSlash.toLowerCase().includes(queryLower)) continue;
        pushCandidate({ value: dirWithSlash, label: dirWithSlash, kind: 'dir', isDir: true, score: 100 });
      }
    } else {
      if (normalizedQuery.split('/').includes('..')) return [];
      const slashIdx = normalizedQuery.lastIndexOf('/');
      let dirPart = normalizedQuery.slice(0, slashIdx) || '/';
      if (/^[a-zA-Z]:$/.test(dirPart)) dirPart = `${dirPart}/`;
      const namePart = normalizedQuery.slice(slashIdx + 1);
      const nameLower = namePart.toLowerCase();
      const resolvedDir = safeRealpath(dirPart);

      if (resolvedDir && isAllowedPath(resolvedDir)) {
        try {
          const entries = fs.readdirSync(resolvedDir, { withFileTypes: true });
          for (const entry of entries) {
            const name = entry.name;
            if (name === '.git' || SKIP_SCAN_DIRS.has(name)) continue;
            if (name.startsWith('.') && !namePart.startsWith('.')) continue;
            const entryLower = name.toLowerCase();
            const starts = !nameLower || entryLower.startsWith(nameLower);
            const contains = !starts && entryLower.includes(nameLower);
            if (!starts && !contains) continue;

            const resolvedEntry = safeRealpath(path.join(resolvedDir, name));
            if (!resolvedEntry || !isAllowedPath(resolvedEntry)) continue;
            let stat;
            try {
              stat = fs.statSync(resolvedEntry);
            } catch {
              continue;
            }
            const isDir = stat.isDirectory();
            const filePlat = stat.isFile() ? platformFromFile(entryLower) : '';
            if (!isDir && !filePlat) continue;
            const value = `${toPosixPath(resolvedEntry)}${isDir ? '/' : ''}`;

            pushCandidate({
              value,
              label: value,
              kind: isDir ? 'dir' : filePlat === 'android' ? 'apk' : 'ipa',
              isDir,
              detail: filePlat ? formatBytes(stat.size) : undefined,
              score: (starts ? 150 : 95) + (filePlat ? 60 + (filePlat === plat ? 15 : 0) : 10),
            });
          }
        } catch {
          // Unreadable directory.
        }
      } else {
        for (const dir of knownProjectDirs) {
          const dirWithSlash = dir.endsWith('/') ? dir : `${dir}/`;
          if (dirWithSlash.toLowerCase().startsWith(queryLower)) {
            pushCandidate({ value: dirWithSlash, label: dirWithSlash, kind: 'dir', isDir: true, score: 120 });
          }
        }
      }

      for (const pkg of knownPkgs.values()) {
        const lower = pkg.abs.toLowerCase();
        const starts = lower.startsWith(queryLower);
        const contains = !starts && lower.includes(queryLower);
        if (!starts && !contains) continue;
        pushCandidate({
          value: pkg.abs,
          label: pkg.abs,
          kind: pkg.kind,
          isDir: false,
          detail: pkg.detail,
          score: (starts ? 215 : 170) + pkg.boost,
        });
      }
    }
  }

  return Array.from(byValue.values())
    .sort((a, b) => {
      if (b.score !== a.score) return b.score - a.score;
      const depthA = a.value.split('/').length;
      const depthB = b.value.split('/').length;
      if (depthA !== depthB) return depthA - depthB;
      return a.value.localeCompare(b.value);
    })
    .slice(0, maxItems)
    .map(({ score: _score, ...rest }) => rest);
}

export function resolveWorktreeMainRepo(projectDir) {
  try {
    const dotGit = path.join(projectDir, '.git');
    const st = fs.statSync(dotGit);
    if (!st.isFile() || st.size > 4096) return '';
    const raw = fs.readFileSync(dotGit, 'utf8');
    const line = raw
      .split(/\r?\n/)
      .map((l) => l.trim())
      .find((l) => l.startsWith('gitdir:'));
    if (!line) return '';
    const rawGitDir = stripWindowsVerbatimPrefix(line.slice('gitdir:'.length).trim());
    if (!rawGitDir) return '';
    const resolvedGitDir = realPath(path.isAbsolute(rawGitDir) ? rawGitDir : path.join(projectDir, rawGitDir));
    const worktreesDir = path.dirname(resolvedGitDir);
    if (path.basename(worktreesDir) !== 'worktrees') return '';
    const commonGitDir = path.dirname(worktreesDir);
    if (path.basename(commonGitDir) !== '.git') return '';
    return realPath(path.dirname(commonGitDir));
  } catch {
    return '';
  }
}

export function resolveProjectPlatformSettings(projectDir, platform, { config = {}, projectConfigs = {} } = {}) {
  const spec = PLATFORMS[normalizePlatform(platform)];
  const map = projectConfigs && typeof projectConfigs === 'object' ? projectConfigs : {};
  const ownRaw = map[projectDir] && typeof map[projectDir] === 'object' ? map[projectDir] : {};
  const own = {
    build_command: cleanStr(ownRaw[spec.debugKey]),
    release_build_command: cleanStr(ownRaw[spec.releaseKey]),
    output_rel_path: cleanStr(ownRaw[spec.pathKey]),
  };

  const mainRepo = resolveWorktreeMainRepo(projectDir);
  const inheritedRaw =
    mainRepo && mainRepo !== projectDir && map[mainRepo] && typeof map[mainRepo] === 'object' ? map[mainRepo] : {};
  const inherited = {
    build_command: cleanStr(inheritedRaw[spec.debugKey]),
    release_build_command: cleanStr(inheritedRaw[spec.releaseKey]),
    output_rel_path: cleanStr(inheritedRaw[spec.pathKey]),
  };

  const globalCfg = {
    build_command: cleanStr(config?.[spec.debugKey]),
    release_build_command: cleanStr(config?.[spec.releaseKey]),
    output_rel_path: cleanStr(config?.[spec.pathKey]),
  };

  const pick = (key) => own[key] || inherited[key] || globalCfg[key] || '';
  const buildCommand = pick('build_command');
  const releaseBuildCommand = pick('release_build_command');
  const outputRelPath = pick('output_rel_path');

  const hasOwn = Boolean(own.build_command || own.release_build_command || own.output_rel_path);
  const hasInherited = Boolean(inherited.build_command || inherited.release_build_command || inherited.output_rel_path);
  const hasGlobal = Boolean(globalCfg.build_command || globalCfg.release_build_command || globalCfg.output_rel_path);

  let source = 'none';
  if (hasOwn) source = 'project';
  else if (hasInherited) source = 'worktree';
  else if (hasGlobal) source = 'global';

  return {
    buildCommand,
    releaseBuildCommand,
    outputRelPath,
    source,
    inheritedFrom: hasInherited ? mainRepo : '',
    own,
  };
}

function candidatePenalty(filePath, platform, mode = '') {
  const normalized = filePath.replace(/\\/g, '/').toLowerCase();
  const base = path.basename(filePath).toLowerCase();
  let penalty = 0;
  if (platform === 'android') {
    if (base.includes('androidtest') || base.includes('-test.apk')) penalty += 10;
    if (base.includes('unsigned')) penalty += 1;
  }
  if (mode === 'release') {
    if (normalized.includes('/debug/') || base.includes('debug')) penalty += 4;
  } else if (mode === 'debug') {
    if (normalized.includes('/release/') || base.includes('release')) penalty += 4;
  }
  return penalty;
}

export function findPackageInProject(
  projectDir,
  platform,
  { outputRelPath = '', overridePath = '', mode = '', minMtimeMs = 0 } = {},
) {
  const plat = normalizePlatform(platform);
  const spec = PLATFORMS[plat];
  const ext = spec.ext;
  const candidates = [];
  const seen = new Set();

  const collectDir = (dirAbs, depth) => {
    let entries;
    try {
      entries = fs.readdirSync(dirAbs, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const name = entry.name;
      if (name.startsWith('.') || SKIP_SCAN_DIRS.has(name)) continue;
      const full = path.join(dirAbs, name);
      if (entry.isDirectory()) {
        if (depth > 0) collectDir(full, depth - 1);
        continue;
      }
      if (!name.toLowerCase().endsWith(ext)) continue;
      try {
        const r = realPath(full);
        if (seen.has(r)) continue;
        const s = fs.statSync(r);
        if (s.isFile()) {
          seen.add(r);
          candidates.push({ filePath: r, mtimeMs: s.mtimeMs, sizeBytes: s.size });
        }
      } catch {
        // Ignore unreadable entry.
      }
    }
  };

  const tryCandidate = (p, maxDepth = 2) => {
    if (!p) return;
    const abs = path.isAbsolute(p) ? p : path.join(projectDir, p);
    try {
      const resolved = realPath(abs);
      const stat = fs.statSync(resolved);
      if (stat.isFile() && resolved.toLowerCase().endsWith(ext)) {
        if (!seen.has(resolved)) {
          seen.add(resolved);
          candidates.push({ filePath: resolved, mtimeMs: stat.mtimeMs, sizeBytes: stat.size });
        }
      } else if (stat.isDirectory()) {
        collectDir(resolved, maxDepth);
      }
    } catch {
      // Missing candidate.
    }
  };

  if (overridePath) tryCandidate(overridePath, 2);
  if (outputRelPath) tryCandidate(outputRelPath, 2);

  if (candidates.length === 0) {
    for (const relDir of spec.autoSearchDirs) {
      tryCandidate(relDir, relDir === 'build' ? 1 : 2);
    }
  }

  if (candidates.length === 0) return null;
  let pool = candidates;
  if (minMtimeMs > 0) {
    const fresh = candidates.filter((c) => c.mtimeMs >= minMtimeMs);
    if (fresh.length > 0) {
      pool = fresh;
    } else if (!overridePath && !outputRelPath) {
      return null;
    }
  }
  const wantMode = mode === 'release' ? 'release' : mode === 'debug' ? 'debug' : '';
  pool.sort((a, b) => {
    const penDiff = candidatePenalty(a.filePath, plat, wantMode) - candidatePenalty(b.filePath, plat, wantMode);
    if (penDiff !== 0) return penDiff;
    return b.mtimeMs - a.mtimeMs;
  });
  return pool[0];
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
  const porcelain = runGit(['-c', 'core.quotePath=false', 'status', '--porcelain=v1', '-z', '-uall']) || '';
  const entries = porcelain.split('\0').filter(Boolean);

  const hash = crypto.createHash('sha256');
  let maxDirtyMtimeMs = 0;
  let dirtyCount = 0;

  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i];
    if (entry.length < 4) continue;
    const code = entry.slice(0, 2);
    let rel = entry.slice(3);
    // In `-z` format, renames/copies (`R`/`C`) emit the destination path first followed by the source path in the next NUL record.
    if (code[0] === 'R' || code[0] === 'C' || code[1] === 'R' || code[1] === 'C') {
      i += 1;
    }
    const norm = rel.replace(/\\/g, '/');
    if (
      norm.startsWith('build/') ||
      norm.startsWith('target/') ||
      norm.startsWith('.gradle/') ||
      norm.startsWith('app/build/') ||
      norm.startsWith('android/app/build/')
    ) {
      continue;
    }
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

export function computeFreshness({ filePath, fileMtimeMs, git, receipt, mode = 'debug', platform = 'ios' }) {
  const ext = PLATFORMS[normalizePlatform(platform)].ext;
  if (!filePath || !fileMtimeMs) {
    return { needsBuild: true, reason: `No built ${ext} found` };
  }
  const hasMatchingReceipt =
    receipt && receipt.filePath === filePath && Math.abs((receipt.fileMtimeMs || 0) - fileMtimeMs) <= 2000;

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
    if (git.maxDirtyMtimeMs && git.maxDirtyMtimeMs > fileMtimeMs + 1000) {
      return { needsBuild: true, reason: `Uncommitted edits are newer than ${ext}` };
    }
    if (git.commitEpochMs && git.commitEpochMs > fileMtimeMs + 1000) {
      return { needsBuild: true, reason: `Commit ${git.shortHead} is newer than ${ext}` };
    }
    const ref = git.branch ? `${git.branch}@${git.shortHead}` : git.shortHead;
    return { needsBuild: false, reason: `Up to date with ${ref}` };
  }

  return { needsBuild: false, reason: `Existing ${ext} ready` };
}

function buildPlatformSummary(projectDir, platform, { config, projectConfigs, buildReceipts, git, inspectPackage }) {
  const settings = resolveProjectPlatformSettings(projectDir, platform, { config, projectConfigs });
  const hasBuildScript = Boolean(settings.buildCommand || settings.releaseBuildCommand);
  const foundDebug = findPackageInProject(projectDir, platform, {
    outputRelPath: settings.outputRelPath,
    mode: 'debug',
  });
  const foundRelease = findPackageInProject(projectDir, platform, {
    outputRelPath: settings.outputRelPath,
    mode: 'release',
  });
  const found = foundDebug || foundRelease;
  let meta = null;
  if (found && typeof inspectPackage === 'function') {
    try {
      meta = inspectPackage(found.filePath, found.sizeBytes);
    } catch {
      meta = null;
    }
  }
  const receipt = buildReceipts[receiptKey(projectDir, platform)] || null;
  const debugFresh = computeFreshness({
    filePath: foundDebug?.filePath || '',
    fileMtimeMs: foundDebug?.mtimeMs || 0,
    git,
    receipt,
    mode: 'debug',
    platform,
  });
  const releaseFresh = computeFreshness({
    filePath: foundRelease?.filePath || '',
    fileMtimeMs: foundRelease?.mtimeMs || 0,
    git,
    receipt,
    mode: 'release',
    platform,
  });
  const suggestedScripts = suggestPaths({
    projectDir,
    query: '',
    kind: 'command',
    platform,
    allowedRoots: [projectDir],
    limit: 8,
  }).map(({ value, kind, isDir }) => ({ value, kind, isDir }));
  const suggestedArtifacts = suggestPaths({
    projectDir,
    query: '',
    kind: 'package_relative',
    platform,
    allowedRoots: [projectDir],
    limit: 4,
  }).map(({ value, kind, isDir, detail }) => (detail ? { value, kind, isDir, detail } : { value, kind, isDir }));

  return {
    hasBuildScript,
    hasDebugCommand: Boolean(settings.buildCommand),
    hasReleaseCommand: Boolean(settings.releaseBuildCommand),
    buildCommand: settings.buildCommand,
    releaseBuildCommand: settings.releaseBuildCommand,
    outputRelPath: settings.outputRelPath,
    configSource: settings.source,
    configInheritedFrom: settings.inheritedFrom,
    ownConfig: settings.own,
    artifactPath: found?.filePath || '',
    artifactMtimeMs: found?.mtimeMs || 0,
    artifactSizeBytes: found?.sizeBytes || 0,
    appName: meta?.appName || '',
    identifier: meta?.identifier || '',
    versionName: meta?.versionName || '',
    versionCode: meta?.versionCode || '',
    abis: meta?.abis || [],
    signed: meta ? meta.signed : true,
    needsBuild: debugFresh.needsBuild,
    freshnessReason: debugFresh.reason,
    needsBuildRelease: releaseFresh.needsBuild,
    freshnessReasonRelease: releaseFresh.reason,
    lastBuildMode: receipt?.mode || '',
    suggestedScripts,
    suggestedArtifacts,
  };
}

function projectSortScore(p) {
  const iosScore = (p.ios?.hasBuildScript ? 2 : 0) + (p.ios?.artifactPath ? 1 : 0);
  const androidScore = (p.android?.hasBuildScript ? 2 : 0) + (p.android?.artifactPath ? 1 : 0);
  return iosScore + androidScore;
}

export function scanProjects({
  ctxProjects = [],
  ctxFolders = [],
  allowedRoots = [],
  pluginDataDir = '',
  config = {},
  projectConfigs = {},
  buildReceipts = {},
  inspectPackage,
}) {
  const seen = new Set();
  const candidates = [];
  const addCandidate = (rawPath, nameHint = '') => {
    const clean = stripWindowsVerbatimPrefix(rawPath);
    if (!clean) return;
    let resolved;
    try {
      resolved = realPath(clean);
      if (!fs.statSync(resolved).isDirectory()) return;
    } catch {
      return;
    }
    if (path.basename(resolved) === 'worktrees' && !fs.existsSync(path.join(resolved, '.git'))) return;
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
  const resolvedDataDir = pluginDataDir ? safeRealpath(pluginDataDir) : '';
  for (const root of allowedRoots) {
    if (resolvedDataDir && root === resolvedDataDir) continue;
    addCandidate(root);
  }

  const summaries = [];
  for (const cand of candidates) {
    const git = inspectProjectGit(cand.path);
    const ios = buildPlatformSummary(cand.path, 'ios', {
      config,
      projectConfigs,
      buildReceipts,
      git,
      inspectPackage,
    });
    const android = buildPlatformSummary(cand.path, 'android', {
      config,
      projectConfigs,
      buildReceipts,
      git,
      inspectPackage,
    });
    summaries.push({
      name: cand.name,
      path: cand.path,
      branch: git.branch,
      shortHead: git.shortHead,
      dirty: git.dirty,
      dirtyCount: git.dirtyCount,
      ios,
      android,
    });
  }

  summaries.sort((a, b) => {
    const diff = projectSortScore(b) - projectSortScore(a);
    return diff !== 0 ? diff : a.name.localeCompare(b.name);
  });

  return summaries;
}

export function refreshProjectSummariesConfig(
  summaries,
  { config = {}, projectConfigs = {}, buildReceipts = {}, inspectPackage } = {},
) {
  if (!Array.isArray(summaries)) return [];
  const next = summaries.map((proj) => {
    if (!proj || !proj.path) return proj;
    const git = inspectProjectGit(proj.path);
    const updated = { ...proj };
    for (const plat of ['ios', 'android']) {
      const prev = proj[plat] || {};
      const settings = resolveProjectPlatformSettings(proj.path, plat, { config, projectConfigs });
      const hasBuildScript = Boolean(settings.buildCommand || settings.releaseBuildCommand);
      const nextSub = {
        ...prev,
        hasBuildScript,
        hasDebugCommand: Boolean(settings.buildCommand),
        hasReleaseCommand: Boolean(settings.releaseBuildCommand),
        buildCommand: settings.buildCommand,
        releaseBuildCommand: settings.releaseBuildCommand,
        outputRelPath: settings.outputRelPath,
        configSource: settings.source,
        configInheritedFrom: settings.inheritedFrom,
        ownConfig: settings.own,
      };
      if ((prev.outputRelPath || '') !== (settings.outputRelPath || '')) {
        const foundDebug = findPackageInProject(proj.path, plat, {
          outputRelPath: settings.outputRelPath,
          mode: 'debug',
        });
        const foundRelease = findPackageInProject(proj.path, plat, {
          outputRelPath: settings.outputRelPath,
          mode: 'release',
        });
        const found = foundDebug || foundRelease;
        let meta = null;
        if (found && typeof inspectPackage === 'function') {
          try {
            meta = inspectPackage(found.filePath, found.sizeBytes);
          } catch {
            meta = null;
          }
        }
        const receipt = buildReceipts[receiptKey(proj.path, plat)] || null;
        const debugFresh = computeFreshness({
          filePath: foundDebug?.filePath || '',
          fileMtimeMs: foundDebug?.mtimeMs || 0,
          git,
          receipt,
          mode: 'debug',
          platform: plat,
        });
        const releaseFresh = computeFreshness({
          filePath: foundRelease?.filePath || '',
          fileMtimeMs: foundRelease?.mtimeMs || 0,
          git,
          receipt,
          mode: 'release',
          platform: plat,
        });
        nextSub.artifactPath = found?.filePath || '';
        nextSub.artifactMtimeMs = found?.mtimeMs || 0;
        nextSub.artifactSizeBytes = found?.sizeBytes || 0;
        nextSub.appName = meta?.appName || '';
        nextSub.identifier = meta?.identifier || '';
        nextSub.versionName = meta?.versionName || '';
        nextSub.versionCode = meta?.versionCode || '';
        nextSub.abis = meta?.abis || [];
        nextSub.signed = meta ? meta.signed : true;
        nextSub.needsBuild = debugFresh.needsBuild;
        nextSub.freshnessReason = debugFresh.reason;
        nextSub.needsBuildRelease = releaseFresh.needsBuild;
        nextSub.freshnessReasonRelease = releaseFresh.reason;
      }
      updated[plat] = nextSub;
    }
    return updated;
  });

  next.sort((a, b) => {
    const diff = projectSortScore(b) - projectSortScore(a);
    return diff !== 0 ? diff : a.name.localeCompare(b.name);
  });
  return next;
}

export function resolveTargetProject(
  rawProject,
  rawFile,
  projects,
  config = {},
  projectConfigs = {},
  preferredProject = '',
  { allowedRoots = [], buildReceipts = {}, inspectPackage } = {},
) {
  if (rawProject && String(rawProject).trim()) {
    const input = stripWindowsVerbatimPrefix(rawProject);
    let resolved;
    try {
      resolved = realPath(input);
    } catch {
      throw new Error(`Project folder does not exist: ${input}`);
    }
    let stat;
    try {
      stat = fs.statSync(resolved);
    } catch {
      stat = null;
    }
    if (!stat || !stat.isDirectory()) {
      throw new Error(`Project path is not a directory: ${resolved}`);
    }
    const matched = projects.find((p) => p.path === resolved);
    if (matched) return matched;
    if (Array.isArray(allowedRoots) && allowedRoots.length > 0) {
      const allowed = allowedRoots.some((root) => resolved === root || resolved.startsWith(root + path.sep));
      if (!allowed) {
        throw new Error(`Access denied: ${resolved} is outside the permitted workspace folders.`);
      }
    }
    const git = inspectProjectGit(resolved);
    return {
      name: path.basename(resolved),
      path: resolved,
      branch: git.branch,
      shortHead: git.shortHead,
      dirty: git.dirty,
      dirtyCount: git.dirtyCount,
      ios: buildPlatformSummary(resolved, 'ios', { config, projectConfigs, buildReceipts, git, inspectPackage }),
      android: buildPlatformSummary(resolved, 'android', { config, projectConfigs, buildReceipts, git, inspectPackage }),
    };
  }
  if (rawFile && String(rawFile).trim()) {
    const fileAbs = path.resolve(String(rawFile).trim());
    const matched = projects.find((p) => fileAbs === p.path || fileAbs.startsWith(p.path + path.sep));
    if (matched) return matched;
  }
  if (preferredProject && String(preferredProject).trim()) {
    const pref = safeRealpath(String(preferredProject).trim()) || String(preferredProject).trim();
    const matched = projects.find((p) => p.path === pref);
    if (matched) return matched;
  }
  if (projects.length > 0) return projects[0];
  throw new Error('No workspace project found. Add a project to Icebow or provide an explicit `project` path.');
}
