//! Node.js `--require` preload script enforcing Windows network isolation for both
//! `permissions.network: false` (all network blocked) and named-server allowlists (only
//! connections to `icebowd`'s local loopback proxy port are permitted).

pub(super) const NODE_NO_NET_PRELOAD: &str = r#"'use strict';
const rawProxyPort = process.env.ICEBOW_PROXY_PORT;
delete process.env.ICEBOW_PROXY_PORT;
const hasProxy = typeof rawProxyPort === 'string' && rawProxyPort.length > 0;
const proxyPort = hasProxy ? Number(rawProxyPort) : 0;
if (hasProxy && (!Number.isInteger(proxyPort) || proxyPort < 1 || proxyPort > 65535)) {
  throw new Error('Invalid Icebow plugin proxy port.');
}
const err = () => {
  const e = new Error(
    hasProxy
      ? 'Direct network access is blocked by plugin permissions; connect only through the configured proxy.'
      : 'Network access is blocked by plugin permissions (`permissions.network: false`).'
  );
  e.code = 'EACCES';
  return e;
};
const denySync = () => { throw err(); };
const denyCb = (...args) => {
  const cb = args.find((a) => typeof a === 'function');
  if (cb) queueMicrotask(() => cb(err()));
  else throw err();
};
const denyPromise = () => Promise.reject(err());
const allowedSockets = new WeakSet();
// Denies all that `mod` has but `kept`, as Node.js comes to have more ways to a raw socket, such as
// `net.BoundSocket`.
const keepOnly = (mod, kept) => {
  for (const name of Object.getOwnPropertyNames(mod)) {
    if (!kept.includes(name)) {
      Object.defineProperty(mod, name, {
        value: function () { throw err(); }, enumerable: true, writable: true, configurable: true,
      });
    }
  }
};

const extractProxyConnect = (args) => {
  if (!hasProxy) return null;
  const norm = Array.isArray(args[0]) ? args[0] : args;
  const first = norm[0];
  let port;
  let cb;
  let optsObj = null;
  if (typeof first === 'object' && first !== null) {
    if (first.path != null || first.fd != null) return null;
    port = Number(first.port);
    optsObj = first;
    cb = typeof norm[1] === 'function' ? norm[1] : undefined;
  } else if (typeof first === 'number' || (typeof first === 'string' && /^\d+$/.test(first))) {
    port = Number(first);
    cb = norm.find((a) => typeof a === 'function');
  } else {
    return null;
  }
  // Node.js 26 gives the proxy's port with the name of the server it is asked for. Whatever host it is,
  // the fresh options below lead to the proxy, and no getter or `Proxy` in the given ones can change that.
  if (port !== proxyPort) return null;
  const clean = { host: '127.0.0.1', port: proxyPort, family: 4, autoSelectFamily: false };
  if (optsObj) {
    if (typeof optsObj.noDelay === 'boolean') clean.noDelay = optsObj.noDelay;
    if (typeof optsObj.keepAlive === 'boolean') clean.keepAlive = optsObj.keepAlive;
    if (typeof optsObj.keepAliveInitialDelay === 'number') clean.keepAliveInitialDelay = optsObj.keepAliveInitialDelay;
    if (typeof optsObj.allowHalfOpen === 'boolean') clean.allowHalfOpen = optsObj.allowHalfOpen;
    if (typeof optsObj.timeout === 'number') clean.timeout = optsObj.timeout;
    if (optsObj.signal && typeof optsObj.signal === 'object') clean.signal = optsObj.signal;
  }
  return cb ? [clean, cb] : [clean];
};

for (const m of ['node:net', 'net']) {
  const net = require(m);
  const origConnect = net.Socket.prototype.connect;
  net.Socket.prototype.connect = function (...args) {
    const cleanArgs = extractProxyConnect(args);
    if (cleanArgs) {
      allowedSockets.add(this);
      return origConnect.apply(this, cleanArgs);
    }
    const cb = args.find((a) => typeof a === 'function');
    if (cb) this.once('error', () => {});
    queueMicrotask(() => this.destroy(err()));
    return this;
  };
  net.Server.prototype.listen = function () {
    queueMicrotask(() => this.emit('error', err()));
    return this;
  };
  keepOnly(net, [
    '_normalizeArgs', 'BlockList', 'SocketAddress', 'Server', 'Socket', 'Stream',
    'connect', 'createConnection', 'createServer', 'isIP', 'isIPv4', 'isIPv6',
    'getDefaultAutoSelectFamily', 'setDefaultAutoSelectFamily',
    'getDefaultAutoSelectFamilyAttemptTimeout', 'setDefaultAutoSelectFamilyAttemptTimeout',
  ]);
}
for (const m of ['node:tls', 'tls']) {
  const tls = require(m);
  const origTlsConnect = tls.connect;
  tls.connect = hasProxy
    ? function (...args) {
        const opts = typeof args[0] === 'object' && args[0] !== null ? args[0] : null;
        const sock = opts && opts.socket;
        if (!sock || !allowedSockets.has(sock)) throw err();
        const clean = Object.assign(Object.create(null), opts, { socket: sock });
        delete clean.path;
        delete clean.fd;
        delete clean.lookup;
        const cb = typeof args[1] === 'function' ? args[1] : undefined;
        return cb ? origTlsConnect.call(this, clean, cb) : origTlsConnect.call(this, clean);
      }
    : denySync;
  tls.createServer = denySync;
}
for (const m of ['node:dgram', 'dgram']) {
  const dgram = require(m);
  dgram.Socket.prototype.bind = denySync;
  dgram.Socket.prototype.send = denyCb;
  dgram.Socket.prototype.connect = denyCb;
  keepOnly(dgram, []);
}
if (!hasProxy) {
  for (const m of ['node:http', 'http', 'node:https', 'https']) {
    const h = require(m);
    h.request = denySync;
    h.get = denySync;
  }
}
for (const m of ['node:http2', 'http2']) {
  try {
    const h2 = require(m);
    h2.connect = denySync;
    h2.createServer = denySync;
    h2.createSecureServer = denySync;
  } catch {}
}
for (const m of ['node:dns', 'dns']) {
  const dns = require(m);
  for (const fn of [
    'lookup', 'lookupService', 'resolve', 'resolve4', 'resolve6', 'resolveAny',
    'resolveCaa', 'resolveCname', 'resolveMx', 'resolveNaptr', 'resolveNs',
    'resolvePtr', 'resolveSoa', 'resolveSrv', 'resolveTxt', 'reverse',
  ]) {
    if (typeof dns[fn] === 'function') dns[fn] = denyCb;
    if (dns.promises && typeof dns.promises[fn] === 'function') dns.promises[fn] = denyPromise;
  }
  if (typeof dns.Resolver === 'function') {
    dns.Resolver = function Resolver() { throw err(); };
  }
  if (dns.promises && typeof dns.promises.Resolver === 'function') {
    dns.promises.Resolver = function Resolver() { throw err(); };
  }
}
for (const m of ['node:child_process', 'child_process']) {
  const cp = require(m);
  for (const fn of ['spawn', 'exec', 'execFile', 'fork', 'spawnSync', 'execSync', 'execFileSync']) {
    cp[fn] = denySync;
  }
  cp.ChildProcess.prototype.spawn = denySync;
}
for (const m of ['node:worker_threads', 'worker_threads']) {
  try {
    const wt = require(m);
    wt.Worker = function Worker() { throw err(); };
  } catch {}
}
for (const m of ['node:inspector', 'inspector', 'node:inspector/promises']) {
  try {
    const ins = require(m);
    ins.open = denySync;
    ins.waitForDebugger = denySync;
  } catch {}
}
if (!hasProxy) {
  if (typeof globalThis.fetch === 'function') globalThis.fetch = denyPromise;
  if (typeof globalThis.WebSocket === 'function') globalThis.WebSocket = function () { throw err(); };
}
try {
  const mod = require('node:module');
  if (typeof mod.syncBuiltinESMExports === 'function') mod.syncBuiltinESMExports();
} catch {}
for (const prop of ['binding', '_linkedBinding', 'dlopen']) {
  try {
    Object.defineProperty(process, prop, {
      value: denySync,
      writable: false,
      configurable: false,
    });
  } catch {}
}
"#;
