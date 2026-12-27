import { spawn, spawnSync } from 'node:child_process';
import { createInterface } from 'node:readline';

const TAILSCALE_HTTPS_PORTS = [8443, 10000, 443];
const PROVIDER_CACHE_MS = 15000;
const DEFAULT_MINUTES = 60;
const MAX_MINUTES = 24 * 60;
// How a tunnel reaches Tailscale: private to the person's own devices, or public.
const TAILSCALE_WAYS = { 'tailscale-private': 'serve', tailscale: 'funnel' };

let nextRpcId = 1;
const pendingHostCalls = new Map();
const tunnels = new Map(); // port -> { port, httpsPort, label, session, provider, url, status, expiresAt, logs, child, timer, expiry }
const detectedServers = new Map(); // `${session}:${port}` -> { session, port, name, url }

let cachedProviders = { cloudflared: false, tailscale: false, tailscaleDnsName: '' };
let cachedProvidersAt = 0;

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
      timeout: 1500,
      encoding: 'utf8',
    });
    if (res.status !== 0 || !res.stdout) return { ready: false, dnsName: '' };
    const parsed = JSON.parse(res.stdout);
    const ready = Boolean(parsed && parsed.BackendState === 'Running');
    const dnsName = String(parsed?.Self?.DNSName || '').replace(/\.$/, '');
    return { ready, dnsName };
  } catch {
    return { ready: false, dnsName: '' };
  }
}

function detectProviders({ force = false } = {}) {
  const now = Date.now();
  if (!force && cachedProvidersAt > 0 && now - cachedProvidersAt < PROVIDER_CACHE_MS) {
    return cachedProviders;
  }
  const ts = probeTailscale();
  cachedProviders = {
    cloudflared: hasBinary('cloudflared'),
    tailscale: ts.ready,
    tailscaleDnsName: ts.dnsName,
  };
  cachedProvidersAt = now;
  return cachedProviders;
}

function hostCall(method, params, timeoutMs = 30000) {
  return new Promise((resolve, reject) => {
    if (stdinClosed) {
      reject(new Error('Host stdin closed'));
      return;
    }
    const id = nextRpcId++;
    const timer = setTimeout(() => {
      if (pendingHostCalls.delete(id)) {
        reject(new Error(`Host RPC ${method} timed out`));
      }
    }, timeoutMs);
    pendingHostCalls.set(id, {
      resolve: (val) => {
        clearTimeout(timer);
        resolve(val);
      },
      reject: (err) => {
        clearTimeout(timer);
        reject(err);
      },
    });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
}

function serializeState() {
  const prov = detectProviders();
  return {
    providers: { cloudflared: prov.cloudflared, tailscale: prov.tailscale },
    detectedServers: Array.from(detectedServers.values()),
    tunnels: Array.from(tunnels.values()).map((t) => ({
      port: t.port,
      label: t.label,
      session: t.session || null,
      provider: t.provider,
      url: t.url,
      status: t.status,
      expiresAt: t.expiresAt || null,
      logs: t.logs.slice(-12),
    })),
  };
}

async function syncDockBadge() {
  try {
    if (tunnels.size > 0) {
      await hostCall('dock.set_badge', { id: 'panel', count: tunnels.size, tone: 'live' });
    } else {
      await hostCall('dock.set_badge', { id: 'panel', clear: true });
    }
  } catch {
    // Dock badge is best-effort.
  }
}

async function pushCanvasState() {
  try {
    await hostCall('canvas.update', { id: 'panel', state: serializeState() });
  } catch {
    // Host canvas may be closed; next open seeds fresh state.
  }
  await syncDockBadge();
}

function appendLog(entry, line) {
  const clean = String(line || '').trim();
  if (!clean) return;
  entry.logs.push(clean);
  if (entry.logs.length > 30) entry.logs.shift();
}

function stopTunnel(port) {
  const entry = tunnels.get(port);
  if (!entry) return false;
  tunnels.delete(port);
  if (entry.timer) clearTimeout(entry.timer);
  if (entry.expiry) clearTimeout(entry.expiry);
  if (entry.rlOut) entry.rlOut.close();
  if (entry.rlErr) entry.rlErr.close();
  if (entry.child && !entry.child.killed) {
    entry.child.kill('SIGTERM');
  }
  const way = TAILSCALE_WAYS[entry.provider];
  if (way && entry.httpsPort) {
    try {
      spawnSync('tailscale', [way, `--https=${entry.httpsPort}`, 'off'], { stdio: 'ignore', timeout: 2000 });
    } catch {
      // Best-effort teardown of this port alone.
    }
  }
  return true;
}

function stopAllTunnels(filterFn = () => true) {
  const stopped = [];
  for (const [port, entry] of Array.from(tunnels.entries())) {
    if (filterFn(entry)) {
      stopTunnel(port);
      stopped.push(port);
    }
  }
  return stopped;
}

function tunnelMinutes(minutes) {
  if (minutes == null) return DEFAULT_MINUTES;
  const asked = Number(minutes);
  if (!Number.isInteger(asked) || asked < 1 || asked > MAX_MINUTES) {
    throw new Error(`minutes must be an integer between 1 and ${MAX_MINUTES}.`);
  }
  return asked;
}

function closeAfter(entry, minutes) {
  entry.expiresAt = Date.now() + minutes * 60 * 1000;
  entry.expiry = setTimeout(() => {
    if (tunnels.get(entry.port) !== entry) return;
    stopTunnel(entry.port);
    pushCanvasState();
  }, minutes * 60 * 1000);
}

// Admin, debug, database, and Icebow daemon ports that must never be exposed through a preview tunnel.
const DENIED_TUNNEL_PORTS = new Set([
  2375, 2376, 3306, 3389, 5037, 5432, 5900, 6379, 9200, 9222, 9229, 11211, 27017, 44330,
]);

async function openTunnel({ port, provider = 'auto', label = '', session = null, minutes = null }) {
  const numPort = Number(port);
  if (!Number.isInteger(numPort) || numPort < 1024 || numPort > 65535) {
    throw new Error('Port must be an integer between 1024 and 65535.');
  }
  if (DENIED_TUNNEL_PORTS.has(numPort)) {
    throw new Error(`Port ${numPort} is a sensitive debug, database, or daemon port and cannot be tunneled.`);
  }
  const openFor = tunnelMinutes(minutes);
  stopTunnel(numPort);
  const prov = detectProviders({ force: true });

  let chosen = provider;
  if (chosen === 'auto') {
    if (prov.tailscale) {
      chosen = 'tailscale-private';
    } else if (prov.cloudflared) {
      throw new Error(
        'Tailscale is not active for a private tailnet preview. Pass provider="cloudflared" explicitly to open a public Cloudflare tunnel.',
      );
    } else {
      throw new Error('Neither `cloudflared` nor `tailscale` was found or active.');
    }
  }

  if (chosen === 'loopback') {
    const entry = {
      port: numPort,
      label: label || `port-${numPort}`,
      session,
      provider: 'loopback',
      url: `http://127.0.0.1:${numPort}`,
      status: 'live',
      logs: [`Loopback preview active on http://127.0.0.1:${numPort}`],
      child: null,
    };
    tunnels.set(numPort, entry);
    await pushCanvasState();
    return entry;
  }

  if (chosen === 'cloudflared') {
    return startCloudflared(numPort, label, session, openFor);
  }
  if (TAILSCALE_WAYS[chosen]) {
    return startTailscale(numPort, label, session, chosen, openFor);
  }
  throw new Error(`Unsupported tunnel provider: ${chosen}`);
}

function startCloudflared(port, label, session, minutes) {
  return new Promise((resolve, reject) => {
    const child = spawn(
      'cloudflared',
      ['tunnel', '--url', `http://127.0.0.1:${port}`, '--no-autoupdate'],
      { stdio: ['ignore', 'pipe', 'pipe'] },
    );
    const entry = {
      port,
      label: label || `localhost:${port}`,
      session,
      provider: 'cloudflared',
      url: '',
      status: 'starting',
      logs: [],
      child,
    };
    tunnels.set(port, entry);
    closeAfter(entry, minutes);
    let settled = false;

    const timer = setTimeout(async () => {
      if (!settled) {
        settled = true;
        await pushCanvasState();
        resolve(entry);
      }
    }, 10000);
    entry.timer = timer;

    const onLine = async (line) => {
      appendLog(entry, line);
      const match = String(line).match(/https:\/\/[a-z0-9-]+\.trycloudflare\.com/i);
      if (match && !entry.url) {
        entry.url = match[0];
        entry.status = 'live';
        if (!settled) {
          settled = true;
          clearTimeout(timer);
          await pushCanvasState();
          resolve(entry);
        } else {
          await pushCanvasState();
        }
      }
    };

    entry.rlOut = createInterface({ input: child.stdout, crlfDelay: Infinity });
    entry.rlErr = createInterface({ input: child.stderr, crlfDelay: Infinity });
    entry.rlOut.on('line', onLine);
    entry.rlErr.on('line', onLine);
    child.on('error', (err) => {
      clearTimeout(timer);
      if (entry.rlOut) entry.rlOut.close();
      if (entry.rlErr) entry.rlErr.close();
      if (tunnels.get(port) === entry) tunnels.delete(port);
      if (!settled) {
        settled = true;
        reject(new Error(`Failed to launch cloudflared: ${err.message}`));
      }
    });
    child.on('exit', async (code) => {
      if (entry.rlOut) entry.rlOut.close();
      if (entry.rlErr) entry.rlErr.close();
      if (tunnels.get(port) === entry) {
        entry.status = 'stopped';
        appendLog(entry, `cloudflared exited (${code ?? 'signal'})`);
        tunnels.delete(port);
        await pushCanvasState();
      }
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(new Error(`cloudflared exited early (code ${code ?? 'unknown'}).`));
      }
    });
  });
}

// Every HTTPS port in a `tailscale serve status --json` answer, counting the ones a `serve` or
// `funnel` still running in someone's terminal holds (nested under `Foreground`).
function tailscalePortsIn(config, ports = new Set()) {
  if (!config || typeof config !== 'object') return ports;
  for (const key of Object.keys(config.TCP || {})) ports.add(Number(key));
  for (const key of Object.keys(config.Web || {})) {
    const match = key.match(/:(\d+)$/);
    if (match) ports.add(Number(match[1]));
  }
  for (const held of Object.values(config.Foreground || {})) tailscalePortsIn(held, ports);
  return ports;
}

function usedTailscalePorts() {
  const res = spawnSync('tailscale', ['serve', 'status', '--json'], {
    stdio: ['ignore', 'pipe', 'ignore'],
    timeout: 3000,
    encoding: 'utf8',
  });
  try {
    if (res.status === 0) return tailscalePortsIn(JSON.parse(res.stdout || '{}'));
  } catch {
    // Said below.
  }
  throw new Error(
    'Could not check which HTTPS ports Tailscale already serves, so nothing was opened that might replace one of them.',
  );
}

function allocateTailscaleHttpsPort() {
  const used = usedTailscalePorts();
  for (const t of tunnels.values()) {
    if (t.httpsPort) used.add(t.httpsPort);
  }
  const found = TAILSCALE_HTTPS_PORTS.find((p) => !used.has(p));
  if (!found) {
    throw new Error('All the HTTPS ports Tailscale offers here (8443, 10000, 443) are already in use.');
  }
  return found;
}

function startTailscale(port, label, session, provider, minutes) {
  const way = TAILSCALE_WAYS[provider];
  const httpsPort = allocateTailscaleHttpsPort();
  const prov = detectProviders();
  const fallbackUrl = prov.tailscaleDnsName
    ? httpsPort === 443
      ? `https://${prov.tailscaleDnsName}`
      : `https://${prov.tailscaleDnsName}:${httpsPort}`
    : '';
  return new Promise((resolve, reject) => {
    const child = spawn('tailscale', [way, `--https=${httpsPort}`, `http://127.0.0.1:${port}`], {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const entry = {
      port,
      httpsPort,
      label: label || `localhost:${port}`,
      session,
      provider,
      url: '',
      status: 'starting',
      logs: [],
      child,
      timer: null,
    };
    tunnels.set(port, entry);
    closeAfter(entry, minutes);
    let settled = false;

    const timer = setTimeout(async () => {
      if (!settled) {
        settled = true;
        if (!entry.url && fallbackUrl) {
          entry.url = fallbackUrl;
          entry.status = 'live';
        }
        await pushCanvasState();
        resolve(entry);
      }
    }, 8000);
    entry.timer = timer;

    const onLine = async (line) => {
      appendLog(entry, line);
      // Tailscale waits for the person here; the address would answer nothing yet.
      if (/not enabled on your tailnet/i.test(String(line)) && !settled) {
        settled = true;
        stopTunnel(port);
        await pushCanvasState();
        reject(
          new Error(
            `Tailscale ${way} is not enabled on your tailnet. Run \`tailscale ${way} ${port}\` once and follow its link, or choose another provider.`,
          ),
        );
        return;
      }
      const match = String(line).match(/https:\/\/[a-z0-9.-]+\.ts\.net(?::\d+)?/i);
      if (match && !entry.url) {
        entry.url = match[0];
        entry.status = 'live';
        if (!settled) {
          settled = true;
          clearTimeout(timer);
          await pushCanvasState();
          resolve(entry);
        } else {
          await pushCanvasState();
        }
      }
    };

    entry.rlOut = createInterface({ input: child.stdout, crlfDelay: Infinity });
    entry.rlErr = createInterface({ input: child.stderr, crlfDelay: Infinity });
    entry.rlOut.on('line', onLine);
    entry.rlErr.on('line', onLine);
    child.on('error', (err) => {
      clearTimeout(timer);
      if (entry.rlOut) entry.rlOut.close();
      if (entry.rlErr) entry.rlErr.close();
      if (tunnels.get(port) === entry) tunnels.delete(port);
      if (!settled) {
        settled = true;
        reject(new Error(`Failed to launch tailscale ${way}: ${err.message}`));
      }
    });
    child.on('exit', async (code) => {
      if (entry.rlOut) entry.rlOut.close();
      if (entry.rlErr) entry.rlErr.close();
      if (tunnels.get(port) === entry) {
        if (code === 0 && (entry.url || fallbackUrl)) {
          if (!entry.url) entry.url = fallbackUrl;
          entry.status = 'live';
          if (!settled) {
            settled = true;
            clearTimeout(timer);
            await pushCanvasState();
            resolve(entry);
          }
          return;
        }
        tunnels.delete(port);
        await pushCanvasState();
      }
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(new Error(`tailscale ${way} exited early (code ${code ?? 'unknown'}).`));
      }
    });
  });
}

// Who can open a tunnel, said with its address.
const REACH = {
  'tailscale-private': 'Only devices on your tailnet can open it. For anyone else, open it again with `tailscale` or `cloudflared`.',
  tailscale: 'Anyone with the address can open it.',
  cloudflared: 'Anyone with the address can open it.',
};

async function handleAction(method, args, session) {
  if (method === 'open') {
    const opened = await openTunnel({
      port: args?.port,
      provider: args?.provider || 'auto',
      label: args?.label || '',
      session: session || null,
      minutes: args?.minutes,
    });
    const reach = REACH[opened.provider] || '';
    return {
      port: opened.port,
      provider: opened.provider,
      status: opened.status,
      url: opened.url,
      expiresAt: opened.expiresAt || null,
      text: opened.url
        ? `Preview tunnel live at ${opened.url} (forwarding 127.0.0.1:${opened.port} via ${opened.provider}). ${reach}`.trim()
        : `Preview tunnel starting on 127.0.0.1:${opened.port} via ${opened.provider}.`,
    };
  }
  if (method === 'list' || method === 'status') {
    detectProviders({ force: method === 'status' });
    return serializeState();
  }
  if (method === 'stop') {
    if (args?.port != null) {
      const removed = stopTunnel(Number(args.port));
      await pushCanvasState();
      return {
        stopped: removed ? [Number(args.port)] : [],
        text: removed ? `Stopped preview tunnel on port ${args.port}.` : `No active tunnel on port ${args.port}.`,
      };
    }
    const stopped = stopAllTunnels();
    await pushCanvasState();
    return {
      stopped,
      text: stopped.length ? `Stopped preview tunnels on ports: ${stopped.join(', ')}.` : 'No active preview tunnels.',
    };
  }
  throw new Error(`Unknown preview-tunnel method: ${method}`);
}

async function handleHook(event, payload) {
  if (event === 'dev_server.started' && payload?.port) {
    const key = `${payload.session || 'host'}:${payload.port}`;
    detectedServers.set(key, {
      session: payload.session || null,
      port: Number(payload.port),
      name: payload.name || `port-${payload.port}`,
      url: payload.url || `http://localhost:${payload.port}`,
    });
    await pushCanvasState();
  } else if (event === 'dev_server.stopped') {
    const stoppedList = Array.isArray(payload?.stopped) ? payload.stopped : [];
    let changed = false;
    for (const item of stoppedList) {
      if (item?.port) {
        if (detectedServers.delete(`${payload?.session || 'host'}:${item.port}`)) changed = true;
        if (stopTunnel(Number(item.port))) changed = true;
      }
    }
    if (changed) await pushCanvasState();
  } else if (event === 'session.settled' && payload?.session) {
    let changed = false;
    for (const [key, srv] of Array.from(detectedServers.entries())) {
      if (srv.session === payload.session) {
        detectedServers.delete(key);
        changed = true;
      }
    }
    if (stopAllTunnels((entry) => entry.session === payload.session).length > 0) changed = true;
    if (changed) await pushCanvasState();
  }
  return { ok: true };
}

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
let inFlight = 0;
let stdinClosed = false;
let shuttingDown = false;

function shutdownAndExit() {
  if (shuttingDown) return;
  shuttingDown = true;
  stopAllTunnels();
  process.exit(0);
}

function rejectAllPendingHostCalls() {
  for (const [id, pending] of Array.from(pendingHostCalls.entries())) {
    pendingHostCalls.delete(id);
    pending.reject(new Error('Host stdin closed'));
  }
}

function maybeExitOnEof() {
  if (stdinClosed && inFlight === 0) {
    shutdownAndExit();
  }
}

rl.on('close', () => {
  stdinClosed = true;
  rejectAllPendingHostCalls();
  maybeExitOnEof();
});
process.stdin.on('end', () => {
  stdinClosed = true;
  rejectAllPendingHostCalls();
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

  if (!frame.method) {
    if (frame.id != null && pendingHostCalls.has(frame.id)) {
      const pending = pendingHostCalls.get(frame.id);
      pendingHostCalls.delete(frame.id);
      if (frame.error) pending.reject(new Error(frame.error.message || 'Host RPC error'));
      else pending.resolve(frame.result);
    }
    return;
  }

  inFlight += 1;
  const hasId = frame.id !== undefined && frame.id !== null;
  const reply = (result) => {
    if (hasId) process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: frame.id, result }) + '\n');
  };
  const fail = (err) => {
    if (!hasId) return;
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
      reply({ protocol: 'icebow-plugin/1' });
      setImmediate(() => {
        detectProviders({ force: true });
        pushCanvasState();
      });
    } else if (frame.method === 'plugin.call') {
      reply(await handleAction(frame.params?.method, frame.params?.params, frame.params?.session));
    } else if (frame.method === 'plugin.tool_call') {
      reply(await handleAction(frame.params?.tool, frame.params?.arguments, frame.params?.session));
    } else if (frame.method === 'plugin.hook') {
      reply(await handleHook(frame.params?.event, frame.params?.payload));
    } else if (frame.method === 'plugin.canvas_event') {
      if (frame.params?.action === 'stop' && frame.params?.payload?.port) {
        stopTunnel(Number(frame.params.payload.port));
        await pushCanvasState();
      }
      reply({ ok: true });
    } else if (frame.method === 'plugin.shutdown') {
      stopAllTunnels();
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
