// Regression tests for plugins/discord/server.mjs:
// B4 (silent dead socket reconnect), B6 (transient auth.get_token retry),
// B9 (5xx/network retry on outbound replies), B18 (clear dead resumeUrl + reset backoff on RESUMED),
// and surrogate-safe thread name truncation.
import assert from 'node:assert/strict';
import http from 'node:http';
import { test } from 'node:test';

import { createMockServer, createPluginHost, waitFor } from './host.mjs';

const discordHost = createPluginHost('discord');

const BASE_CONFIG = {
  listen_enabled: true,
  allowed_user_ids: '111',
  allowed_channels: '',
  create_threads: true,
  show_steps: false,
};

test('B4: Discord reconnects promptly after missed heartbeat ACK even when dead peer ignores close handshake', async () => {
  let wsCount = 0;
  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.url === '/gateway/bot') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ url: mock.wsUrl }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({}));
    },
    onWs: (conn) => {
      wsCount += 1;
      // First connection simulates a half-open dead peer: sends HELLO, then ignores heartbeats & close frames.
      conn.ignoreCloseHandshake = wsCount === 1;
      conn.sendJson({ op: 10, d: { heartbeat_interval: 80 } });
    },
  });

  try {
    const plugin = discordHost({
      env: {
        DISCORD_API_URL: mock.httpUrl,
        DISCORD_MIN_HEARTBEAT_MS: '80',
        DISCORD_BACKOFF_MS: '50',
      },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'bot-tok', credential: 'api_key' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });

    await waitFor('Discord opens second gateway connection after missed heartbeat ACK', () => wsCount >= 2, {
      timeoutMs: 3000,
    });
    assert.ok(wsCount >= 2);
  } finally {
    await mock.close();
  }
});

test('B6: Discord retries Gateway connection after transient auth.get_token failure', async () => {
  let wsCount = 0;
  let authCalls = 0;
  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.url === '/gateway/bot') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ url: mock.wsUrl }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({}));
    },
    onWs: (conn) => {
      wsCount += 1;
      conn.sendJson({ op: 10, d: { heartbeat_interval: 5000 } });
      if (wsCount === 1) {
        // Force a drop right after first connection so reconnect hits the transient auth failure.
        setTimeout(() => conn.close(4000), 30);
      }
    },
  });

  try {
    const plugin = discordHost({
      env: {
        DISCORD_API_URL: mock.httpUrl,
        DISCORD_BACKOFF_MS: '40',
      },
      answer: (method) => {
        if (method === 'auth.get_token') {
          authCalls += 1;
          if (authCalls === 2) throw new Error('Too many concurrent host requests');
          return { access_token: 'bot-tok', credential: 'api_key' };
        }
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });

    await waitFor('Discord reconnects after transient auth.get_token failure', () => wsCount >= 2, {
      timeoutMs: 3000,
    });
    assert.ok(authCalls >= 3, `expected >= 3 auth calls, got ${authCalls}`);
  } finally {
    await mock.close();
  }
});

test('B9: Discord retries transient 503 when posting chunked chat replies', async () => {
  const posted = [];
  let attempts = 0;
  const mock = await createMockServer({
    onHttp: (req, res, { bodyJson }) => {
      if (req.url === '/channels/999/messages' && req.method === 'POST') {
        attempts += 1;
        // Fail the second chunk once with 503 Service Unavailable.
        if (attempts === 2) {
          res.writeHead(503, { 'content-type': 'application/json' });
          res.end(JSON.stringify({ message: 'Service Unavailable' }));
          return;
        }
        posted.push(bodyJson.content);
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ id: `m-${attempts}` }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({}));
    },
  });

  try {
    const plugin = discordHost({
      env: {
        DISCORD_API_URL: mock.httpUrl,
        DISCORD_PACE_MS: '0',
        DISCORD_RETRY_MS: '20',
      },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'bot-tok', credential: 'api_key' };
        return undefined;
      },
    });
    // Start with listening enabled (empty allowed_user_ids avoids opening WS while hook relays).
    await plugin.ask('initialize', {
      config: { ...BASE_CONFIG, allowed_user_ids: '' },
      owns_host: true,
    });

    const longReply = `${'A'.repeat(1800)}\n\n${'B'.repeat(1800)}\n\n${'C'.repeat(400)}`;
    await plugin.ask('hook', {
      seq: 1,
      event: 'session.turn.after',
      session: 'w-1',
      payload: {
        origin_plugin: 'discord',
        origin_meta: { channelId: '999', isThread: true },
        turn: 1,
        finished: true,
        reply: longReply,
      },
    });

    await waitFor('all 3 reply chunks posted', () => posted.length === 3, { timeoutMs: 3000 });
    assert.equal(posted.length, 3);
    assert.ok(posted[0].includes('AAAA'));
    assert.ok(posted[1].includes('BBBB'));
    assert.ok(posted[2].includes('CCCC'));
  } finally {
    await mock.close();
  }
});

test('B18: Discord clears dead resume_gateway_url after failed connect and falls back to /gateway/bot', async () => {
  // Reserve and immediately close a port so the resume URL reliably refuses connections.
  const deadSrv = http.createServer();
  await new Promise((r) => deadSrv.listen(0, '127.0.0.1', r));
  const deadPort = deadSrv.address().port;
  await new Promise((r) => deadSrv.close(r));
  const deadResumeUrl = `ws://127.0.0.1:${deadPort}`;

  let gatewayBotCalls = 0;
  let wsCount = 0;
  let resumedCount = 0;
  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.url === '/gateway/bot') {
        gatewayBotCalls += 1;
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ url: mock.wsUrl }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({}));
    },
    onWs: (conn) => {
      wsCount += 1;
      conn.sendJson({ op: 10, d: { heartbeat_interval: 5000 } });
      conn.on('message', (raw) => {
        const msg = JSON.parse(raw);
        if (msg.op === 2) {
          // Send READY pointing to the dead resume host, then close to trigger resume.
          conn.sendJson({
            op: 0,
            s: 1,
            t: 'READY',
            d: { user: { id: '9999' }, session_id: 'sess-1', resume_gateway_url: deadResumeUrl },
          });
          setTimeout(() => conn.close(4000), 30);
        } else if (msg.op === 6) {
          resumedCount += 1;
          conn.sendJson({ op: 0, s: resumedCount + 1, t: 'RESUMED', d: {} });
          // Drop repeatedly after RESUMED: if backoff resets on RESUMED, 5 resumes finish fast (<1s)
          // instead of growing exponentially (40+80+160+320+640+1280 > 2.5s).
          if (resumedCount < 5) {
            setTimeout(() => conn.close(4000), 15);
          }
        }
      });
    },
  });

  try {
    const plugin = discordHost({
      env: {
        DISCORD_API_URL: mock.httpUrl,
        DISCORD_BACKOFF_MS: '60',
      },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'bot-tok', credential: 'api_key' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });

    const started = Date.now();
    await waitFor('Discord falls back to /gateway/bot and resets backoff across 5 RESUMED cycles', () => resumedCount >= 5, {
      timeoutMs: 3000,
    });
    assert.ok(Date.now() - started < 2400, 'backoff should reset on RESUMED instead of compounding exponentially');
    assert.ok(gatewayBotCalls >= 2, `expected /gateway/bot asked >= 2 times, got ${gatewayBotCalls}`);
    assert.ok(wsCount >= 6);
  } finally {
    await mock.close();
  }
});

test('Discord thread name truncation never splits a surrogate-pair emoji', async () => {
  let createdThreadName = null;
  let wsReady = false;
  const mock = await createMockServer({
    onHttp: (req, res, { bodyJson }) => {
      if (req.url === '/gateway/bot') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ url: mock.wsUrl }));
        return;
      }
      if (req.url === '/channels/777/messages/555/threads' && req.method === 'POST') {
        createdThreadName = bodyJson?.name;
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ id: '888' }));
        return;
      }
      res.writeHead(204).end();
    },
    onWs: (conn) => {
      conn.sendJson({ op: 10, d: { heartbeat_interval: 5000 } });
      conn.on('message', (raw) => {
        const msg = JSON.parse(raw);
        if (msg.op === 2) {
          conn.sendJson({
            op: 0,
            s: 1,
            t: 'READY',
            d: { user: { id: '9999' }, session_id: 'sess-e', resume_gateway_url: mock.wsUrl },
          });
          wsReady = true;
          // 89 ASCII chars + surrogate-pair emoji puts high surrogate at index 89 and low at index 90!
          conn.sendJson({
            op: 0,
            s: 2,
            t: 'MESSAGE_CREATE',
            d: {
              id: '555',
              channel_id: '777',
              guild_id: '100',
              author: { id: '111', bot: false },
              mentions: [{ id: '9999' }],
              content: `<@9999> ${'a'.repeat(89)}🚀more`,
            },
          });
        }
      });
    },
  });

  try {
    const plugin = discordHost({
      env: {
        DISCORD_API_URL: mock.httpUrl,
        DISCORD_DEBOUNCE_MS: '10',
      },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'bot-tok', credential: 'api_key' };
        if (method === 'sessions.create') return { session: 'w-emoji' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });

    await waitFor('thread created', () => wsReady && createdThreadName !== null, { timeoutMs: 3000 });
    assert.equal(createdThreadName.isWellFormed(), true, 'thread name must not contain lone surrogate');
    assert.ok(createdThreadName.length <= 90);
  } finally {
    await mock.close();
  }
});

test('Review #7: superseded Discord connectGateway finally block does not clear newer epoch connecting flag', async () => {
  let wsCount = 0;
  let authCall = 0;
  let releaseFirstAuth;
  const firstAuthGate = new Promise((r) => {
    releaseFirstAuth = r;
  });
  let releaseSecondAuth;
  const secondAuthGate = new Promise((r) => {
    releaseSecondAuth = r;
  });
  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.url === '/gateway/bot') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ url: mock.wsUrl }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({}));
    },
    onWs: (conn) => {
      wsCount += 1;
      conn.sendJson({ op: 10, d: { heartbeat_interval: 5000 } });
    },
  });

  try {
    const plugin = discordHost({
      env: { DISCORD_API_URL: mock.httpUrl },
      answer: async (method) => {
        if (method === 'auth.get_token') {
          authCall += 1;
          if (authCall === 1) await firstAuthGate;
          else if (authCall === 2) await secondAuthGate;
          return { access_token: 'bot-tok', credential: 'api_key' };
        }
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });
    await waitFor('first auth call in flight', () => authCall === 1);

    // Bump epoch and start attempt #2 while attempt #1 is still awaiting auth.
    await plugin.ask('connector_changed', {});
    await waitFor('second auth call in flight', () => authCall === 2);

    // Complete superseded attempt #1: its finally block must NOT clear attempt #2's `connecting` flag.
    releaseFirstAuth();
    await new Promise((r) => setTimeout(r, 30));

    // Trigger reconcileGateway while attempt #2 is still in flight; must not start a duplicate attempt #3.
    await plugin.ask('config_changed', { config: BASE_CONFIG });
    await new Promise((r) => setTimeout(r, 40));

    releaseSecondAuth();
    await waitFor('gateway connected once', () => wsCount >= 1);
    await new Promise((r) => setTimeout(r, 80));
    assert.equal(wsCount, 1, 'must open only 1 gateway socket without duplicate concurrent connects');
  } finally {
    await mock.close();
  }
});

test('Review #9: Discord jitterTimer starts heartbeatTimer only after first beat so healthy sessions stay connected', async () => {
  let wsCount = 0;
  let ackCount = 0;
  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.url === '/gateway/bot') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ url: mock.wsUrl }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({}));
    },
    onWs: (conn) => {
      wsCount += 1;
      conn.sendJson({ op: 10, d: { heartbeat_interval: 80 } });
      conn.on('message', (raw) => {
        const msg = JSON.parse(raw);
        if (msg.op === 1) {
          // ACK takes 25ms (well under 80ms interval), but longer than (80 - 0.9*80 = 8ms) if timers raced!
          setTimeout(() => {
            ackCount += 1;
            conn.sendJson({ op: 11 });
          }, 25);
        }
      });
    },
  });

  try {
    const plugin = discordHost({
      node: ['--import', 'data:text/javascript,Math.random=()=>0.9;'],
      env: {
        DISCORD_API_URL: mock.httpUrl,
        DISCORD_MIN_HEARTBEAT_MS: '80',
        DISCORD_BACKOFF_MS: '30',
      },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'bot-tok', credential: 'api_key' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });
    await waitFor('multiple heartbeats ACKed', () => ackCount >= 3, { timeoutMs: 2000 });
    assert.equal(wsCount, 1, 'healthy session with timely ACKs must not disconnect due to jitter/interval timer race');
  } finally {
    await mock.close();
  }
});

test('Review #17: Discord POST /messages sends consistent nonce + enforce_nonce across retries', async () => {
  const seenNonces = [];
  let attempts = 0;
  const mock = await createMockServer({
    onHttp: (req, res, { bodyJson }) => {
      if (req.url === '/channels/999/messages' && req.method === 'POST') {
        attempts += 1;
        seenNonces.push({ nonce: bodyJson?.nonce, enforce: bodyJson?.enforce_nonce });
        if (attempts === 1) {
          res.writeHead(503, { 'content-type': 'application/json' });
          res.end(JSON.stringify({ message: 'Try again' }));
          return;
        }
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ id: 'm-ok' }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({}));
    },
  });

  try {
    const plugin = discordHost({
      env: { DISCORD_API_URL: mock.httpUrl, DISCORD_RETRY_MS: '10' },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'bot-tok', credential: 'api_key' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: { ...BASE_CONFIG, listen_enabled: false }, owns_host: true });
    await plugin.ask('tool_call', { tool: 'post_message', arguments: { channel_id: '999', content: 'hi' } });

    assert.equal(seenNonces.length, 2);
    assert.ok(typeof seenNonces[0].nonce === 'string' && seenNonces[0].nonce.length > 0 && seenNonces[0].nonce.length <= 25);
    assert.equal(seenNonces[0].enforce, true);
    assert.equal(seenNonces[1].nonce, seenNonces[0].nonce, 'retry must reuse the exact same Discord nonce');
    assert.equal(seenNonces[1].enforce, true);
  } finally {
    await mock.close();
  }
});
