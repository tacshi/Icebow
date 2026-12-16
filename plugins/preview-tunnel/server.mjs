import { spawn, spawnSync } from 'node:child_process';
import { createInterface } from 'node:readline';

let nextRpcId = 1;
const pendingHostCalls = new Map();
const tunnels = new Map(); // port -> { port, label, session, provider, url, status, logs, child }
const detectedServers = new Map(); // `${session}:${port}` -> { session, port, name, url }

function hasBinary(bin) {
  const probe = process.platform === 'win32' ? 'where' : 'which';
  const res = spawnSync(probe, [bin], { stdio: 'ignore', timeout: 1500 });
  return res.status === 0;
}

function isTailscaleReady() {
  if (!hasBinary('tailscale')) return false;
  try {
    const res = spawnSync('tailscale', ['status', '--json'], {
      stdio: ['ignore', 'pipe', 'ignore'],
      timeout: 1500,
      encoding: 'utf8',
    });
    if (res.status !== 0 || !res.stdout) return false;
    const parsed = JSON.parse(res.stdout);
    return Boolean(parsed && parsed.BackendState === 'Running');
  } catch {
    return false;
  }
}

function detectProviders() {
  return {
    cloudflared: hasBinary('cloudflared'),
    tailscale: isTailscaleReady(),
  };
}

const providers = detectProviders();

function hostCall(method, params) {
  return new Promise((resolve, reject) => {
    const id = nextRpcId++;
    pendingHostCalls.set(id, { resolve, reject });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
}

function serializeState() {
  return {
    providers,
    detectedServers: Array.from(detectedServers.values()),
    tunnels: Array.from(tunnels.values()).map((t) => ({
      port: t.port,
      label: t.label,
      session: t.session || null,
      provider: t.provider,
      url: t.url,
      status: t.status,
      logs: t.logs.slice(-12),
    })),
  };
}

async function pushCanvasState() {
  try {
    await hostCall('canvas.update', { id: 'panel', state: serializeState() });
  } catch {
    // Host canvas may be closed; next open seeds fresh state.
  }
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
  if (entry.rlOut) entry.rlOut.close();
  if (entry.rlErr) entry.rlErr.close();
  if (entry.child && !entry.child.killed) {
    entry.child.kill('SIGTERM');
  }
  if (entry.provider === 'tailscale') {
    try {
      spawnSync('tailscale', ['funnel', `--https=${entry.port}`, 'off'], { stdio: 'ignore', timeout: 2000 });
    } catch {
      // Best-effort Tailscale funnel teardown for this specific port.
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

async function openTunnel({ port, provider = 'auto', label = '', session = null }) {
  const numPort = Number(port);
  if (!Number.isInteger(numPort) || numPort < 1024 || numPort > 65535) {
    throw new Error('Port must be an integer between 1024 and 65535.');
  }
  stopTunnel(numPort);

  let chosen = provider;
  if (chosen === 'auto') {
    if (providers.cloudflared) chosen = 'cloudflared';
    else if (providers.tailscale) chosen = 'tailscale';
    else throw new Error('Neither `cloudflared` nor `tailscale` was found on PATH.');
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
    return startCloudflared(numPort, label, session);
  }
  if (chosen === 'tailscale') {
    return startTailscale(numPort, label, session);
  }
  throw new Error(`Unsupported tunnel provider: ${chosen}`);
}

function startCloudflared(port, label, session) {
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
    let settled = false;

    const timer = setTimeout(async () => {
      if (!settled) {
        settled = true;
        await pushCanvasState();
        resolve(entry);
      }
    }, 10000);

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
      tunnels.delete(port);
      if (!settled) {
        settled = true;
        reject(new Error(`Failed to launch cloudflared: ${err.message}`));
      }
    });
    child.on('exit', async (code) => {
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

function startTailscale(port, label, session) {
  return new Promise((resolve, reject) => {
    const child = spawn('tailscale', ['funnel', `--https=${port}`, String(port)], {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const entry = {
      port,
      label: label || `localhost:${port}`,
      session,
      provider: 'tailscale',
      url: '',
      status: 'starting',
      logs: [],
      child,
    };
    tunnels.set(port, entry);
    let settled = false;

    const timer = setTimeout(async () => {
      if (!settled) {
        settled = true;
        await pushCanvasState();
        resolve(entry);
      }
    }, 8000);

    const onLine = async (line) => {
      appendLog(entry, line);
      const match = String(line).match(/https:\/\/[a-z0-9.-]+\.ts\.net[^\s]*/i);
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
      tunnels.delete(port);
      if (!settled) {
        settled = true;
        reject(new Error(`Failed to launch tailscale funnel: ${err.message}`));
      }
    });
    child.on('exit', async (code) => {
      if (tunnels.get(port) === entry) {
        tunnels.delete(port);
        await pushCanvasState();
      }
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(new Error(`tailscale funnel exited early (code ${code ?? 'unknown'}).`));
      }
    });
  });
}

async function handleAction(method, args, session) {
  if (method === 'open') {
    const opened = await openTunnel({
      port: args?.port,
      provider: args?.provider || 'auto',
      label: args?.label || '',
      session: session || null,
    });
    return {
      port: opened.port,
      provider: opened.provider,
      status: opened.status,
      url: opened.url,
      text: opened.url
        ? `Preview tunnel live at ${opened.url} (forwarding 127.0.0.1:${opened.port} via ${opened.provider}).`
        : `Preview tunnel starting on 127.0.0.1:${opened.port} via ${opened.provider}.`,
    };
  }
  if (method === 'list' || method === 'status') {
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

function maybeExitOnEof() {
  if (stdinClosed && inFlight === 0) {
    shutdownAndExit();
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
      reply({ protocol: 'icebow-plugin/1', providers });
      setImmediate(() => {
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
