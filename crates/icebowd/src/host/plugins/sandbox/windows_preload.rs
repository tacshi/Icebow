//! Node.js `--require` preload script enforcing Windows network isolation for both
//! `permissions.network: false` (all network blocked) and named-server allowlists (only
//! connections to `icebowd`'s local loopback proxy port are permitted).

pub(super) const NODE_NO_NET_PRELOAD: &str = r#"'use strict';
let isMainThread = true;
try { isMainThread = require('node:worker_threads').isMainThread !== false; } catch {}
const rawProxyPort = isMainThread ? process.env.ICEBOW_PROXY_PORT : undefined;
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
// Taken before the plugin runs, which may put its own in the place of `Function.prototype.call` to be
// handed what is called with it.
const { apply, defineProperty, getPrototypeOf } = Reflect;
const { add: addTo, has: isIn } = WeakSet.prototype;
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

// What a socket is made of is had from it (`socket._handle.constructor`), and would lead anywhere. So
// that is held to the same rule as the socket, and where every one of its kind finds it: its prototype.
{
  const net = require('node:net');
  // `options` is refused once the socket has its handle, and before it leads anywhere.
  const madeOf = (options) => {
    const socket = new net.Socket();
    socket.on('error', () => {});
    try { socket.connect(options); } catch {}
    const handle = socket._handle;
    socket.destroy();
    if (!handle) throw new Error('This version of Node.js has sockets that Icebow cannot hold to a plugin\'s permissions.');
    return getPrototypeOf(handle);
  };
  const hold = (proto, rules) => {
    for (const name of ['bind', 'bind6', 'connect', 'connect6', 'listen', 'open']) {
      const allowed = rules[name];
      const original = proto[name];
      if (typeof original !== 'function') continue;
      const held = function (...args) {
        const given = allowed && allowed(...args);
        if (!given) throw err();
        return apply(original, this, given);
      };
      if (!defineProperty(proto, name, { value: held, writable: false, configurable: false })) throw err();
    }
  };
  hold(madeOf({ host: '127.0.0.1', port: -1 }), {
    connect: (request, host, port) =>
      hasProxy && host === '127.0.0.1' && port === proxyPort && [request, '127.0.0.1', proxyPort],
  });
  // What the plugin reads and writes as its own input and output.
  hold(madeOf({ path: 1 }), { open: (fd) => (fd === 0 || fd === 1 || fd === 2) && [fd] });
}
for (const m of ['node:net', 'net']) {
  const net = require(m);
  const origConnect = net.Socket.prototype.connect;
  net.Socket.prototype.connect = function (...args) {
    const cleanArgs = extractProxyConnect(args);
    if (cleanArgs) {
      apply(addTo, allowedSockets, [this]);
      return apply(origConnect, this, cleanArgs);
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
        if (!sock || !apply(isIn, allowedSockets, [sock])) throw err();
        const clean = Object.assign(Object.create(null), opts, { socket: sock });
        delete clean.path;
        delete clean.fd;
        delete clean.lookup;
        const cb = typeof args[1] === 'function' ? args[1] : undefined;
        return apply(origTlsConnect, this, cb ? [clean, cb] : [clean]);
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
// Each of these hands out what sockets are made of, or reads what the functions here hold. Node.js
// builds some of what is kept from what is denied, so that is built first.
{
  const { AsyncLocalStorage } = require('node:async_hooks');
  new AsyncLocalStorage().run(0, () => {});
  const inspectors = ['node:inspector', 'node:inspector/promises'].map((m) => {
    try { return require(m); } catch { return {}; }
  });
  for (const inspector of inspectors) keepOnly(inspector, ['close', 'console', 'url']);
  keepOnly(require('node:async_hooks'), [
    'AsyncLocalStorage', 'AsyncResource', 'asyncWrapProviders', 'executionAsyncId', 'triggerAsyncId',
  ]);
  require('node:v8').setFlagsFromString = denySync;
}
// Block native extension loaders (`node:sqlite`, `node:ffi`) and loader worker threads
// (`node:module` `register` / `registerHooks`, which would otherwise re-run preload with a
// plugin-forged `process.env.ICEBOW_PROXY_PORT`).
{
  const origEmitWarning = process.emitWarning;
  process.emitWarning = () => {};
  try {
    try {
      const sqlite = require('node:sqlite');
      for (const ctor of [sqlite.Database, sqlite.DatabaseSync]) {
        if (!ctor || !ctor.prototype) continue;
        for (const fn of ['loadExtension', 'enableLoadExtension']) {
          if (fn in ctor.prototype) {
            defineProperty(ctor.prototype, fn, { value: denySync, writable: false, configurable: false });
          }
        }
      }
    } catch {}
    try {
      const ffi = require('node:ffi');
      if (ffi.DynamicLibrary && ffi.DynamicLibrary.prototype) {
        keepOnly(ffi.DynamicLibrary.prototype, []);
      }
      keepOnly(ffi, []);
    } catch {}
  } finally {
    process.emitWarning = origEmitWarning;
  }
}
for (const m of ['node:module', 'module']) {
  try {
    const mod = require(m);
    for (const fn of ['register', 'registerHooks']) {
      if (typeof mod[fn] === 'function') {
        defineProperty(mod, fn, { value: denySync, writable: false, configurable: false });
      }
    }
    if (mod._extensions && typeof mod._extensions === 'object') {
      defineProperty(mod._extensions, '.node', { value: denySync, writable: false, configurable: false });
    }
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
for (const prop of ['binding', '_linkedBinding', 'dlopen', '_getActiveHandles', '_getActiveRequests']) {
  try {
    Object.defineProperty(process, prop, {
      value: denySync,
      writable: false,
      configurable: false,
    });
  } catch {}
}
"#;

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::NODE_NO_NET_PRELOAD;

    #[test]
    fn preload_blocks_native_loaders_and_module_register_proxy_forgery() {
        let dir = std::env::temp_dir().join(format!("icebow-preload-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let preload = dir.join("preload.cjs");
        std::fs::write(&preload, NODE_NO_NET_PRELOAD).unwrap();
        let script = r#"
const assertBlocked = (label, fn) => {
  try {
    fn();
    throw new Error(`${label} unexpectedly succeeded`);
  } catch (e) {
    if (e.code !== 'EACCES') throw new Error(`${label} threw non-EACCES: ${e.code || e.message}`);
  }
};
// 1. node:module register (prevents loader worker thread re-reading forged ICEBOW_PROXY_PORT)
process.env.ICEBOW_PROXY_PORT = '12345';
const mod = require('node:module');
assertBlocked('module.register', () => mod.register('data:text/javascript,', 'file:///'));
// 2. node:sqlite loadExtension / enableLoadExtension (DatabaseSync and Database)
let sqlite;
try { sqlite = require('node:sqlite'); } catch {}
if (sqlite) {
  const db = new sqlite.DatabaseSync(':memory:', { allowExtension: true });
  assertBlocked('DatabaseSync.loadExtension', () => db.loadExtension('nonexistent'));
  assertBlocked('DatabaseSync.enableLoadExtension', () => db.enableLoadExtension(true));
  db.close();
  if (sqlite.Database) {
    const db2 = new sqlite.Database(':memory:', { allowExtension: true });
    assertBlocked('Database.loadExtension', () => db2.loadExtension('nonexistent'));
    assertBlocked('Database.enableLoadExtension', () => db2.enableLoadExtension(true));
    db2.close();
  }
}
// 3. node:ffi native code execution (Node 26+)
let ffi;
try { ffi = require('node:ffi'); } catch {}
if (ffi) {
  assertBlocked('ffi.dlopen', () => ffi.dlopen('libc.so.6', {}));
  assertBlocked('ffi.DynamicLibrary', () => new ffi.DynamicLibrary('libc.so.6'));
}
console.log('ALL_BLOCKED');
"#;
        let out = Command::new("node")
            .arg("--require")
            .arg(&preload)
            .arg("-e")
            .arg(script)
            .output()
            .expect("node must be available");
        let _ = std::fs::remove_dir_all(&dir);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "preload test failed:\nstdout: {stdout}\nstderr: {stderr}");
        assert!(stdout.contains("ALL_BLOCKED"), "missing marker:\nstdout: {stdout}\nstderr: {stderr}");
        assert!(!stderr.contains("ExperimentalWarning"), "preload leaked warning to stderr: {stderr}");
    }
}
