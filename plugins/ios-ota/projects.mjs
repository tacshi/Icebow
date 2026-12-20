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

const AUTO_IPA_SEARCH_DIRS = ['build/nsh/ios', 'build/ios/ipa', 'build/ipa', 'build/export', 'build', 'dist', 'output'];
const SCRIPT_SEARCH_DIRS = ['scripts', 'bin', 'tools', 'ios', 'fastlane', 'ci', '.github/scripts'];
const IPA_DISCOVERY_ROOTS = ['build', 'dist', 'output', 'out', 'artifacts', 'exports'];
const SKIP_SCAN_DIRS = new Set([
  '.git',
  'node_modules',
  'target',
  'Pods',
  'DerivedData',
  '.build',
  'vendor',
  '.venv',
  '__pycache__',
  '.next',
  '.cache',
  '.cargo',
]);
const SCRIPT_EXTENSIONS = new Set(['.sh', '.bash', '.zsh', '.mjs', '.js', '.cjs', '.ts', '.py', '.rb', '.pl', '.command']);
const BUILD_FILENAMES = new Set(['makefile', 'fastfile', 'justfile', 'rakefile']);

function isWithinRoot(candidatePath, rootPath) {
  return candidatePath === rootPath || candidatePath.startsWith(rootPath + path.sep);
}

function toPosixPath(p) {
  return p.split(path.sep).join('/');
}

function isScriptFile(name, stat) {
  const lower = name.toLowerCase();
  const ext = path.extname(lower);
  if (SCRIPT_EXTENSIONS.has(ext) || BUILD_FILENAMES.has(lower)) return true;
  if (stat && stat.isFile() && (stat.mode & 0o111) !== 0 && !lower.endsWith('.ipa')) return true;
  return false;
}

function isIosRelevantPath(relPath) {
  return /(^|[/_.-])(ios|ipa|xcode|archive|fastlane|release|build|run|testflight|ota)([/_.-]|$)/i.test(relPath);
}

function isStrongIosPath(relPath) {
  return /(^|[/_.-])(ios|ipa|xcode|fastlane|testflight|ota)([/_.-]|$)/i.test(relPath);
}

function isBuildActionPath(relPath) {
  return /(^|[/_.-])(build|run|release|archive|export|package|deploy|dist|ipa)([/_.-]|$)/i.test(relPath);
}

function safeRealpath(p) {
  try {
    return fs.realpathSync(p);
  } catch {
    return '';
  }
}

function collectProjectScripts(projectDir, maxEntries = 260) {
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
        if (maxDepth > 0) {
          visitDir(full, rel, maxDepth - 1);
        }
        continue;
      }
      if (!entry.isFile() && !entry.isSymbolicLink()) continue;
      let stat;
      try {
        const resolved = fs.realpathSync(full);
        if (!isWithinRoot(resolved, projectDir)) continue;
        stat = fs.statSync(resolved);
      } catch {
        continue;
      }
      if (!stat.isFile()) continue;
      if (!isScriptFile(name, stat)) continue;
      if (seen.has(rel)) continue;
      seen.add(rel);
      const executable = (stat.mode & 0o111) !== 0;
      results.push({ rel, name, executable });
    }
  };

  // Root-level scripts / Makefiles.
  visitDir(projectDir, '', 0);
  // Common script directories (up to 2 levels deep).
  for (const sub of SCRIPT_SEARCH_DIRS) {
    const abs = path.join(projectDir, sub);
    const resolved = safeRealpath(abs);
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

function discoverProjectIpas(projectDir, maxEntries = 360) {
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
      if (name === '.git' || name === 'node_modules') continue;
      if (name.startsWith('.')) continue;
      const full = path.join(dirAbs, name);
      const rel = relPrefix ? `${relPrefix}/${name}` : name;
      visited += 1;

      if (entry.isDirectory()) {
        if (SKIP_SCAN_DIRS.has(name)) continue;
        if (depth > 0) walk(full, rel, depth - 1);
        continue;
      }
      if (!name.toLowerCase().endsWith('.ipa')) continue;
      let resolved;
      let stat;
      try {
        resolved = fs.realpathSync(full);
        if (!isWithinRoot(resolved, projectDir)) continue;
        stat = fs.statSync(resolved);
      } catch {
        continue;
      }
      if (!stat.isFile()) continue;
      if (seen.has(rel)) continue;
      seen.add(rel);
      results.push({ rel, abs: resolved, mtimeMs: stat.mtimeMs, sizeBytes: stat.size });
    }
  };

  // Root-level .ipa files.
  walk(projectDir, '', 0);
  // Common build/output roots (depth up to 4 to reach build/nsh/ios/*.ipa).
  for (const sub of IPA_DISCOVERY_ROOTS) {
    const abs = path.join(projectDir, sub);
    const resolved = safeRealpath(abs);
    if (!resolved || !isWithinRoot(resolved, projectDir)) continue;
    try {
      if (!fs.statSync(resolved).isDirectory()) continue;
    } catch {
      continue;
    }
    walk(resolved, sub, 4);
  }

  results.sort((a, b) => b.mtimeMs - a.mtimeMs);
  return results;
}

export function suggestPaths({
  projectDir = '',
  query = '',
  kind = 'command',
  allowedRoots = [],
  recentIpas = [],
  projects = [],
  limit = 12,
} = {}) {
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
        if (fs.statSync(resolved).isDirectory()) {
          canonicalProject = resolved;
        }
      } catch {
        // Ignore unreadable project directory.
      }
    }
  }

  const byValue = new Map();
  const pushCandidate = (item) => {
    const existing = byValue.get(item.value);
    if (!existing || item.score > existing.score) {
      byValue.set(item.value, item);
    }
  };

  const normalizedKind = kind === 'ipa_relative' || kind === 'ipa_absolute' ? kind : 'command';
  const rawQuery = String(query || '').trim();

  if (normalizedKind === 'command' || normalizedKind === 'ipa_relative') {
    if (!canonicalProject) return [];
    const dotSlash = rawQuery.startsWith('./');
    const cleanQuery = (dotSlash ? rawQuery.slice(2) : rawQuery).replace(/\\/g, '/');
    if (cleanQuery.startsWith('/')) return [];
    const segments = cleanQuery.split('/');
    if (segments.includes('..')) return [];

    const formatRel = (rel) => (dotSlash ? `./${rel}` : rel);
    const queryLower = cleanQuery.toLowerCase();

    if (normalizedKind === 'command') {
      const scripts = collectProjectScripts(canonicalProject);

      if (!cleanQuery) {
        for (const s of scripts) {
          let score = 100;
          if (isStrongIosPath(s.rel) && isBuildActionPath(s.rel)) score += 90;
          else if (isStrongIosPath(s.rel)) score += 55;
          else if (isIosRelevantPath(s.rel)) score += 30;
          if (s.executable) score += 20;
          if (s.rel.startsWith('scripts/')) score += 15;
          pushCandidate({
            value: formatRel(s.rel),
            label: formatRel(s.rel),
            kind: 'script',
            isDir: false,
            score,
          });
        }
        for (const sub of SCRIPT_SEARCH_DIRS) {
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

              const full = path.join(resolvedBase, name);
              const resolvedEntry = safeRealpath(full);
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
                score += SCRIPT_SEARCH_DIRS.includes(name) ? 65 : 20;
              } else if (scriptLike) {
                score += 28;
                if ((stat.mode & 0o111) !== 0) score += 12;
                if (isStrongIosPath(rel) && isBuildActionPath(rel)) score += 80;
                else if (isStrongIosPath(rel)) score += 45;
                else if (isIosRelevantPath(rel)) score += 20;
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

        // Also surface matching scripts inside common script folders (e.g. typing `scrip` or `run-ios`
        // immediately suggests `scripts/run-ios.sh`).
        for (const s of scripts) {
          const relLower = s.rel.toLowerCase();
          const baseLower = s.name.toLowerCase();
          const relStarts = relLower.startsWith(queryLower);
          const baseStarts = baseLower.startsWith(queryLower);
          const relContains = !relStarts && !baseStarts && relLower.includes(queryLower);
          if (!relStarts && !baseStarts && !relContains) continue;

          let score = relStarts ? 150 : baseStarts ? 135 : 95;
          if (isStrongIosPath(s.rel) && isBuildActionPath(s.rel)) score += 80;
          else if (isStrongIosPath(s.rel)) score += 45;
          else if (isIosRelevantPath(s.rel)) score += 20;
          if (s.executable) score += 12;
          pushCandidate({
            value: formatRel(s.rel),
            label: formatRel(s.rel),
            kind: 'script',
            isDir: false,
            score,
          });
        }
      }
    } else {
      // kind === 'ipa_relative'
      const discovered = discoverProjectIpas(canonicalProject);

      if (!cleanQuery) {
        for (const ipa of discovered) {
          pushCandidate({
            value: formatRel(ipa.rel),
            label: formatRel(ipa.rel),
            kind: 'ipa',
            isDir: false,
            detail: formatBytes(ipa.sizeBytes),
            score: 200,
          });
        }
        for (const sub of IPA_DISCOVERY_ROOTS) {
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

              const full = path.join(resolvedBase, name);
              const resolvedEntry = safeRealpath(full);
              if (!resolvedEntry || !isWithinRoot(resolvedEntry, canonicalProject)) continue;
              let stat;
              try {
                stat = fs.statSync(resolvedEntry);
              } catch {
                continue;
              }
              const isDir = stat.isDirectory();
              const isIpa = stat.isFile() && entryLower.endsWith('.ipa');
              if (!isDir && !isIpa) continue;
              const rel = dirPart ? `${dirPart}/${name}${isDir ? '/' : ''}` : `${name}${isDir ? '/' : ''}`;

              let score = starts ? 140 : 85;
              if (isIpa) score += 60;
              else if (IPA_DISCOVERY_ROOTS.includes(name)) score += 25;

              pushCandidate({
                value: formatRel(rel),
                label: formatRel(rel),
                kind: isDir ? 'dir' : 'ipa',
                isDir,
                detail: isIpa ? formatBytes(stat.size) : undefined,
                score,
              });
            }
          } catch {
            // Unreadable directory.
          }
        }

        for (const ipa of discovered) {
          const relLower = ipa.rel.toLowerCase();
          const baseLower = path.basename(ipa.rel).toLowerCase();
          const relStarts = relLower.startsWith(queryLower);
          const baseStarts = baseLower.startsWith(queryLower);
          const relContains = !relStarts && !baseStarts && relLower.includes(queryLower);
          if (!relStarts && !baseStarts && !relContains) continue;

          pushCandidate({
            value: formatRel(ipa.rel),
            label: formatRel(ipa.rel),
            kind: 'ipa',
            isDir: false,
            detail: formatBytes(ipa.sizeBytes),
            score: relStarts ? 210 : baseStarts ? 190 : 155,
          });
        }
      }
    }
  } else {
    // kind === 'ipa_absolute'
    const knownIpas = new Map();
    const addKnownIpa = (rawAbs, detail = '', boost = 0) => {
      if (typeof rawAbs !== 'string' || !rawAbs.trim()) return;
      const resolved = safeRealpath(rawAbs.trim());
      if (!resolved || !isAllowedPath(resolved)) return;
      if (!resolved.toLowerCase().endsWith('.ipa')) return;
      let stat;
      try {
        stat = fs.statSync(resolved);
      } catch {
        return;
      }
      if (!stat.isFile()) return;
      const posix = toPosixPath(resolved);
      const prev = knownIpas.get(posix);
      if (!prev || boost > prev.boost) {
        knownIpas.set(posix, { abs: posix, detail: detail || formatBytes(stat.size), boost });
      }
    };

    for (const item of Array.isArray(recentIpas) ? recentIpas : []) {
      if (item && typeof item.ipa === 'string') {
        addKnownIpa(item.ipa, item.sizeBytes ? formatBytes(item.sizeBytes) : '', 20);
      }
    }
    const knownProjectDirs = new Set();
    for (const proj of Array.isArray(projects) ? projects : []) {
      if (proj && typeof proj.path === 'string') {
        const resolvedProj = safeRealpath(proj.path);
        if (resolvedProj && isAllowedPath(resolvedProj)) {
          knownProjectDirs.add(toPosixPath(resolvedProj));
        }
      }
      if (proj && typeof proj.ipaPath === 'string') {
        addKnownIpa(proj.ipaPath, proj.ipaSizeBytes ? formatBytes(proj.ipaSizeBytes) : '', 15);
      }
    }
    if (canonicalProject) {
      knownProjectDirs.add(toPosixPath(canonicalProject));
      for (const ipa of discoverProjectIpas(canonicalProject)) {
        addKnownIpa(ipa.abs, formatBytes(ipa.sizeBytes), 10);
      }
    }
    for (const root of canonicalRoots) {
      knownProjectDirs.add(toPosixPath(root));
    }

    const queryLower = rawQuery.toLowerCase();

    if (!rawQuery || !rawQuery.startsWith('/')) {
      for (const ipa of knownIpas.values()) {
        const lower = ipa.abs.toLowerCase();
        const baseLower = path.basename(ipa.abs).toLowerCase();
        if (queryLower && !lower.includes(queryLower)) continue;
        const score = (!queryLower ? 200 : baseLower.startsWith(queryLower) ? 220 : 180) + ipa.boost;
        pushCandidate({
          value: ipa.abs,
          label: ipa.abs,
          kind: 'ipa',
          isDir: false,
          detail: ipa.detail,
          score,
        });
      }
      for (const dir of knownProjectDirs) {
        const dirWithSlash = dir.endsWith('/') ? dir : `${dir}/`;
        if (queryLower && !dirWithSlash.toLowerCase().includes(queryLower)) continue;
        pushCandidate({
          value: dirWithSlash,
          label: dirWithSlash,
          kind: 'dir',
          isDir: true,
          score: 100,
        });
      }
    } else {
      const normalized = rawQuery.replace(/\\/g, '/');
      if (normalized.split('/').includes('..')) return [];
      const slashIdx = normalized.lastIndexOf('/');
      const dirPart = normalized.slice(0, slashIdx) || '/';
      const namePart = normalized.slice(slashIdx + 1);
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

            const full = path.join(resolvedDir, name);
            const resolvedEntry = safeRealpath(full);
            if (!resolvedEntry || !isAllowedPath(resolvedEntry)) continue;
            let stat;
            try {
              stat = fs.statSync(resolvedEntry);
            } catch {
              continue;
            }
            const isDir = stat.isDirectory();
            const isIpa = stat.isFile() && entryLower.endsWith('.ipa');
            if (!isDir && !isIpa) continue;
            const value = `${toPosixPath(resolvedEntry)}${isDir ? '/' : ''}`;

            pushCandidate({
              value,
              label: value,
              kind: isDir ? 'dir' : 'ipa',
              isDir,
              detail: isIpa ? formatBytes(stat.size) : undefined,
              score: (starts ? 150 : 95) + (isIpa ? 60 : 10),
            });
          }
        } catch {
          // Unreadable directory.
        }
      } else {
        // Above allowed roots: only reveal known workspace folders / known IPAs that start with the typed prefix.
        for (const dir of knownProjectDirs) {
          const dirWithSlash = dir.endsWith('/') ? dir : `${dir}/`;
          if (dirWithSlash.toLowerCase().startsWith(queryLower)) {
            pushCandidate({
              value: dirWithSlash,
              label: dirWithSlash,
              kind: 'dir',
              isDir: true,
              score: 120,
            });
          }
        }
      }

      for (const ipa of knownIpas.values()) {
        const lower = ipa.abs.toLowerCase();
        const starts = lower.startsWith(queryLower);
        const contains = !starts && lower.includes(queryLower);
        if (!starts && !contains) continue;
        pushCandidate({
          value: ipa.abs,
          label: ipa.abs,
          kind: 'ipa',
          isDir: false,
          detail: ipa.detail,
          score: (starts ? 215 : 170) + ipa.boost,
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
    const rawGitDir = line.slice('gitdir:'.length).trim();
    if (!rawGitDir) return '';
    const resolvedGitDir = fs.realpathSync(path.isAbsolute(rawGitDir) ? rawGitDir : path.join(projectDir, rawGitDir));
    const worktreesDir = path.dirname(resolvedGitDir);
    if (path.basename(worktreesDir) !== 'worktrees') return '';
    const commonGitDir = path.dirname(worktreesDir);
    if (path.basename(commonGitDir) !== '.git') return '';
    return fs.realpathSync(path.dirname(commonGitDir));
  } catch {
    return '';
  }
}

function cleanStr(val) {
  return typeof val === 'string' ? val.trim() : '';
}

export function resolveProjectSettings(projectDir, { config = {}, projectConfigs = {} } = {}) {
  const map = projectConfigs && typeof projectConfigs === 'object' ? projectConfigs : {};
  const ownRaw = map[projectDir] && typeof map[projectDir] === 'object' ? map[projectDir] : {};
  const own = {
    build_command: cleanStr(ownRaw.build_command),
    release_build_command: cleanStr(ownRaw.release_build_command),
    ipa_rel_path: cleanStr(ownRaw.ipa_rel_path),
  };

  const mainRepo = resolveWorktreeMainRepo(projectDir);
  const inheritedRaw =
    mainRepo && mainRepo !== projectDir && map[mainRepo] && typeof map[mainRepo] === 'object' ? map[mainRepo] : {};
  const inherited = {
    build_command: cleanStr(inheritedRaw.build_command),
    release_build_command: cleanStr(inheritedRaw.release_build_command),
    ipa_rel_path: cleanStr(inheritedRaw.ipa_rel_path),
  };

  const globalCfg = {
    build_command: cleanStr(config?.build_command),
    release_build_command: cleanStr(config?.release_build_command),
    ipa_rel_path: cleanStr(config?.ipa_rel_path),
  };

  const pick = (key) => own[key] || inherited[key] || globalCfg[key] || '';
  const buildCommand = pick('build_command');
  const releaseBuildCommand = pick('release_build_command');
  const ipaRelPath = pick('ipa_rel_path');

  const hasOwn = Boolean(own.build_command || own.release_build_command || own.ipa_rel_path);
  const hasInherited = Boolean(inherited.build_command || inherited.release_build_command || inherited.ipa_rel_path);
  const hasGlobal = Boolean(globalCfg.build_command || globalCfg.release_build_command || globalCfg.ipa_rel_path);

  let source = 'none';
  if (hasOwn) source = 'project';
  else if (hasInherited) source = 'worktree';
  else if (hasGlobal) source = 'global';

  return {
    buildCommand,
    releaseBuildCommand,
    ipaRelPath,
    source,
    inheritedFrom: hasInherited ? mainRepo : '',
    own,
  };
}

export function findIpaInProject(projectDir, { ipaRelPath = '', overridePath = '' } = {}) {
  const candidates = [];
  const tryCandidate = (p) => {
    if (!p) return;
    const abs = path.isAbsolute(p) ? p : path.join(projectDir, p);
    try {
      const resolved = fs.realpathSync(abs);
      const stat = fs.statSync(resolved);
      if (stat.isFile() && resolved.toLowerCase().endsWith('.ipa')) {
        candidates.push({ ipaPath: resolved, mtimeMs: stat.mtimeMs, sizeBytes: stat.size });
      } else if (stat.isDirectory()) {
        for (const name of fs.readdirSync(resolved)) {
          if (name.toLowerCase().endsWith('.ipa')) {
            const full = path.join(resolved, name);
            try {
              const r = fs.realpathSync(full);
              const s = fs.statSync(r);
              if (s.isFile()) candidates.push({ ipaPath: r, mtimeMs: s.mtimeMs, sizeBytes: s.size });
            } catch {
              // Ignore unreadable entry.
            }
          }
        }
      }
    } catch {
      // Missing candidate.
    }
  };

  if (overridePath) tryCandidate(overridePath);
  if (ipaRelPath) tryCandidate(ipaRelPath);

  if (candidates.length === 0) {
    for (const relDir of AUTO_IPA_SEARCH_DIRS) {
      tryCandidate(relDir);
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

export function projectHasBuildSupport(_projectDir, buildCommand = '', releaseBuildCommand = '') {
  return Boolean(cleanStr(buildCommand) || cleanStr(releaseBuildCommand));
}

export function scanProjects({
  ctxProjects = [],
  ctxFolders = [],
  allowedRoots = [],
  pluginDataDir = '',
  config = {},
  projectConfigs = {},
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
    const settings = resolveProjectSettings(cand.path, { config, projectConfigs });
    const hasBuildScript = projectHasBuildSupport(cand.path, settings.buildCommand, settings.releaseBuildCommand);
    const foundIpa = findIpaInProject(cand.path, { ipaRelPath: settings.ipaRelPath });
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

    const suggestedScripts = suggestPaths({
      projectDir: cand.path,
      query: '',
      kind: 'command',
      allowedRoots: [cand.path],
      limit: 8,
    }).map(({ value, kind, isDir }) => ({ value, kind, isDir }));
    const suggestedIpas = suggestPaths({
      projectDir: cand.path,
      query: '',
      kind: 'ipa_relative',
      allowedRoots: [cand.path],
      limit: 4,
    }).map(({ value, kind, isDir, detail }) => (detail ? { value, kind, isDir, detail } : { value, kind, isDir }));

    summaries.push({
      name: cand.name,
      path: cand.path,
      hasBuildScript,
      hasDebugCommand: Boolean(settings.buildCommand),
      hasReleaseCommand: Boolean(settings.releaseBuildCommand),
      buildCommand: settings.buildCommand,
      releaseBuildCommand: settings.releaseBuildCommand,
      ipaRelPath: settings.ipaRelPath,
      configSource: settings.source,
      configInheritedFrom: settings.inheritedFrom,
      ownConfig: settings.own,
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
      suggestedScripts,
      suggestedIpas,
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

export function refreshProjectSummariesConfig(
  summaries,
  { config = {}, projectConfigs = {}, buildReceipts = {}, inspectIpa } = {},
) {
  if (!Array.isArray(summaries)) return [];
  const next = summaries.map((proj) => {
    if (!proj || !proj.path) return proj;
    const settings = resolveProjectSettings(proj.path, { config, projectConfigs });
    const hasBuildScript = projectHasBuildSupport(proj.path, settings.buildCommand, settings.releaseBuildCommand);
    const updated = {
      ...proj,
      hasBuildScript,
      hasDebugCommand: Boolean(settings.buildCommand),
      hasReleaseCommand: Boolean(settings.releaseBuildCommand),
      buildCommand: settings.buildCommand,
      releaseBuildCommand: settings.releaseBuildCommand,
      ipaRelPath: settings.ipaRelPath,
      configSource: settings.source,
      configInheritedFrom: settings.inheritedFrom,
      ownConfig: settings.own,
    };
    if ((proj.ipaRelPath || '') !== (settings.ipaRelPath || '')) {
      const foundIpa = findIpaInProject(proj.path, { ipaRelPath: settings.ipaRelPath });
      let ipaMeta = null;
      if (foundIpa && typeof inspectIpa === 'function') {
        try {
          ipaMeta = inspectIpa(foundIpa.ipaPath, foundIpa.sizeBytes);
        } catch {
          ipaMeta = null;
        }
      }
      const git = inspectProjectGit(proj.path);
      const receipt = buildReceipts[proj.path] || null;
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
      updated.ipaPath = foundIpa?.ipaPath || '';
      updated.ipaMtimeMs = foundIpa?.mtimeMs || 0;
      updated.ipaSizeBytes = foundIpa?.sizeBytes || 0;
      updated.appName = ipaMeta?.appName || '';
      updated.bundleId = ipaMeta?.bundleId || '';
      updated.shortVersion = ipaMeta?.shortVersion || '';
      updated.buildNumber = ipaMeta?.buildNumber || '';
      updated.needsBuild = debugFresh.needsBuild;
      updated.freshnessReason = debugFresh.reason;
      updated.needsBuildRelease = releaseFresh.needsBuild;
      updated.freshnessReasonRelease = releaseFresh.reason;
    }
    return updated;
  });

  next.sort((a, b) => {
    const scoreA = (a.hasBuildScript ? 2 : 0) + (a.ipaPath ? 1 : 0);
    const scoreB = (b.hasBuildScript ? 2 : 0) + (b.ipaPath ? 1 : 0);
    if (scoreB !== scoreA) return scoreB - scoreA;
    return a.name.localeCompare(b.name);
  });

  return next;
}

export function resolveTargetProject(
  rawProject,
  rawIpa,
  projects,
  config = {},
  projectConfigs = {},
  preferredProject = '',
) {
  if (rawProject && String(rawProject).trim()) {
    const resolved = fs.realpathSync(String(rawProject).trim());
    const matched = projects.find((p) => p.path === resolved);
    if (matched) return matched;
    const settings = resolveProjectSettings(resolved, { config, projectConfigs });
    return {
      name: path.basename(resolved),
      path: resolved,
      hasBuildScript: projectHasBuildSupport(resolved, settings.buildCommand, settings.releaseBuildCommand),
      hasDebugCommand: Boolean(settings.buildCommand),
      hasReleaseCommand: Boolean(settings.releaseBuildCommand),
      buildCommand: settings.buildCommand,
      releaseBuildCommand: settings.releaseBuildCommand,
      ipaRelPath: settings.ipaRelPath,
      configSource: settings.source,
      configInheritedFrom: settings.inheritedFrom,
      ownConfig: settings.own,
      ipaPath: findIpaInProject(resolved, { ipaRelPath: settings.ipaRelPath, overridePath: rawIpa })?.ipaPath || '',
    };
  }
  if (rawIpa && String(rawIpa).trim()) {
    const ipaAbs = path.resolve(String(rawIpa).trim());
    const matched = projects.find((p) => ipaAbs === p.path || ipaAbs.startsWith(p.path + path.sep));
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
