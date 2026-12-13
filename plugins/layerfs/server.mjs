import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';

const STATE_KEY = 'swarm_state_v1';
const DEFAULT_LEASE_SECS = 600;
const MAX_TASKS = 80;
const MAX_SYNCS = 25;

let nextRpcId = 1;
const pendingHostCalls = new Map();
let cachedConfig = {
  layerfs_root: '',
  default_machine: 'docker',
  default_store: 'alton',
  default_sandbox: 'work',
  postgres_url: '',
  auto_inject_instructions: false,
  block_undelivered_teardown: false,
};

function hostCall(method, params) {
  return new Promise((resolve, reject) => {
    const id = nextRpcId++;
    pendingHostCalls.set(id, { resolve, reject });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
}

async function refreshConfig() {
  try {
    const res = await hostCall('config.get', {});
    if (res?.config && typeof res.config === 'object') {
      cachedConfig = { ...cachedConfig, ...res.config };
    }
  } catch {
    // Keep defaults when host config is unavailable.
  }
  return cachedConfig;
}

async function hasPgPassword() {
  try {
    const res = await hostCall('secrets.get', { key: 'LAYERFS_PG_PASSWORD' });
    return Boolean(typeof res?.value === 'string' && res.value.trim());
  } catch {
    return false;
  }
}

function sanitizeSlug(raw, fallback = 'app') {
  const cleaned = String(raw || '')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, '-')
    .replace(/^-+|-+$/g, '');
  return cleaned || fallback;
}

function callerFor(agent, session, explicit) {
  const override = String(explicit || '').trim();
  if (override) return override.replace(/[^a-zA-Z0-9_.-]/g, '_');
  const rawAgent = String(agent || 'agent')
    .trim()
    .toLowerCase()
    .replace(/-agent-acp$|-acp$/g, '')
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '');
  const prefix = rawAgent === 'claude' ? 'claude_code' : rawAgent || 'agent';
  const sess = String(session || 'host').replace(/[^a-zA-Z0-9_.-]/g, '_');
  return `${prefix}_${sess}`;
}

function allowedWorkspaceRoots() {
  const roots = [];
  try {
    const parsed = JSON.parse(process.env.ALTON_WORKSPACE_ROOTS || '[]');
    if (Array.isArray(parsed)) {
      for (const item of parsed) {
        if (typeof item === 'string' && item.trim()) roots.push(item.trim());
      }
    }
  } catch {
    // Ignore malformed env.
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

function primaryWorkspaceFolder(explicitFolders) {
  if (Array.isArray(explicitFolders)) {
    for (const f of explicitFolders) {
      if (typeof f === 'string' && f.trim()) {
        try {
          if (fs.statSync(f).isDirectory()) return f;
        } catch {
          // Ignore missing folder.
        }
      }
    }
  }
  const roots = allowedWorkspaceRoots();
  for (const r of roots) {
    if (fs.existsSync(path.join(r, '.git'))) return r;
  }
  return roots[0] || '';
}

function detectProjectProfile(folder) {
  if (!folder) return 'generic';
  try {
    if (fs.existsSync(path.join(folder, 'Cargo.toml'))) return 'rust';
    if (fs.existsSync(path.join(folder, 'package.json'))) return 'node';
    if (fs.existsSync(path.join(folder, 'pyproject.toml')) || fs.existsSync(path.join(folder, 'requirements.txt'))) {
      return 'python';
    }
  } catch {
    // Fallback to generic.
  }
  return 'generic';
}

function folderHasLayerfsRecord(folder) {
  if (!folder) return false;
  for (const guide of ['AGENTS.md', 'CLAUDE.md']) {
    try {
      const full = path.join(folder, guide);
      if (fs.existsSync(full) && fs.statSync(full).isFile()) {
        const text = fs.readFileSync(full, 'utf8');
        if (/^##+\s+LayerFS\b/im.test(text)) return true;
      }
    } catch {
      // Ignore unreadable guide.
    }
  }
  return false;
}

function defaultProjectId(folder, overrideProject) {
  const raw = String(overrideProject || '').trim();
  if (raw.includes('/')) return raw;
  const store = sanitizeSlug(cachedConfig.default_store || 'alton', 'alton');
  const repoName = raw
    ? sanitizeSlug(raw, 'repo')
    : sanitizeSlug(folder ? path.basename(folder) : 'repo', 'repo');
  return `${store}/${repoName}`;
}

function hasBinary(bin) {
  const probe = process.platform === 'win32' ? 'where' : 'which';
  const res = spawnSync(probe, [bin], { stdio: 'ignore', timeout: 1500 });
  return res.status === 0;
}

function probeLayerfsVersion() {
  if (!hasBinary('layerfs')) return null;
  try {
    const res = spawnSync('layerfs', ['--version', '--json'], {
      stdio: ['ignore', 'pipe', 'pipe'],
      timeout: 2000,
      encoding: 'utf8',
    });
    if (res.status === 0 && res.stdout) {
      try {
        return JSON.parse(res.stdout.trim());
      } catch {
        return { raw: res.stdout.trim() };
      }
    }
    const plain = spawnSync('layerfs', ['--version'], {
      stdio: ['ignore', 'pipe', 'ignore'],
      timeout: 1500,
      encoding: 'utf8',
    });
    if (plain.status === 0 && plain.stdout) {
      return { raw: plain.stdout.trim() };
    }
  } catch {
    // Ignore probe errors.
  }
  return null;
}

function resolveLayerfsRoot() {
  const configured = String(cachedConfig.layerfs_root || '').trim();
  if (configured) {
    if (configured.startsWith('~/')) return path.join(os.homedir(), configured.slice(2));
    return path.resolve(configured);
  }
  if (process.env.LAYERFS_ROOT && process.env.LAYERFS_ROOT.trim()) {
    return path.resolve(process.env.LAYERFS_ROOT.trim());
  }
  return path.join(os.homedir(), '.layerfs');
}

async function readSqliteUserVersion(dbPath) {
  try {
    const mod = await import('node:sqlite');
    if (!mod?.DatabaseSync) return null;
    const db = new mod.DatabaseSync(dbPath, { open: true, readOnly: true });
    try {
      const row = db.prepare('PRAGMA user_version').get();
      return row ? Number(Object.values(row)[0]) : null;
    } finally {
      db.close();
    }
  } catch {
    return null;
  }
}

function readTraceSummary(homeDir) {
  const tracePath = path.join(homeDir, 'trace', 'calls.jsonl');
  try {
    if (!fs.existsSync(tracePath)) return null;
    const stat = fs.statSync(tracePath);
    const readBytes = Math.min(stat.size, 128 * 1024);
    if (readBytes <= 0) return { calls: 0, refused: 0, medianMs: 0 };
    const fd = fs.openSync(tracePath, 'r');
    const buf = Buffer.alloc(readBytes);
    try {
      fs.readSync(fd, buf, 0, readBytes, stat.size - readBytes);
    } finally {
      fs.closeSync(fd);
    }
    const lines = buf.toString('utf8').split('\n').filter((l) => l.trim().startsWith('{'));
    const durations = [];
    let calls = 0;
    let refused = 0;
    for (const line of lines.slice(-200)) {
      try {
        const rec = JSON.parse(line);
        calls += 1;
        const outcome = String(rec.outcome ?? rec.status ?? '').toLowerCase();
        if (outcome.includes('refus') || outcome.includes('error') || rec.refused) refused += 1;
        const ms = Number(rec.duration_ms ?? rec.ms ?? rec.elapsed_ms);
        if (Number.isFinite(ms) && ms >= 0) durations.push(ms);
      } catch {
        // Ignore partial first line when reading tail window.
      }
    }
    durations.sort((a, b) => a - b);
    const medianMs = durations.length > 0 ? durations[Math.floor(durations.length / 2)] : 0;
    return { calls, refused, medianMs };
  } catch {
    return null;
  }
}

async function inspectLayerfsHome() {
  const root = resolveLayerfsRoot();
  const candidates = [root, path.join(root, 'home')];
  let homeDir = root;
  let initialized = false;
  for (const c of candidates) {
    try {
      if (fs.existsSync(path.join(c, 'layerfs.json'))) {
        homeDir = c;
        initialized = true;
        break;
      }
    } catch {
      // Ignore unreadable path.
    }
  }

  const stores = [];
  const storeRoot = path.join(homeDir, 'store');
  try {
    if (fs.existsSync(storeRoot) && fs.statSync(storeRoot).isDirectory()) {
      for (const entry of fs.readdirSync(storeRoot, { withFileTypes: true })) {
        if (!entry.isDirectory()) continue;
        const name = entry.name;
        const dir = path.join(storeRoot, name);
        const sqliteFile = path.join(dir, 'store.sqlite');
        let kind = 'sqlite';
        let bytes = 0;
        let walBytes = 0;
        let userVersion = null;
        if (fs.existsSync(sqliteFile)) {
          try {
            bytes = fs.statSync(sqliteFile).size;
            const walFile = `${sqliteFile}-wal`;
            if (fs.existsSync(walFile)) walBytes = fs.statSync(walFile).size;
            userVersion = await readSqliteUserVersion(sqliteFile);
          } catch {
            // Best-effort stat.
          }
        } else {
          kind = 'postgres';
        }
        stores.push({
          name,
          kind,
          physicalBytes: bytes + walBytes,
          dbBytes: bytes,
          walBytes,
          userVersion,
        });
      }
    }
  } catch {
    // Best-effort store scan.
  }

  const sandboxes = [];
  const machineRoot = path.join(homeDir, 'machine');
  try {
    if (fs.existsSync(machineRoot) && fs.statSync(machineRoot).isDirectory()) {
      for (const m of fs.readdirSync(machineRoot, { withFileTypes: true })) {
        if (!m.isDirectory()) continue;
        const sbxDir = path.join(machineRoot, m.name, 'sandbox');
        if (!fs.existsSync(sbxDir) || !fs.statSync(sbxDir).isDirectory()) continue;
        for (const sbx of fs.readdirSync(sbxDir, { withFileTypes: true })) {
          if (sbx.isDirectory()) {
            sandboxes.push({ machine: m.name, name: sbx.name });
          }
        }
      }
    }
  } catch {
    // Best-effort sandbox scan.
  }

  return {
    root,
    homeDir,
    initialized,
    stores,
    sandboxes,
    trace: readTraceSummary(homeDir),
  };
}

function inspectBinaries() {
  return {
    layerfs: hasBinary('layerfs'),
    docker: hasBinary('docker'),
    appleContainer: process.platform === 'darwin' ? hasBinary('container') : false,
    lima: process.platform === 'darwin' ? hasBinary('limactl') : false,
    jq: hasBinary('jq'),
    git: hasBinary('git'),
    gh: hasBinary('gh'),
  };
}

function normalizeState(raw) {
  const now = Date.now();
  const tasks = Array.isArray(raw?.tasks) ? raw.tasks.filter((t) => t && t.project && t.branch) : [];
  const rawLeases = raw?.leases && typeof raw.leases === 'object' ? raw.leases : {};
  const leases = {};
  for (const [project, lease] of Object.entries(rawLeases)) {
    if (lease && typeof lease === 'object' && Number(lease.expires_at_ms) > now) {
      leases[project] = {
        project,
        holder_caller: String(lease.holder_caller || ''),
        holder_session: lease.holder_session || null,
        branch: String(lease.branch || ''),
        acquired_at_ms: Number(lease.acquired_at_ms) || now,
        expires_at_ms: Number(lease.expires_at_ms),
        waiters: Array.isArray(lease.waiters) ? lease.waiters : [],
      };
    }
  }
  const recentSyncs = Array.isArray(raw?.recentSyncs) ? raw.recentSyncs.slice(0, MAX_SYNCS) : [];
  return { tasks: tasks.slice(0, MAX_TASKS), leases, recentSyncs };
}

async function loadState() {
  try {
    const res = await hostCall('storage.get', { key: STATE_KEY });
    return normalizeState(res?.value);
  } catch {
    return normalizeState(null);
  }
}

async function saveState(state) {
  const clean = normalizeState(state);
  await hostCall('storage.set', { key: STATE_KEY, value: clean });
  return clean;
}

function normalizeOwnedPaths(paths) {
  if (!Array.isArray(paths)) return [];
  const out = [];
  for (const p of paths) {
    const clean = String(p || '')
      .trim()
      .replace(/\\/g, '/')
      .replace(/^\/+|\/+$/g, '');
    if (clean && !out.includes(clean)) out.push(clean);
  }
  return out;
}

function pathsOverlap(a, b) {
  return a === b || a.startsWith(`${b}/`) || b.startsWith(`${a}/`);
}

function detectCollisions(tasks, currentTask) {
  const activeStates = new Set(['working', 'gating', 'publishing']);
  if (!activeStates.has(currentTask.status) || currentTask.owned_paths.length === 0) return [];
  const collisions = [];
  for (const other of tasks) {
    if (other.id === currentTask.id) continue;
    if (other.project !== currentTask.project || !activeStates.has(other.status)) continue;
    const otherPaths = normalizeOwnedPaths(other.owned_paths);
    const overlapping = [];
    for (const mine of currentTask.owned_paths) {
      for (const theirs of otherPaths) {
        if (pathsOverlap(mine, theirs)) {
          overlapping.push(`${mine} <-> ${theirs}`);
        }
      }
    }
    if (overlapping.length > 0) {
      collisions.push({
        task_id: other.id,
        branch: other.branch,
        session: other.session || null,
        caller: other.caller || '',
        overlapping,
      });
    }
  }
  return collisions;
}

async function buildCanvasSnapshot(stateOverride = null) {
  await refreshConfig();
  const state = stateOverride || (await loadState());
  const binaries = inspectBinaries();
  const layerfsVersion = binaries.layerfs ? probeLayerfsVersion() : null;
  const home = await inspectLayerfsHome();
  const pgSecretConfigured = await hasPgPassword();
  const now = Date.now();

  const tasksWithCollisions = state.tasks.map((t) => ({
    ...t,
    collisions: detectCollisions(state.tasks, t),
  }));
  const leases = Object.values(state.leases).map((l) => ({
    ...l,
    remaining_secs: Math.max(0, Math.ceil((l.expires_at_ms - now) / 1000)),
  }));

  return {
    binaries,
    layerfsVersion,
    pgConfigured: Boolean(cachedConfig.postgres_url && pgSecretConfigured),
    config: {
      default_machine: cachedConfig.default_machine || 'docker',
      default_store: cachedConfig.default_store || 'alton',
      default_sandbox: cachedConfig.default_sandbox || 'work',
      postgres_url: cachedConfig.postgres_url || '',
    },
    home,
    tasks: tasksWithCollisions,
    leases,
    recentSyncs: state.recentSyncs,
  };
}

async function pushCanvas(stateOverride = null) {
  const snapshot = await buildCanvasSnapshot(stateOverride);
  try {
    await hostCall('canvas.update', { id: 'panel', state: snapshot });
  } catch {
    // Canvas may not be open yet; state seeds when opened.
  }
  return snapshot;
}

function formatBytes(bytes) {
  const n = Number(bytes) || 0;
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MiB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
}

function buildWorkflowPlan({ stage, project, branch, machine, sandbox, profile, caller, worktreeDir }) {
  const folder = worktreeDir || primaryWorkspaceFolder();
  const resolvedProject = defaultProjectId(folder, project);
  const [storeName, projName] = resolvedProject.split('/');
  const buildStore = `${storeName}-build`;
  const buildProject = `${buildStore}/${projName}`;
  const resolvedMachine = String(machine || cachedConfig.default_machine || 'docker').trim();
  const resolvedSandbox = String(sandbox || cachedConfig.default_sandbox || 'work').trim();
  const resolvedBranch = sanitizeSlug(branch || 'feat-task', 'feat-task');
  const resolvedCaller = caller || callerFor('agent', 'session', '');
  const resolvedProfile =
    !profile || profile === 'auto' ? detectProjectProfile(folder) : String(profile).toLowerCase();
  const exportDir = folder
    ? path.join(folder, `.layerfs-export-${resolvedBranch}`)
    : `/tmp/layerfs-export-${resolvedBranch}`;

  const imageByProfile = {
    rust: 'rust:1-bookworm',
    node: 'node:22-bookworm',
    python: 'python:3.12-bookworm',
    generic: 'debian:bookworm',
  };
  const image = imageByProfile[resolvedProfile] || 'debian:bookworm';
  const rustEnv =
    '--env CARGO_PROFILE_DEV_DEBUG=0 --env CARGO_PROFILE_TEST_DEBUG=0 --env CARGO_PROFILE_DEV_STRIP=debuginfo --env CARGO_PROFILE_TEST_STRIP=debuginfo --env CARGO_BUILD_JOBS=4';

  let commands = [];
  let notes = [];

  if (stage === 'init') {
    const storeSetup = cachedConfig.postgres_url
      ? [
          `# Connect shared PostgreSQL Store (pipe LAYERFS_PG_PASSWORD via stdin; never place passwords in CLI args)`,
          `layerfs store connect --caller ${resolvedCaller} ${storeName} '${cachedConfig.postgres_url}' --user layerfs --password-stdin`,
          `layerfs store attach --caller ${resolvedCaller} ${storeName} --machine ${resolvedMachine}`,
        ]
      : [`layerfs store create --caller ${resolvedCaller} ${storeName} --machine ${resolvedMachine}`];

    commands = [
      `layerfs --version --json`,
      `layerfs home get --caller ${resolvedCaller} || layerfs home init --caller ${resolvedCaller}`,
      `layerfs machine start --caller ${resolvedCaller} ${resolvedMachine}`,
      ...storeSetup,
      `layerfs store doctor --caller ${resolvedCaller} ${storeName}`,
      `layerfs sandbox create --caller ${resolvedCaller} ${resolvedSandbox} --machine ${resolvedMachine} --image ${image}`,
      `git clone '${folder || '<repo_path>'}' /tmp/${projName}-import`,
      `layerfs project init --caller ${resolvedCaller} ${resolvedProject} /tmp/${projName}-import --progress`,
      `rm -rf /tmp/${projName}-import`,
      `layerfs branch fork --caller ${resolvedCaller} ${resolvedProject} setup main || exit`,
      `printf '%%include .gitignore\\n/.git/index\\n' | layerfs file write --caller ${resolvedCaller} ${resolvedProject} setup /.lww --create -m 'setup: merge rules' || exit`,
    ];

    if (resolvedProfile === 'rust') {
      commands.push(
        `# Second Store for stripped warm cargo target/ builds of main`,
        `layerfs store create --caller ${resolvedCaller} ${buildStore} --machine ${resolvedMachine}`,
        `mkdir -p /tmp/${projName}-target-seed && echo '# build cache' > /tmp/${projName}-target-seed/README.md`,
        `layerfs project init --caller ${resolvedCaller} ${buildProject} /tmp/${projName}-target-seed`,
        `rm -rf /tmp/${projName}-target-seed`,
        `layerfs branch fork --caller ${resolvedCaller} ${buildProject} b1 main || exit`,
      );
      notes.push(
        'Rust profile uses two Stores (`' +
          resolvedProject +
          '` for source and `' +
          buildProject +
          '` for warm stripped `target/` builds) mounted at fixed Sandbox names so Cargo path fingerprints stay warm.',
      );
    } else if (resolvedProfile === 'node') {
      commands.push(
        `layerfs workspace mount --caller ${resolvedCaller} ${resolvedProject} setup --sandbox ${resolvedSandbox} --name setup || exit`,
        `layerfs workspace exec --caller ${resolvedCaller} ${resolvedSandbox}:setup 'npm ci || pnpm install --frozen-lockfile'`,
        `layerfs workspace commit --caller ${resolvedCaller} ${resolvedSandbox}:setup -m 'setup: committed dependencies' || exit`,
        `layerfs workspace unmount --caller ${resolvedCaller} ${resolvedSandbox}:setup`,
      );
      notes.push('Node profile commits `node_modules` once on `setup` so every task mount starts warm in ~15 ms.');
    }
    notes.push(
      'Never use `--host` NFS mounts on macOS for parallel builds (`rustc` hits `E0463` and WAL SQLite hits `SQLITE_CANTOPEN`); run builds inside the `' +
        resolvedMachine +
        '` Sandbox and sync back via `plugin_layerfs__sync_to_worktree`.',
    );
  } else if (stage === 'rust_main_build') {
    commands = [
      `H=$(layerfs branch get --caller ${resolvedCaller} ${resolvedProject} main --json | jq -r .commit)`,
      `M=b1-main-\${H:0:12}`,
      `layerfs branch fork --caller ${resolvedCaller} ${resolvedProject} "$M" main --at "$H" || exit`,
      `SRC=$(layerfs workspace mount --caller ${resolvedCaller} ${resolvedProject} "$M" --sandbox ${resolvedSandbox} --name b1-src --json --detail | jq -r .commit) || exit`,
      `TGT=$(layerfs workspace mount --caller ${resolvedCaller} ${buildProject} b1 --sandbox ${resolvedSandbox} --name b1-target --writeback --json | jq -r .path) || exit`,
      `layerfs workspace exec --caller ${resolvedCaller} ${resolvedSandbox}:b1-src 'cargo test --locked --workspace --tests --no-run && cargo clippy --locked --keep-going --workspace --all-targets -- -D warnings; rc=$?; rm -rf "$CARGO_TARGET_DIR/debug/incremental"; exit $rc' --env CARGO_TARGET_DIR="$TGT" ${rustEnv}`,
      `rc=$?`,
      `layerfs workspace unmount --caller ${resolvedCaller} ${resolvedSandbox}:b1-src --discard`,
      `if [ $rc -eq 0 ]; then layerfs workspace commit --caller ${resolvedCaller} ${resolvedSandbox}:b1-target -m "main build, source $SRC"; fi`,
      `layerfs workspace unmount --caller ${resolvedCaller} ${resolvedSandbox}:b1-target --discard`,
      `layerfs branch remove --caller ${resolvedCaller} ${resolvedProject} "$M"`,
    ];
    notes.push(
      'Fixed mount names (`b1-src` and `b1-target`) preserve Cargo fingerprints across tasks; parallel workers that build simultaneously should each use their own Sandbox (`work-1`, `work-2`) with those same mount names.',
    );
  } else if (stage === 'task_loop') {
    commands = [
      `layerfs branch fork --caller ${resolvedCaller} ${resolvedProject} ${resolvedBranch} main || exit`,
      `layerfs file grep --caller ${resolvedCaller} ${resolvedProject} ${resolvedBranch} '<pattern>' /`,
      `layerfs file read --caller ${resolvedCaller} ${resolvedProject} ${resolvedBranch} /path/to/file --line 1 --limit 120 --json`,
      `layerfs file edit --caller ${resolvedCaller} ${resolvedProject} ${resolvedBranch} /path/to/file --old-string '<old>' --new-string '<new>' -m '${resolvedBranch}: <summary>' || exit`,
    ];
    if (resolvedProfile === 'rust') {
      commands.push(
        `# Warm incremental check over shared main target (always touch changed files first so merged mtimes never look stale)`,
        `SRC=$(layerfs workspace mount --caller ${resolvedCaller} ${resolvedProject} ${resolvedBranch} --sandbox ${resolvedSandbox} --name b1-src --json --detail | jq -r .commit) || exit`,
        `TGT=$(layerfs workspace mount --caller ${resolvedCaller} ${buildProject} b1 --sandbox ${resolvedSandbox} --name b1-target --writeback --json | jq -r .path) || exit`,
        `layerfs commit diff --caller ${resolvedCaller} ${resolvedProject} "$SRC" --from main --limit 1000 --json | jq -r '.items[].path | ltrimstr("/")' | layerfs workspace exec --caller ${resolvedCaller} ${resolvedSandbox}:b1-src 'xargs -r -d "\\n" touch -c --' --stdin`,
        `layerfs workspace exec --caller ${resolvedCaller} ${resolvedSandbox}:b1-src 'cargo test --locked --workspace --tests --no-run' --env CARGO_TARGET_DIR="$TGT" ${rustEnv}`,
        `rc=$?`,
        `layerfs workspace unmount --caller ${resolvedCaller} ${resolvedSandbox}:b1-src --discard`,
        `layerfs workspace unmount --caller ${resolvedCaller} ${resolvedSandbox}:b1-target --discard`,
        `exit $rc`,
      );
    } else {
      commands.push(
        `layerfs workspace mount --caller ${resolvedCaller} ${resolvedProject} ${resolvedBranch} --sandbox ${resolvedSandbox} --name ${resolvedBranch} || exit`,
        `layerfs workspace exec --caller ${resolvedCaller} ${resolvedSandbox}:${resolvedBranch} '<test command>'`,
        `rc=$?`,
        `layerfs workspace unmount --caller ${resolvedCaller} ${resolvedSandbox}:${resolvedBranch} --discard`,
        `exit $rc`,
      );
    }
    notes.push(
      'Guard full-file replacements with `--unchanged-since <commit>` and new files with `file write --create`; unmount task check mounts with `--discard` so touched timestamps never pollute history.',
    );
  } else if (stage === 'deliver_to_worktree') {
    commands = [
      `# 1. Call MCP tool plugin_layerfs__acquire_publish_turn({ project: "${resolvedProject}", branch: "${resolvedBranch}" })`,
      `H=$(layerfs branch get --caller ${resolvedCaller} ${resolvedProject} main --json | jq -r .commit)`,
      `layerfs branch merge --caller ${resolvedCaller} ${resolvedProject} ${resolvedBranch} main -m 'take main' || exit`,
      `# 2. Run your Sandbox gate on ${resolvedBranch}, then export into the session worktree staging path:`,
      `rm -rf '${exportDir}'`,
      `layerfs project export --caller ${resolvedCaller} ${resolvedProject} '${exportDir}' --branch ${resolvedBranch} || exit`,
      `# 3. Call MCP tool plugin_layerfs__sync_to_worktree({ export_dir: "${exportDir}", project: "${resolvedProject}", branch: "${resolvedBranch}" })`,
      `# 4. Call MCP tool plugin_layerfs__release_publish_turn({ project: "${resolvedProject}", branch: "${resolvedBranch}", delivered: true })`,
    ];
    notes.push(
      '`sync_to_worktree` mirrors the exported tree into your Alton git worktree while preserving `.git`, `.env`, and `.worktreeinclude` files so Alton turn diffs, inline comments, and PR Watch work seamlessly.',
    );
  } else if (stage === 'sync_upstream') {
    commands = [
      `# Sync upstream git main changes into LayerFS main via patch (no host NFS mount required):`,
      `git -C '${folder || '<worktree>'}' fetch origin main`,
      `git -C '${folder || '<worktree>'}' diff --no-renames <last_synced_sha> origin/main > /tmp/${projName}-sync.patch`,
      `H=$(layerfs branch get --caller ${resolvedCaller} ${resolvedProject} main --json | jq -r .commit)`,
      `SYNC=sync-$(date +%Y%m%d-%H%M%S)`,
      `layerfs branch fork --caller ${resolvedCaller} ${resolvedProject} "$SYNC" main || exit`,
      `layerfs file apply --caller ${resolvedCaller} ${resolvedProject} "$SYNC" --patch /tmp/${projName}-sync.patch -m "sync from upstream $(git -C '${folder || '<worktree>'}' rev-parse origin/main)" || exit`,
      `layerfs branch publish --caller ${resolvedCaller} ${resolvedProject} "$SYNC" --expected "$H" || exit`,
      `layerfs branch remove --caller ${resolvedCaller} ${resolvedProject} "$SYNC"`,
    ];
    notes.push('Binary additions during upstream sync can be written via `layerfs file write --from <path>` on `$SYNC` before publishing.');
  } else {
    throw new Error(`Unsupported workflow stage: ${stage}`);
  }

  const script = commands.join('\n');
  return {
    stage,
    project: resolvedProject,
    buildProject: resolvedProfile === 'rust' ? buildProject : null,
    branch: resolvedBranch,
    machine: resolvedMachine,
    sandbox: resolvedSandbox,
    profile: resolvedProfile,
    caller: resolvedCaller,
    exportDir,
    commands,
    script,
    notes,
    text: [`LayerFS 2.0 workflow (${stage} · ${resolvedProject} · profile=${resolvedProfile}):`, '', '```bash', script, '```', '', ...notes.map((n) => `- ${n}`)].join('\n'),
  };
}

async function postTaskCard(session, task, collisions) {
  if (!session) return;
  const tone =
    collisions.length > 0
      ? 'warning'
      : task.status === 'delivered'
        ? 'success'
        : task.status === 'abandoned'
          ? 'danger'
          : 'info';
  const bodyLines = [];
  if (task.owned_paths.length > 0) bodyLines.push(`Owned paths: ${task.owned_paths.join(', ')}`);
  if (task.build_branch) bodyLines.push(`Warm build branch: ${task.build_branch}`);
  if (task.note) bodyLines.push(task.note);
  if (collisions.length > 0) {
    bodyLines.push(
      `Ownership overlap with: ${collisions.map((c) => `${c.branch} (${c.overlapping.join(', ')})`).join('; ')}`,
    );
  }
  const actions = [];
  if (task.status !== 'delivered') {
    actions.push({ id: `delivered:${task.id}`, label: 'Mark Delivered', primary: true });
  }
  actions.push({ id: 'open_panel', label: 'LayerFS Stage', primary: false, open_canvas: 'panel' });

  try {
    await hostCall('sessions.post_card', {
      session,
      card_id: `layerfs-${sanitizeSlug(task.id)}`,
      title: `LayerFS · ${task.project}@${task.branch}`,
      subtitle: `${task.status} · sandbox ${task.sandbox}`,
      body: bodyLines.join('\n'),
      tone,
      actions: actions.slice(0, 3),
    });
    await hostCall('sessions.link_item', {
      session,
      id: task.id,
      kind_label: 'LayerFS',
      title: `${task.project}@${task.branch}`,
      url: '',
      canvas: 'panel',
    });
  } catch {
    // Timeline card posting is best-effort if session capability is absent.
  }
}

async function registerTask(args, session) {
  await refreshConfig();
  const project = String(args?.project || '').trim();
  const branch = String(args?.branch || '').trim();
  if (!project || !project.includes('/')) {
    throw new Error('`project` must be formatted as `<store>/<name>` (e.g. `alton/api`).');
  }
  if (!branch) throw new Error('`branch` is required.');

  const state = await loadState();
  const id = `${project}:${branch}`;
  const now = Date.now();
  const existingIdx = state.tasks.findIndex((t) => t.id === id);
  const prev = existingIdx >= 0 ? state.tasks[existingIdx] : null;
  const task = {
    id,
    project,
    branch,
    session: session || prev?.session || null,
    caller: callerFor('agent', session || 'host', args?.caller || prev?.caller),
    sandbox: String(args?.sandbox || prev?.sandbox || cachedConfig.default_sandbox || 'work').trim(),
    build_branch: String(args?.build_branch ?? prev?.build_branch ?? '').trim(),
    owned_paths: args?.owned_paths ? normalizeOwnedPaths(args.owned_paths) : normalizeOwnedPaths(prev?.owned_paths),
    status: String(args?.status || prev?.status || 'working').trim(),
    note: String(args?.note ?? prev?.note ?? '').trim(),
    updated_at_ms: now,
  };

  if (existingIdx >= 0) state.tasks[existingIdx] = task;
  else state.tasks.unshift(task);

  const saved = await saveState(state);
  const collisions = detectCollisions(saved.tasks, task);
  await pushCanvas(saved);

  if (args?.post_card && session) {
    await postTaskCard(session, task, collisions);
  }

  const warning =
    collisions.length > 0
      ? ` WARNING: path overlap detected with active task(s): ${collisions.map((c) => `${c.branch} [${c.overlapping.join(', ')}]`).join('; ')}.`
      : '';
  return {
    task,
    collisions,
    text: `Registered LayerFS task ${task.project}@${task.branch} (status=${task.status}, caller=${task.caller}).${warning}`,
  };
}

async function acquirePublishTurn(args, session) {
  await refreshConfig();
  const project = String(args?.project || '').trim();
  const branch = String(args?.branch || '').trim();
  if (!project || !project.includes('/')) {
    throw new Error('`project` must be formatted as `<store>/<name>`.');
  }
  if (!branch) throw new Error('`branch` is required.');

  const caller = callerFor('agent', session || 'host', args?.caller);
  const ttlSecs = Math.min(3600, Math.max(30, Number(args?.ttl_secs) || DEFAULT_LEASE_SECS));
  const now = Date.now();
  const state = await loadState();
  const current = state.leases[project];

  if (!current || current.holder_caller === caller || (session && current.holder_session === session)) {
    const waiters = (current?.waiters || []).filter((w) => w.caller !== caller);
    const lease = {
      project,
      holder_caller: caller,
      holder_session: session || current?.holder_session || null,
      branch,
      acquired_at_ms: current?.acquired_at_ms || now,
      expires_at_ms: now + ttlSecs * 1000,
      waiters,
    };
    state.leases[project] = lease;

    const taskIdx = state.tasks.findIndex((t) => t.project === project && t.branch === branch);
    if (taskIdx >= 0 && ['working', 'gating'].includes(state.tasks[taskIdx].status)) {
      state.tasks[taskIdx] = { ...state.tasks[taskIdx], status: 'publishing', updated_at_ms: now };
    }

    const saved = await saveState(state);
    await pushCanvas(saved);
    return {
      granted: true,
      lease: { ...lease, remaining_secs: ttlSecs },
      text: `Publish turn GRANTED for ${project}@${branch} (caller=${caller}, lease=${ttlSecs}s). Merge latest main, run your incremental gate, export/publish, then call release_publish_turn.`,
    };
  }

  const waiters = Array.isArray(current.waiters) ? [...current.waiters] : [];
  if (!waiters.some((w) => w.caller === caller)) {
    waiters.push({ caller, session: session || null, branch, requested_at_ms: now });
    current.waiters = waiters;
    state.leases[project] = current;
    await saveState(state);
    await pushCanvas(state);
  }
  const position = waiters.findIndex((w) => w.caller === caller) + 1;
  const remainingSecs = Math.max(1, Math.ceil((current.expires_at_ms - now) / 1000));
  return {
    granted: false,
    holder: {
      caller: current.holder_caller,
      session: current.holder_session,
      branch: current.branch,
    },
    queue_position: position,
    remaining_secs: remainingSecs,
    text: `Publish turn BUSY on ${project}: currently held by ${current.holder_caller} (${current.branch}, expires in ${remainingSecs}s). You are #${position} in queue — wait before merging/publishing so you do not burn a -pub race branch.`,
  };
}

async function releasePublishTurn(args, session) {
  const project = String(args?.project || '').trim();
  if (!project) throw new Error('`project` is required.');

  const caller = callerFor('agent', session || 'host', args?.caller);
  const force = Boolean(args?.force);
  const state = await loadState();
  const current = state.leases[project];
  let released = false;

  if (current) {
    const owns = force || current.holder_caller === caller || (session && current.holder_session === session);
    if (!owns) {
      throw new Error(
        `Publish turn on ${project} is held by ${current.holder_caller} (${current.branch}); pass force=true only if that worker stalled.`,
      );
    }
    delete state.leases[project];
    released = true;
  }

  const targetBranch = String(args?.branch || current?.branch || '').trim();
  if (args?.delivered && targetBranch) {
    const idx = state.tasks.findIndex((t) => t.project === project && t.branch === targetBranch);
    if (idx >= 0) {
      state.tasks[idx] = {
        ...state.tasks[idx],
        status: 'delivered',
        note: args?.main_commit ? `main ${args.main_commit}` : state.tasks[idx].note,
        updated_at_ms: Date.now(),
      };
    }
  }

  const saved = await saveState(state);
  await pushCanvas(saved);
  return {
    released,
    project,
    next_waiter: current?.waiters?.[0] || null,
    text: released
      ? `Released publish turn on ${project}${args?.delivered && targetBranch ? ` and marked ${targetBranch} delivered` : ''}.`
      : `No active publish turn was held on ${project}.`,
  };
}

function resolvePermittedDir(rawPath, label, allowDataDir = false) {
  const input = String(rawPath || '').trim();
  if (!input) throw new Error(`${label} is required.`);
  let real;
  try {
    real = fs.realpathSync(input);
  } catch {
    throw new Error(`${label} does not exist: ${input}`);
  }
  const st = fs.statSync(real);
  if (!st.isDirectory()) {
    throw new Error(`${label} is not a directory: ${real}`);
  }
  const allowed = allowedWorkspaceRoots();
  if (allowDataDir && process.env.ALTON_PLUGIN_DATA_DIR) {
    try {
      allowed.push(fs.realpathSync(process.env.ALTON_PLUGIN_DATA_DIR));
    } catch {
      // Ignore missing data dir.
    }
  }
  const permitted = allowed.some((root) => real === root || real.startsWith(root + path.sep));
  if (!permitted) {
    throw new Error(`${label} must reside inside an active Alton workspace folder${allowDataDir ? ' or plugin dataDir' : ''}: ${real}`);
  }
  return real;
}

function loadProtectedRelativeSet(worktreeDir, extraPaths) {
  const exact = new Set(['.git', '.env', '.worktreeinclude']);
  const prefixes = ['.git/', '.layerfs-export'];
  if (Array.isArray(extraPaths)) {
    for (const p of extraPaths) {
      const clean = String(p || '')
        .trim()
        .replace(/\\/g, '/')
        .replace(/^\/+|\/+$/g, '');
      if (clean) {
        exact.add(clean);
        prefixes.push(`${clean}/`);
      }
    }
  }
  const wti = path.join(worktreeDir, '.worktreeinclude');
  try {
    if (fs.existsSync(wti) && fs.lstatSync(wti).isFile()) {
      const lines = fs.readFileSync(wti, 'utf8').split(/\r?\n/);
      for (const raw of lines) {
        const line = raw.trim();
        if (!line || line.startsWith('#') || line.startsWith('!')) continue;
        if (!/[*?[\]]/.test(line)) {
          const clean = line.replace(/^\/+|\/+$/g, '');
          if (clean) {
            exact.add(clean);
            prefixes.push(`${clean}/`);
          }
        }
      }
    }
  } catch {
    // Best-effort .worktreeinclude preservation.
  }

  return (relPosix) => {
    const lower = relPosix.toLowerCase();
    if (lower === '.git' || lower.startsWith('.git/') || lower.split('/').includes('.git')) return true;
    const top = relPosix.split('/')[0];
    if (top.startsWith('.layerfs-export')) return true;
    if (exact.has(relPosix)) return true;
    return prefixes.some((pref) => relPosix.startsWith(pref));
  };
}

function filesIdentical(pathA, statA, pathB, statB) {
  if (statA.size !== statB.size) return false;
  const execA = (statA.mode & 0o111) !== 0;
  const execB = (statB.mode & 0o111) !== 0;
  if (execA !== execB) return false;
  if (statA.size === 0) return true;
  const bufA = fs.readFileSync(pathA);
  const bufB = fs.readFileSync(pathB);
  return bufA.equals(bufB);
}

async function syncToWorktree(args, session) {
  const defaultWt = primaryWorkspaceFolder();
  const worktreeDir = resolvePermittedDir(args?.worktree_dir || defaultWt, 'worktree_dir', false);
  if (!fs.existsSync(path.join(worktreeDir, '.git'))) {
    throw new Error(`Target worktree_dir does not contain a .git entry: ${worktreeDir}`);
  }
  const exportDir = resolvePermittedDir(args?.export_dir, 'export_dir', true);
  if (exportDir === worktreeDir || worktreeDir.startsWith(exportDir + path.sep)) {
    throw new Error('`export_dir` must be a staging export folder distinct from `worktree_dir`.');
  }

  const isProtected = loadProtectedRelativeSet(worktreeDir, args?.preserve_paths);
  const seenInExport = new Set();
  let added = 0;
  let updated = 0;
  let unchanged = 0;
  let deleted = 0;

  // 1. Apply exported tree -> worktreeDir without touching protected entries.
  const copyStack = [''];
  while (copyStack.length > 0) {
    const relDir = copyStack.pop();
    const srcDir = relDir ? path.join(exportDir, ...relDir.split('/')) : exportDir;
    const entries = fs.readdirSync(srcDir, { withFileTypes: true });
    for (const entry of entries) {
      const relPosix = relDir ? `${relDir}/${entry.name}` : entry.name;
      if (isProtected(relPosix)) continue;
      seenInExport.add(relPosix);

      const srcPath = path.join(srcDir, entry.name);
      const dstPath = path.join(worktreeDir, ...relPosix.split('/'));
      const srcStat = fs.lstatSync(srcPath);
      let dstStat = null;
      try {
        dstStat = fs.lstatSync(dstPath);
      } catch {
        dstStat = null;
      }

      if (srcStat.isDirectory()) {
        if (dstStat && !dstStat.isDirectory()) {
          fs.rmSync(dstPath, { recursive: true, force: true });
          dstStat = null;
        }
        if (!dstStat) {
          fs.mkdirSync(dstPath, { recursive: true });
        }
        copyStack.push(relPosix);
      } else if (srcStat.isSymbolicLink()) {
        const linkTarget = fs.readlinkSync(srcPath);
        if (dstStat) {
          if (dstStat.isSymbolicLink() && fs.readlinkSync(dstPath) === linkTarget) {
            unchanged += 1;
            continue;
          }
          fs.rmSync(dstPath, { recursive: true, force: true });
          updated += 1;
        } else {
          added += 1;
        }
        fs.mkdirSync(path.dirname(dstPath), { recursive: true });
        fs.symlinkSync(linkTarget, dstPath);
      } else if (srcStat.isFile()) {
        if (dstStat) {
          if (dstStat.isFile() && !dstStat.isSymbolicLink() && filesIdentical(srcPath, srcStat, dstPath, dstStat)) {
            unchanged += 1;
            continue;
          }
          if (dstStat.isDirectory()) {
            fs.rmSync(dstPath, { recursive: true, force: true });
          } else if (dstStat.isSymbolicLink()) {
            fs.unlinkSync(dstPath);
          }
          updated += 1;
        } else {
          added += 1;
        }
        fs.mkdirSync(path.dirname(dstPath), { recursive: true });
        fs.copyFileSync(srcPath, dstPath);
        fs.chmodSync(dstPath, srcStat.mode & 0o777);
      }
    }
  }

  // 2. Prune files/dirs in worktreeDir that are absent from exportDir and not protected.
  // Always descend into directories before removing them so nested protected paths
  // (e.g. `config/local.toml` from `.worktreeinclude`) keep their ancestor directories alive.
  function pruneDir(relDir) {
    const curDir = relDir ? path.join(worktreeDir, ...relDir.split('/')) : worktreeDir;
    let entries;
    try {
      entries = fs.readdirSync(curDir, { withFileTypes: true });
    } catch {
      return false;
    }
    let keptChild = false;
    for (const entry of entries) {
      const relPosix = relDir ? `${relDir}/${entry.name}` : entry.name;
      if (isProtected(relPosix)) {
        keptChild = true;
        continue;
      }
      const fullPath = path.join(curDir, entry.name);
      const st = fs.lstatSync(fullPath);
      if (st.isDirectory()) {
        const nonEmpty = pruneDir(relPosix);
        if (nonEmpty || seenInExport.has(relPosix)) {
          keptChild = true;
        } else {
          fs.rmSync(fullPath, { recursive: true, force: true });
        }
      } else if (!seenInExport.has(relPosix)) {
        fs.rmSync(fullPath, { force: true });
        deleted += 1;
      } else {
        keptChild = true;
      }
    }
    return keptChild;
  }
  pruneDir('');

  const cleanupExport = args?.cleanup_export !== false;
  let cleanedExport = false;
  const exportBase = path.basename(exportDir);
  const inDataDir =
    process.env.ALTON_PLUGIN_DATA_DIR &&
    exportDir.startsWith(fs.realpathSync(process.env.ALTON_PLUGIN_DATA_DIR) + path.sep);
  if (cleanupExport && (exportBase.startsWith('.layerfs-export') || inDataDir)) {
    fs.rmSync(exportDir, { recursive: true, force: true });
    cleanedExport = true;
  }

  const state = await loadState();
  const project = String(args?.project || '').trim();
  const branch = String(args?.branch || '').trim();
  if (project && branch) {
    const idx = state.tasks.findIndex((t) => t.project === project && t.branch === branch);
    if (idx >= 0) {
      state.tasks[idx] = { ...state.tasks[idx], status: 'delivered', updated_at_ms: Date.now() };
    }
  }
  const summary = {
    project: project || null,
    branch: branch || null,
    session: session || null,
    worktree_dir: worktreeDir,
    added,
    updated,
    deleted,
    unchanged,
    cleaned_export: cleanedExport,
    at_ms: Date.now(),
  };
  state.recentSyncs.unshift(summary);
  const saved = await saveState(state);
  await pushCanvas(saved);

  return {
    ...summary,
    text: `Synced LayerFS export into ${worktreeDir}: +${added} added, ~${updated} updated, -${deleted} deleted, ${unchanged} unchanged${cleanedExport ? ' (cleaned staging export)' : ''}.`,
  };
}

function buildSpawnGuide(caller, project, machine, sandbox, profile) {
  return [
    `[LayerFS 2.0 Sandbox Guide]`,
    `- Caller identity: pass \`--caller ${caller}\` on every \`layerfs\` CLI command and end every mutating command with \`|| exit\`.`,
    `- Default project: \`${project}\` on machine \`${machine}\`, Sandbox \`${sandbox}\` (profile: \`${profile}\`).`,
    `- Build & test inside container Sandboxes (\`layerfs workspace mount --sandbox ${sandbox}\` + \`layerfs workspace exec\` + \`unmount --discard\`); avoid macOS \`--host\` NFS mounts for parallel builds.`,
    `- Coordinate multi-agent branches via \`plugin_layerfs__register_task\`, serialize final \`main\` merges/deliveries with \`plugin_layerfs__acquire_publish_turn\` / \`plugin_layerfs__release_publish_turn\`, and mirror verified exports back to this Alton git worktree with \`plugin_layerfs__sync_to_worktree\`.`,
  ].join('\n');
}

async function handleIntercept(interceptor, payload) {
  await refreshConfig();
  const machine = cachedConfig.default_machine || 'docker';
  const store = sanitizeSlug(cachedConfig.default_store || 'alton', 'alton');
  const sandbox = cachedConfig.default_sandbox || 'work';

  if (interceptor === 'worktree.setup') {
    const folder = String(payload?.worktree || payload?.origin || '');
    const project = defaultProjectId(folder, '');
    const caller = callerFor('agent', payload?.session || 'host', '');
    return {
      env: {
        PLUGIN_LAYERFS_CALLER: caller,
        PLUGIN_LAYERFS_MACHINE: machine,
        PLUGIN_LAYERFS_STORE: store,
        PLUGIN_LAYERFS_BUILD_STORE: `${store}-build`,
        PLUGIN_LAYERFS_SANDBOX: sandbox,
        PLUGIN_LAYERFS_PROJECT: project,
      },
    };
  }

  if (interceptor === 'worktree.teardown') {
    const session = payload?.session;
    const landed = Boolean(payload?.landed);
    const state = await loadState();
    const active = state.tasks.filter(
      (t) => t.session === session && ['working', 'gating', 'publishing'].includes(t.status),
    );
    if (!landed && cachedConfig.block_undelivered_teardown && active.length > 0) {
      return {
        block_reason: `Session ${session} still has undelivered LayerFS branch(es): ${active.map((t) => `${t.project}@${t.branch}`).join(', ')}. Export via /layerfs-deliver or mark abandoned first.`,
      };
    }
    if (landed && session) {
      let mutated = false;
      for (const [proj, lease] of Object.entries(state.leases)) {
        if (lease.holder_session === session) {
          delete state.leases[proj];
          mutated = true;
        }
      }
      if (mutated) {
        const saved = await saveState(state);
        await pushCanvas(saved);
      }
    }
    return {};
  }

  if (interceptor === 'agent.spawn.before') {
    if (payload?.read_only) return {};
    const session = payload?.session || 'host';
    const folders = Array.isArray(payload?.folders) ? payload.folders : [];
    const folder = primaryWorkspaceFolder(folders);
    const project = defaultProjectId(folder, '');
    const profile = detectProjectProfile(folder);
    const caller = callerFor(payload?.agent, session, '');
    const env = {
      PLUGIN_LAYERFS_CALLER: caller,
      PLUGIN_LAYERFS_MACHINE: machine,
      PLUGIN_LAYERFS_STORE: store,
      PLUGIN_LAYERFS_BUILD_STORE: `${store}-build`,
      PLUGIN_LAYERFS_SANDBOX: sandbox,
      PLUGIN_LAYERFS_PROJECT: project,
    };

    let shouldInject = Boolean(cachedConfig.auto_inject_instructions) || folders.some(folderHasLayerfsRecord);
    if (!shouldInject && session) {
      const state = await loadState();
      shouldInject = state.tasks.some((t) => t.session === session);
    }
    if (!shouldInject) return { env };
    return {
      env,
      append_instructions: buildSpawnGuide(caller, project, machine, sandbox, profile),
    };
  }

  return {};
}

async function handleHook(event, payload) {
  if (event === 'session.settled' && payload?.session) {
    const session = payload.session;
    const state = await loadState();
    let changed = false;
    for (const [proj, lease] of Object.entries(state.leases)) {
      if (lease.holder_session === session) {
        delete state.leases[proj];
        changed = true;
      }
    }
    for (let i = 0; i < state.tasks.length; i += 1) {
      const t = state.tasks[i];
      if (t.session === session && ['working', 'gating', 'publishing'].includes(t.status)) {
        state.tasks[i] = { ...t, status: 'delivered', updated_at_ms: Date.now() };
        changed = true;
      }
    }
    if (changed) {
      const saved = await saveState(state);
      await pushCanvas(saved);
    }
  }
  return { ok: true };
}

async function handleCommand(command, rawArgs, session) {
  await refreshConfig();
  const args = String(rawArgs || '').trim();
  const folder = primaryWorkspaceFolder();
  const caller = callerFor('agent', session || 'host', '');
  const snapshot = await pushCanvas();

  if (command === 'layerfs-init') {
    const plan = buildWorkflowPlan({
      stage: 'init',
      project: args || '',
      branch: 'setup',
      caller,
      worktreeDir: folder,
    });
    const missing = Object.entries(snapshot.binaries)
      .filter(([k, ok]) => ['layerfs', 'jq', 'git'].includes(k) && !ok)
      .map(([k]) => k);
    const missingNote =
      missing.length > 0
        ? `\n\nMissing host tool(s) detected: ${missing.join(', ')} — verify installation or ask the user before running.`
        : '';
    return {
      prompt: `Initialize LayerFS 2.0 for this repository as project \`${plan.project}\` (profile: \`${plan.profile}\`, machine: \`${plan.machine}\`, sandbox: \`${plan.sandbox}\`).${missingNote}\n\nFollow and execute this bootstrap workflow carefully:\n\n${plan.text}\n\nOnce \`setup\` passes its initial cold build/check, record a \`## LayerFS\` section in \`AGENTS.md\` and register the task via \`plugin_layerfs__register_task\`.`,
    };
  }

  if (command === 'layerfs-swarm') {
    const project = defaultProjectId(folder, '');
    const profile = detectProjectProfile(folder);
    const goal = args || 'Implement the requested features across parallel LayerFS branches';
    return {
      prompt: [
        `Coordinate a parallel LayerFS 2.0 multi-agent swarm for project \`${project}\` (profile: \`${profile}\`).`,
        `Goal: ${goal}`,
        ``,
        `Swarm protocol:`,
        `1. Call \`plugin_layerfs__status\` to confirm \`layerfs\` and container Sandbox readiness (if uninitialized, run \`plugin_layerfs__plan_workflow({ stage: "init" })\` first).`,
        `2. Freeze shared interfaces/tests on \`main\` (and for Rust, build one warm stripped \`main\` target via \`plugin_layerfs__plan_workflow({ stage: "rust_main_build" })\`).`,
        `3. Split into disjoint worker slices; before each worker edits files, call \`plugin_layerfs__register_task\` with its \`branch\` and \`owned_paths\` so crate/file collisions are caught upfront.`,
        `4. Each worker edits with \`layerfs file\` calls (\`--caller ${caller}_worker_<n>\`) and runs tests inside its container Sandbox (\`unmount --discard\`).`,
        `5. Serialize deliveries with \`plugin_layerfs__acquire_publish_turn\`, merge \`main\`, gate, export the final integrated tree, and mirror it back into this Alton git worktree with \`plugin_layerfs__sync_to_worktree\`.`,
      ].join('\n'),
    };
  }

  if (command === 'layerfs-deliver') {
    const branch = args || sanitizeSlug(session || 'task', 'task');
    const plan = buildWorkflowPlan({
      stage: 'deliver_to_worktree',
      branch,
      caller,
      worktreeDir: folder,
    });
    return {
      prompt: `Deliver and export LayerFS branch \`${plan.branch}\` of \`${plan.project}\` back into this Alton git worktree:\n\n${plan.text}\n\nAfter \`plugin_layerfs__sync_to_worktree\` completes, verify \`git status\` / \`git diff\` in the worktree and run final repository checks.`,
    };
  }

  throw new Error(`Unknown LayerFS command: ${command}`);
}

async function dispatch(method, args, session) {
  if (method === 'status') {
    const snap = await pushCanvas();
    const storeSummary =
      snap.home.stores.length > 0
        ? snap.home.stores.map((s) => `${s.name} (${s.kind}, ${formatBytes(s.physicalBytes)})`).join(', ')
        : 'none';
    const ver = snap.layerfsVersion?.commit
      ? `${snap.layerfsVersion.commit.slice(0, 10)}${snap.layerfsVersion.dirty ? ' dirty' : ''}`
      : snap.layerfsVersion?.raw || (snap.binaries.layerfs ? 'installed' : 'missing');
    return {
      ...snap,
      text: `LayerFS: ${ver} | Home: ${snap.home.root} (${snap.home.initialized ? 'initialized' : 'not initialized'}) | Stores: ${storeSummary} | Active tasks: ${snap.tasks.length} | Active publish leases: ${snap.leases.length}`,
    };
  }
  if (method === 'plan_workflow') {
    await refreshConfig();
    const caller = callerFor('agent', session || 'host', args?.caller);
    return buildWorkflowPlan({ ...(args || {}), caller });
  }
  if (method === 'register_task') {
    return registerTask(args || {}, session);
  }
  if (method === 'update_task_status') {
    const id = String(args?.id || '').trim();
    const nextStatus = String(args?.status || '').trim();
    if (!id || !nextStatus) throw new Error('`id` and `status` are required.');
    const state = await loadState();
    const idx = state.tasks.findIndex((t) => t.id === id);
    if (idx < 0) throw new Error(`Task not found: ${id}`);
    state.tasks[idx] = { ...state.tasks[idx], status: nextStatus, updated_at_ms: Date.now() };
    const saved = await saveState(state);
    return pushCanvas(saved);
  }
  if (method === 'remove_task') {
    const id = String(args?.id || '').trim();
    if (!id) throw new Error('`id` is required.');
    const state = await loadState();
    state.tasks = state.tasks.filter((t) => t.id !== id);
    const saved = await saveState(state);
    return pushCanvas(saved);
  }
  if (method === 'acquire_publish_turn') {
    return acquirePublishTurn(args || {}, session);
  }
  if (method === 'release_publish_turn') {
    return releasePublishTurn(args || {}, session);
  }
  if (method === 'sync_to_worktree') {
    return syncToWorktree(args || {}, session);
  }
  throw new Error(`Unknown layerfs method: ${method}`);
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
      if (frame.params?.config) cachedConfig = { ...cachedConfig, ...frame.params.config };
      reply({ protocol: 'alton-plugin/1', ready: true });
    } else if (frame.method === 'plugin.config_changed') {
      if (frame.params?.config) cachedConfig = { ...cachedConfig, ...frame.params.config };
      reply({ ok: true });
    } else if (frame.method === 'plugin.call') {
      reply(await dispatch(frame.params?.method, frame.params?.params, frame.params?.session));
    } else if (frame.method === 'plugin.tool_call') {
      reply(await dispatch(frame.params?.tool, frame.params?.arguments, frame.params?.session));
    } else if (frame.method === 'plugin.command') {
      reply(await handleCommand(frame.params?.command, frame.params?.args, frame.params?.session));
    } else if (frame.method === 'plugin.intercept') {
      reply(await handleIntercept(frame.params?.interceptor, frame.params?.payload));
    } else if (frame.method === 'plugin.hook') {
      reply(await handleHook(frame.params?.event, frame.params?.payload));
    } else if (frame.method === 'plugin.card_action') {
      const actionId = String(frame.params?.action_id || '');
      if (actionId.startsWith('delivered:')) {
        const id = actionId.slice('delivered:'.length);
        await dispatch('update_task_status', { id, status: 'delivered' }, frame.params?.session);
      }
      reply({ ok: true });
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
