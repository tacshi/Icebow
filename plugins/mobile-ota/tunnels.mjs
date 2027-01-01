import { execFile, spawn } from 'node:child_process';
import dns from 'node:dns/promises';
import http from 'node:http';
import https from 'node:https';
import os from 'node:os';
import { createInterface } from 'node:readline';

export const TAILSCALE_HTTPS_PORTS = [8443, 10000, 443];
export const SHARE_HEADER = 'x-icebow-ota';

const VERIFY_PROBE_TIMEOUT_MS = 4000;
const AUTH_NS_CACHE_TTL_MS = 10 * 60 * 1000;
const PROVIDER_CACHE_MS = 15000;

const authNsCache = new Map();
let cachedProviders = { tailscale: false, tailscaleDnsName: '', cloudflared: false, lan: false, lanIp: '' };
let cachedProvidersAt = 0;
let detectInFlight = null;

function execFileAsync(command, args, options = {}) {
  return new Promise((resolve) => {
    execFile(command, args, { encoding: 'utf8', ...options }, (err, stdout) => {
      resolve({ ok: !err, stdout: typeof stdout === 'string' ? stdout : '' });
    });
  });
}

async function hasBinary(bin) {
  const probe = process.platform === 'win32' ? 'where' : 'which';
  const res = await execFileAsync(probe, [bin], { timeout: 1500 });
  return res.ok;
}

async function probeTailscale() {
  if (!(await hasBinary('tailscale'))) return { ready: false, dnsName: '' };
  try {
    const res = await execFileAsync('tailscale', ['status', '--json'], { timeout: 2000, maxBuffer: 8 * 1024 * 1024 });
    if (!res.ok || !res.stdout) return { ready: false, dnsName: '' };
    const parsed = JSON.parse(res.stdout);
    const ready = Boolean(parsed && parsed.BackendState === 'Running');
    const rawDns = String(parsed?.Self?.DNSName || '').replace(/\.$/, '');
    return { ready, dnsName: rawDns };
  } catch {
    return { ready: false, dnsName: '' };
  }
}

export function stopTailscalePort(subcmd, httpsPort) {
  return execFileAsync('tailscale', [subcmd, `--https=${httpsPort}`, 'off'], { timeout: 2000 });
}

function isTailscaleCgnat(ip) {
  const parts = ip.split('.').map(Number);
  return parts.length === 4 && parts[0] === 100 && parts[1] >= 64 && parts[1] <= 127;
}

function isPrivateLanIpv4(ip) {
  const parts = ip.split('.').map(Number);
  if (parts.length !== 4 || parts.some((n) => !Number.isInteger(n) || n < 0 || n > 255)) return false;
  if (parts[0] === 192 && parts[1] === 168) return true;
  if (parts[0] === 10) return true;
  if (parts[0] === 172 && parts[1] >= 16 && parts[1] <= 31) return true;
  return false;
}

export function detectLanAddress() {
  let ifaces;
  try {
    ifaces = os.networkInterfaces();
  } catch {
    return '';
  }
  const candidates = [];
  for (const [name, list] of Object.entries(ifaces || {})) {
    if (!Array.isArray(list)) continue;
    const lower = name.toLowerCase();
    if (/^(lo|utun|tun|tap|tailscale|docker|veth|br-|virbr|vmnet|vboxnet|awdl|llw|bridge)/.test(lower)) {
      continue;
    }
    for (const addr of list) {
      if (!addr || addr.internal) continue;
      if (addr.family !== 'IPv4' && addr.family !== 4) continue;
      const ip = String(addr.address || '').trim();
      if (!ip || ip.startsWith('127.') || ip.startsWith('169.254.') || isTailscaleCgnat(ip)) continue;
      let score = isPrivateLanIpv4(ip) ? 100 : 20;
      if (/^(en0|wlan0|wlp|wi-fi|wifi|eth0)/.test(lower)) score += 30;
      if (ip.startsWith('192.168.')) score += 10;
      candidates.push({ ip, score });
    }
  }
  candidates.sort((a, b) => b.score - a.score);
  return candidates[0]?.ip || '';
}

export async function detectProviders({ force = false } = {}) {
  const now = Date.now();
  if (!force && cachedProvidersAt > 0 && now - cachedProvidersAt < PROVIDER_CACHE_MS) {
    return cachedProviders;
  }
  if (!force && detectInFlight) {
    return detectInFlight;
  }
  const run = (async () => {
    const [ts, cloudflared] = await Promise.all([probeTailscale(), hasBinary('cloudflared')]);
    const lanIp = detectLanAddress();
    cachedProviders = {
      tailscale: ts.ready,
      tailscaleDnsName: ts.dnsName,
      cloudflared,
      lan: Boolean(lanIp),
      lanIp,
    };
    cachedProvidersAt = Date.now();
    return cachedProviders;
  })().finally(() => {
    if (detectInFlight === run) detectInFlight = null;
  });
  detectInFlight = run;
  return run;
}

export function getCachedProviders() {
  return cachedProviders;
}

// Every HTTPS port in a `tailscale serve status --json` answer, counting the ones a `serve` or
// `funnel` still running in someone's terminal holds (nested under `Foreground`).
export function tailscalePortsIn(config, ports = new Set()) {
  if (!config || typeof config !== 'object') return ports;
  for (const key of Object.keys(config.TCP || {})) ports.add(Number(key));
  for (const key of Object.keys(config.Web || {})) {
    const match = key.match(/:(\d+)$/);
    if (match) ports.add(Number(match[1]));
  }
  for (const held of Object.values(config.Foreground || {})) tailscalePortsIn(held, ports);
  return ports;
}

async function probeBusyTailscalePorts() {
  const res = await execFileAsync('tailscale', ['serve', 'status', '--json'], {
    timeout: 3000,
    maxBuffer: 8 * 1024 * 1024,
  });
  try {
    if (res.ok) return tailscalePortsIn(JSON.parse(res.stdout || '{}'));
  } catch {
    // Said below.
  }
  throw new Error(
    'Could not check which HTTPS ports Tailscale already serves, so nothing was opened that might replace one of them.',
  );
}

export async function pickUnusedTailscalePort(shares) {
  const used = await probeBusyTailscalePorts();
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

async function resolveAuthoritativeServers(zone) {
  const now = Date.now();
  const cached = authNsCache.get(zone);
  if (cached && cached.expiresAt > now) return cached.ips;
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
    // Fall back to direct HTTPS probe.
  }
  return null;
}

export async function checkTryCloudflareAuthoritativeDns(hostname) {
  const nsIps = await resolveAuthoritativeServers('trycloudflare.com');
  if (!nsIps || nsIps.length === 0) return { status: 'skip' };
  const resolver = new dns.Resolver({ timeout: 3000, tries: 1 });
  resolver.setServers(nsIps);
  try {
    const addrs = await resolver.resolve4(hostname);
    if (Array.isArray(addrs) && addrs.length > 0) return { status: 'resolved', addresses: addrs };
    return { status: 'not_found', reason: 'authoritative DNS returned no A records' };
  } catch (err) {
    if (err?.code === 'ENODATA') {
      try {
        const v6 = await resolver.resolve6(hostname);
        if (Array.isArray(v6) && v6.length > 0) return { status: 'resolved', addresses: v6 };
      } catch {
        // Treat as not yet published.
      }
      return { status: 'not_found', reason: 'authoritative DNS returned ENODATA' };
    }
    if (err?.code === 'ENOTFOUND') {
      return { status: 'not_found', reason: 'authoritative DNS returned NXDOMAIN' };
    }
    return { status: 'skip', reason: err?.code || err?.message || 'authoritative DNS unavailable' };
  }
}

export function probeHttpHead(targetUrl, expectedShareId, timeoutMs = VERIFY_PROBE_TIMEOUT_MS) {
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
          'User-Agent': 'icebow-mobile-ota-probe/1',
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

export async function probeShareReady(entry) {
  if (!entry.baseUrl) return { ready: false, reason: 'tunnel URL not yet allocated' };
  const installUrl = `${entry.baseUrl}/t/${entry.token}/install.html`;
  let hostname = '';
  try {
    hostname = new URL(entry.baseUrl).hostname.toLowerCase();
  } catch {
    return { ready: false, reason: 'invalid baseUrl' };
  }
  if (hostname.endsWith('.trycloudflare.com')) {
    const dnsCheck = await checkTryCloudflareAuthoritativeDns(hostname);
    if (dnsCheck.status === 'not_found') return { ready: false, reason: dnsCheck.reason };
  }
  return probeHttpHead(installUrl, entry.id);
}

export function attachTunnelProcess(
  entry,
  { command, args, urlRegex, timeoutMs, fallbackUrl, onExitLabel },
  { shares, appendLog, pushCanvasState, stopShare, startVerification, postLostCard },
) {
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
        if (settled) {
          const when = wasPending ? ' before the link became reachable' : '';
          const why = `${onExitLabel} exited (${code ?? 'signal'})${when}${recent ? `: ${recent}` : ''}.`;
          await postLostCard(entry, wasPending, why);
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

export function providerNote(provider, platform) {
  const isAndroid = platform === 'android';
  if (provider === 'tailscale-serve') {
    return isAndroid
      ? 'Private to your tailnet (requires the Tailscale app active on Android; use `tailscale-funnel`, `cloudflared`, or `lan` without Tailscale).'
      : 'Private to your tailnet (requires the system Tailscale VPN app on iPhone/iPad; use `tailscale-funnel` or `cloudflared` for cellular without system Tailscale).';
  }
  if (provider === 'tailscale-funnel') {
    return 'Public Tailscale Funnel HTTPS with a single-use random token URL (works over cellular without VPN).';
  }
  if (provider === 'cloudflare-tunnel') {
    return 'Public Cloudflare Tunnel HTTPS at your own hostname with a single-use random token URL (works over cellular without VPN).';
  }
  if (provider === 'cloudflared') {
    return 'Public Cloudflare Quick Tunnel HTTPS with a single-use random token URL (works over cellular without VPN).';
  }
  if (provider === 'lan') {
    return 'Local Wi-Fi LAN HTTP (Android phone must be on the same Wi-Fi network as this computer).';
  }
  return 'Local loopback only (for testing on this computer).';
}
