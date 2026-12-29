// The person's own Cloudflare tunnel, at a hostname of theirs that stays the same. Cloudflare spreads
// a tunnel's requests over every `cloudflared` that runs it, so all the shares on one tunnel go
// through one `cloudflared` and one local server, which tells them apart by their tokens.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';

const CONNECT_TIMEOUT_MS = 20000;
const KEPT_LINES = 3;
const HOSTNAME = /^(?=.{4,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,61}[a-z0-9]$/;

const runs = new Map();

/**
 * What the settings say of the tunnel: `null` when they name none, `{ problem }` when they cannot be
 * used as they are, else `{ tunnel, hostname }`.
 */
export function namedTunnelSettings(config) {
  const tunnel = String(config?.cloudflare_tunnel || '').trim();
  const written = String(config?.cloudflare_hostname || '').trim();
  if (!tunnel && !written) return null;
  if (!tunnel || !written) {
    const missing = tunnel ? 'Cloudflare Tunnel Hostname' : 'Cloudflare Tunnel Name';
    return { problem: `The Cloudflare tunnel is only half set up: fill in "${missing}" in the plugin's settings.` };
  }
  const hostname = written
    .replace(/^https:\/\//i, '')
    .replace(/\/+$/, '')
    .toLowerCase();
  if (!HOSTNAME.test(hostname)) {
    return { problem: `"${written}" is not a hostname like ota.example.com. Correct it in the plugin's settings.` };
  }
  return { tunnel, hostname };
}

/** What to check when the tunnel runs and yet its hostname does not lead here. */
export function namedTunnelHint({ tunnel, hostname }) {
  return (
    `Check that \`cloudflared tunnel route dns ${tunnel} ${hostname}\` was run once, that no other computer ` +
    'runs this tunnel, and that no Cloudflare Access login guards the hostname.'
  );
}

function writeConfig(run, port) {
  // A file of its own keeps the ingress rules of `~/.cloudflared/config.yml` out of this. JSON strings are YAML.
  run.folder = fs.mkdtempSync(path.join(process.env.ICEBOW_PLUGIN_DATA_DIR || os.tmpdir(), 'tunnel-'));
  const file = path.join(run.folder, 'config.yml');
  const service = `http://127.0.0.1:${port}`;
  fs.writeFileSync(file, `tunnel: ${JSON.stringify(run.tunnel)}\ningress:\n  - service: ${JSON.stringify(service)}\n`);
  return file;
}

function listen(server) {
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve(server.address().port));
  });
}

function close(run) {
  if (run.closed) return;
  run.closed = true;
  if (runs.get(run.tunnel) === run) runs.delete(run.tunnel);
  run.child?.kill('SIGTERM');
  run.server.close();
  if (run.folder) fs.rmSync(run.folder, { recursive: true, force: true });
}

function connect(run, config) {
  return new Promise((resolve, reject) => {
    const child = spawn('cloudflared', ['tunnel', '--config', config, '--no-autoupdate', 'run'], {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    run.child = child;
    const lastLines = [];
    const timer = setTimeout(() => {
      reject(new Error(`cloudflared did not connect the tunnel "${run.tunnel}" in time: ${lastLines.join(' | ')}`));
    }, CONNECT_TIMEOUT_MS);

    const onLine = (line) => {
      lastLines.push(line.trim());
      if (lastLines.length > KEPT_LINES) lastLines.shift();
      for (const member of run.members) member.onLog(line);
      if (line.includes('Registered tunnel connection')) {
        clearTimeout(timer);
        resolve();
      }
    };
    for (const output of [child.stdout, child.stderr]) {
      createInterface({ input: output, crlfDelay: Infinity }).on('line', onLine);
    }

    child.on('error', (err) => {
      clearTimeout(timer);
      reject(new Error(`Failed to launch cloudflared: ${err.message}`));
    });
    // `close` and not `exit`, so that the last lines, which say why, have been read.
    child.on('close', (code) => {
      clearTimeout(timer);
      const why = `cloudflared stopped running the tunnel "${run.tunnel}" (${code ?? 'signal'}): ${lastLines.join(' | ')}`;
      reject(new Error(why));
      if (run.closed || !run.connected) return;
      const members = [...run.members];
      close(run);
      for (const member of members) member.onLost(why);
    });
  });
}

async function open(run) {
  const port = await listen(run.server);
  if (run.closed) throw new Error('The share was stopped.');
  await connect(run, writeConfig(run, port));
  run.connected = true;
  return port;
}

/**
 * Puts a share on `tunnel`, starting it for the first one. `createServer` makes the local server that
 * answers for every share on it. `onLog` hears each line of `cloudflared`, and `onLost` why it ended
 * while the share was on it. `ready` gives the local port once the tunnel is connected, and `leave`
 * takes the share off again: the tunnel stops with the last one.
 */
export function joinNamedTunnel(tunnel, { createServer, onLog, onLost }) {
  let run = runs.get(tunnel);
  if (!run) {
    run = { tunnel, members: new Set(), server: createServer(), child: null, folder: '', closed: false, connected: false };
    runs.set(tunnel, run);
    // One that did not start is let go of at once, so that the next share does not get it.
    run.ready = open(run).catch((err) => {
      close(run);
      throw err;
    });
  }
  const joined = run;
  const member = { onLog, onLost };
  joined.members.add(member);
  const leave = () => {
    joined.members.delete(member);
    if (joined.members.size === 0) close(joined);
  };
  return { ready: joined.ready, leave };
}
